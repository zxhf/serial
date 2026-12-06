use crate::config::SshSettings;
use anyhow::{Context, Result, anyhow, bail};
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::known_hosts;
use russh::{ChannelMsg, Disconnect, MethodKind, cipher, kex, mac};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

pub enum SshCommand {
    Write(Vec<u8>),
    Close,
}
pub enum SshEvent {
    Connected,
    Received(Vec<u8>),
    Sent(usize),
    Closed(Option<String>),
}

struct Handler {
    host: String,
    port: u16,
    trust: bool,
}
impl client::Handler for Handler {
    type Error = anyhow::Error;
    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let pk = key.public_key();
        match known_hosts::check_known_hosts(&self.host, self.port, &pk) {
            Ok(true) => Ok(true),
            Ok(false) if self.trust => {
                let records = known_hosts::known_host_keys(&self.host, self.port)
                    .context("无法读取 known_hosts，不能确认主机身份")?;
                if !records.is_empty() {
                    bail!(
                        "known_hosts 已有该地址的主机密钥记录，但服务器本次出示的是另一种密钥；\
                         为防止中间人攻击，程序不会自动追加或覆盖。请先在运行电脑核对服务器指纹"
                    );
                }
                known_hosts::learn_known_hosts(&self.host, self.port, &pk)
                    .context("无法把服务器主机密钥写入 ~/.ssh/known_hosts")?;
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(russh::keys::Error::KeyChanged { line }) => Err(anyhow!(
                "服务器主机密钥与 known_hosts 第 {line} 行的记录不一致。\
                 这可能是设备重装系统后密钥变化，也可能是中间人攻击；\
                 请先通过控制台或设备屏幕核对指纹，再删除旧记录"
            )),
            Err(e) => Err(e).context(
                "known_hosts 校验失败（文件可能包含无法解析的记录）；请检查运行用户的 ~/.ssh/known_hosts",
            ),
        }
    }
}

