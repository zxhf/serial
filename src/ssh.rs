use crate::config::SshSettings;
use anyhow::{Context, Result, anyhow};
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::known_hosts;
use russh::{ChannelMsg, Disconnect};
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
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pk = key.public_key();
        match known_hosts::check_known_hosts(&self.host, self.port, &pk) {
            Ok(true) => Ok(true),
            Ok(false) if self.trust => {
                let any = known_hosts::known_host_keys(&self.host, self.port)
                    .is_ok_and(|r| !r.is_empty());
                if any {
                    eprintln!("主机已有其他算法的 known_hosts 记录，拒绝新密钥");
                    return Err(russh::Error::KeyChanged { line: 0 });
                }
                known_hosts::learn_known_hosts(&self.host, self.port, &pk)?;
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(e) => {
                eprintln!("known_hosts 校验失败：{e}");
                Err(russh::Error::KeyChanged { line: 0 })
            }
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

async fn run(
    s: SshSettings,
    password: String,
    trust: bool,
    mut cmd_rx: UnboundedReceiver<SshCommand>,
    ev_tx: UnboundedSender<SshEvent>,
) -> Result<()> {
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        inactivity_timeout: None,
        ..Default::default()
    });
    let handler = Handler {
        host: s.host.trim().into(),
        port: s.port,
        trust,
    };
    let addr = (s.host.trim(), s.port);
    let mut session = tokio::time::timeout(
        Duration::from_secs(s.connect_timeout_secs.max(3)),
        client::connect(config, addr, handler),
    )
    .await
    .context("SSH 连接超时")?
    .context("SSH 连接失败，请检查地址、端口和网络")?;

    let auth = session
        .authenticate_password(s.username.trim(), password.clone())
        .await
        .context("SSH 密码认证请求失败")?;
    let ok = if auth.success() {
        true
    } else {
        match session
            .authenticate_keyboard_interactive_start(s.username.trim(), None::<String>)
            .await
        {
            Ok(KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. }) => {
                if prompts.is_empty() || prompts.iter().any(|p| !password_prompt(&p.prompt)) {
                    return Err(anyhow!("服务器要求验证码或额外交互，当前仅支持密码提示"));
                }
                let responses = prompts.iter().map(|_| password.clone()).collect::<Vec<_>>();
                match session
                    .authenticate_keyboard_interactive_respond(responses)
                    .await?
                {
                    KeyboardInteractiveAuthResponse::Success => true,
                    KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                        if prompts.iter().any(|p| !password_prompt(&p.prompt)) {
                            return Err(anyhow!("服务器要求额外验证，无法继续"));
                        }
                        let responses = prompts.iter().map(|_| password.clone()).collect();
                        matches!(
                            session
                                .authenticate_keyboard_interactive_respond(responses)
                                .await?,
                            KeyboardInteractiveAuthResponse::Success
                        )
                    }
                    KeyboardInteractiveAuthResponse::Failure { .. } => false,
                }
            }
            Ok(KeyboardInteractiveAuthResponse::Success) => true,
            Ok(KeyboardInteractiveAuthResponse::Failure { .. }) | Err(_) => false,
        }
    };
    if !ok {
        return Err(anyhow!(
            "SSH 登录失败：用户名或密码错误，或服务器拒绝密码登录"
        ));
    }

    let channel = session.channel_open_session().await?;
    channel
        .request_pty(false, "xterm-256color", 120, 35, 0, 0, &[])
        .await?;
    channel.request_shell(false).await?;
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