pub struct SshConnection {
    tx: UnboundedSender<SshCommand>,
    rx: UnboundedReceiver<SshEvent>,
    runtime: Option<tokio::runtime::Runtime>,
}
impl SshConnection {
    pub fn connect(s: &SshSettings, password: String, trust: bool) -> Result<Self> {
        if s.host.trim().is_empty() {
            return Err(anyhow!("请填写 SSH 主机地址"));
        }
        if s.username.trim().is_empty() {
            return Err(anyhow!("请填写 SSH 用户名"));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .context("无法创建 SSH 运行时")?;
        let (tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let s = s.clone();
        runtime.spawn(async move {
            if let Err(e) = run(s, password, trust, cmd_rx, ev_tx.clone()).await {
                let _ = ev_tx.send(SshEvent::Closed(Some(format!("{e:#}"))));
            }
        });
        Ok(Self {
            tx,
            rx: ev_rx,
            runtime: Some(runtime),
        })
    }
    pub fn try_recv(&mut self) -> Option<SshEvent> {
        self.rx.try_recv().ok()
    }
    pub fn send(&self, data: Vec<u8>) -> Result<()> {
        self.tx
            .send(SshCommand::Write(data))
            .map_err(|_| anyhow!("SSH 会话已关闭"))
    }
    pub fn close(&mut self) {
        let _ = self.tx.send(SshCommand::Close);
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}
impl Drop for SshConnection {
    fn drop(&mut self) {
        self.close();
    }
}

fn password_prompt(p: &str) -> bool {
    let p = p.to_ascii_lowercase();
    p.contains("password") || p.contains("passwd") || p.contains("密码") || p.contains("口令")
}

fn append_unique<T>(current: &mut Cow<'static, [T]>, extras: &[T])
where
    T: Clone + PartialEq,
{
    let values = current.to_mut();
    for extra in extras {
        if !values.contains(extra) {
            values.push(extra.clone());
        }
    }
}

fn configure_algorithms(config: &mut client::Config, legacy: bool) {
    if !legacy {
        return;
    }

    // Modern algorithms stay first. These extras are fallbacks for older
    // embedded Linux/OpenSSH servers that have not enabled them by default.
    append_unique(
        &mut config.preferred.kex,
        &[
            kex::ECDH_SHA2_NISTP256,
            kex::ECDH_SHA2_NISTP384,
            kex::ECDH_SHA2_NISTP521,
            kex::DH_G14_SHA256,
            kex::DH_GEX_SHA256,
            kex::DH_G14_SHA1,
            kex::DH_GEX_SHA1,
            kex::DH_G1_SHA1,
        ],
    );
    append_unique(&mut config.preferred.key, &[russh::keys::Algorithm::Dsa]);
    append_unique(
        &mut config.preferred.cipher,
        &[
            cipher::AES_128_CBC,
            cipher::AES_192_CBC,
            cipher::AES_256_CBC,
            cipher::TRIPLE_DES_CBC,
        ],
    );
    append_unique(
        &mut config.preferred.mac,
        &[mac::HMAC_SHA1_ETM, mac::HMAC_SHA1],
    );
}

fn method_name(method: MethodKind) -> &'static str {
    match method {
        MethodKind::None => "none",
        MethodKind::Password => "password",
        MethodKind::PublicKey => "publickey（密钥）",
        MethodKind::HostBased => "hostbased",
        MethodKind::KeyboardInteractive => "keyboard-interactive（键盘交互/PAM）",
        MethodKind::GssapiWithMic => "gssapi-with-mic",
    }
}

fn format_methods(methods: &[MethodKind]) -> String {
    if methods.is_empty() {
        "服务器未返回（连接可能已断开）".to_string()
    } else {
        methods
            .iter()
            .map(|m| method_name(*m))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn failure_methods(result: &AuthResult) -> Vec<MethodKind> {
    match result {
        AuthResult::Failure {
            remaining_methods, ..
        } => remaining_methods.iter().copied().collect(),
        AuthResult::Success => Vec::new(),
    }
}

async fn run(
    s: SshSettings,
    password: String,
    trust: bool,
    mut cmd_rx: UnboundedReceiver<SshCommand>,
    ev_tx: UnboundedSender<SshEvent>,
) -> Result<()> {
    let host = s.host.trim();
    let port = s.port;
    let timeout_duration = Duration::from_secs(s.connect_timeout_secs.max(3));

    // Connect TCP separately so a LAN/firewall problem is not reported as an
    // SSH authentication failure.
    let stream = match tokio::time::timeout(
        timeout_duration,
        tokio::net::TcpStream::connect((host, port)),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(e)) => {
            return Err(e).with_context(|| {
                format!(
                    "无法建立 TCP 连接到 {host}:{port}。请核对 IP、端口、网线/Wi-Fi、\
                     防火墙以及设备是否已启动 SSH 服务"
                )
            });
        }
        Err(_) => {
            bail!(
                "连接 {host}:{port} 超过 {} 秒仍未建立 TCP 连接。\
                 这通常不是密码问题：请检查本机是否与设备处于同一网段、能否 ping 通，\
                 以及 22 端口是否被防火墙拦截",
                timeout_duration.as_secs()
            );
        }
    };
    let _ = stream.set_nodelay(true);

    let mut config = client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        inactivity_timeout: None,
        ..Default::default()
    };
    configure_algorithms(&mut config, s.legacy_algorithms);
    let config = Arc::new(config);
    let handler = Handler {
        host: host.into(),
        port,
        trust,
    };

    let mut session = match tokio::time::timeout(
        timeout_duration,
        client::connect_stream(config, stream, handler),
    )
    .await
    {
        Ok(Ok(session)) => session,
        Ok(Err(e)) => {
            let detail = format!("{e:#}").to_ascii_lowercase();
            if detail.contains("no common") {
                return Err(e).context(
                    "SSH 算法协商失败：双方没有共同支持的算法。请尝试勾选“旧设备兼容算法”，\
                     或在设备 sshd 中启用双方支持的 KEX/主机密钥/加密/MAC 算法",
                );
            }
            if detail.contains("unknown server key") {
                return Err(e)
                    .context("服务器主机密钥尚未信任。请核对设备指纹后勾选“信任新主机”再连接");
            }
            return Err(e).context(
                "TCP 已连通，但 SSH 握手失败。请确认端口确实是 SSH，并检查服务器算法限制",
            );
        }
        Err(_) => {
            bail!(
                "已连接 {host}:{port}，但 SSH 握手超过 {} 秒。\
                 请确认该端口是 SSH 服务，且设备没有卡顿或访问控制限制",
                timeout_duration.as_secs()
            );
        }
    };

    let password_auth = session
        .authenticate_password(s.username.trim(), password.clone())
        .await
        .context("SSH 密码认证请求失败（连接可能在认证阶段被服务器断开）")?;
    let mut authenticated = password_auth.success();
    let mut methods = failure_methods(&password_auth);
    let mut partial_success = matches!(
        &password_auth,
        AuthResult::Failure {
            partial_success: true,
            ..
        }
    );

    // Some PAM configurations advertise keyboard-interactive instead of, or
    // in addition to, the plain password method. Answer password prompts and
    // allow a few rounds for PAM modules that send an empty prompt first.
    if !authenticated && methods.contains(&MethodKind::KeyboardInteractive) {
        let mut response = session
            .authenticate_keyboard_interactive_start(s.username.trim(), None::<String>)
            .await
            .context("SSH 键盘交互认证启动失败")?;

        for _ in 0..5 {
            match response {
                KeyboardInteractiveAuthResponse::Success => {
                    authenticated = true;
                    break;
                }
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success: partial,
                } => {
                    methods = remaining_methods.iter().copied().collect();
                    partial_success |= partial;
                    break;
                }
                KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                    let unknown = prompts
                        .iter()
                        .filter(|p| !password_prompt(&p.prompt))
                        .map(|p| p.prompt.clone())
                        .collect::<Vec<_>>();
                    if !unknown.is_empty() {
                        bail!(
                            "服务器要求验证码或额外交互（{}），当前仅支持密码/PAM 密码提示",
                            unknown.join(", ")
                        );
                    }
                    let responses = prompts.iter().map(|_| password.clone()).collect::<Vec<_>>();
                    response = session
                        .authenticate_keyboard_interactive_respond(responses)
                        .await
                        .context("SSH 键盘交互认证应答失败")?;
                }
            }
        }
    }

    if !authenticated {
        let password_allowed = methods.iter().any(|m| {
            matches!(
                m,
                MethodKind::Password | MethodKind::KeyboardInteractive | MethodKind::None
            )
        });
        let username = s.username.trim();
        let reason = if password_allowed {
            format!(
                "账号或密码未通过验证。请确认用户名“{username}”和密码（注意大小写）；\
                 若密码无误，检查服务器是否禁用了该账户的密码登录"
            )
        } else {
            "服务器没有提供可用的密码认证方式：可能只允许密钥登录，或 sshd 禁止 root 密码登录"
                .to_string()
        };
        let partial = if partial_success {
            "；服务器还要求完成额外的第二阶段认证"
        } else {
            ""
        };
        bail!(
            "SSH 登录失败：{reason}{partial}。服务器返回的可继续认证方式：{}",
            format_methods(&methods)
        );
    }

    let channel = session
        .channel_open_session()
        .await
        .context("SSH 认证已成功，但服务器拒绝打开会话通道")?;
    channel
        .request_pty(false, "xterm-256color", 120, 35, 0, 0, &[])
        .await
        .context("SSH 认证已成功，但服务器拒绝分配终端（PTY）")?;
    channel
        .request_shell(false)
        .await
        .context("SSH 认证已成功，但服务器拒绝启动交互 shell")?;
    let _ = ev_tx.send(SshEvent::Connected);
    let mut channel = channel;

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(SshCommand::Write(data)) => {
                    channel.data_bytes(data.clone()).await?;
                    let _ = ev_tx.send(SshEvent::Sent(data.len()));
                }
                Some(SshCommand::Close) | None => {
                    let _ = channel.eof().await;
                    let _ = session.disconnect(Disconnect::ByApplication, "用户断开", "zh-CN").await;
                    let _ = ev_tx.send(SshEvent::Closed(None));
                    return Ok(());
                }
            },
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) => { let _ = ev_tx.send(SshEvent::Received(data.to_vec())); }
                Some(ChannelMsg::ExtendedData { data, .. }) => { let _ = ev_tx.send(SshEvent::Received(data.to_vec())); }
                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                    let _ = ev_tx.send(SshEvent::Closed(None)); return Ok(());
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    let _ = ev_tx.send(SshEvent::Closed(Some(format!("远程 shell 已退出（状态码 {exit_status}）"))));
                    return Ok(());
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_common_password_prompts() {
        assert!(password_prompt("Password: "));
        assert!(password_prompt("root's password:"));
        assert!(password_prompt("密码："));
        assert!(!password_prompt("Verification code:"));
    }

    #[test]
    fn legacy_algorithms_are_appended_after_modern_defaults() {
        let mut config = client::Config::default();
        let modern_kex_count = config.preferred.kex.len();
        configure_algorithms(&mut config, true);
        assert!(config.preferred.kex.len() > modern_kex_count);
        assert!(
            config
                .preferred
                .kex
                .iter()
                .any(|name| name.as_ref() == "diffie-hellman-group14-sha1")
        );
        assert!(
            config
                .preferred
                .cipher
                .iter()
                .any(|name| name.as_ref() == "aes128-cbc")
        );
        assert!(
            config
                .preferred
                .mac
                .iter()
                .any(|name| name.as_ref() == "hmac-sha1")
        );
    }
}
