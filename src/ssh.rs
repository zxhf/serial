use std::borrow::Cow;
use std::io::Write as IoWrite;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use russh::ChannelMsg;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{Algorithm, PublicKeyOrCertificate};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::SshSettings;

#[derive(Debug, Clone)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u32>,
}

#[derive(Debug)]
pub enum SftpRequest {
    List {
        id: u64,
        path: String,
    },
    Upload {
        id: u64,
        local: PathBuf,
        remote_dir: String,
        overwrite: bool,
    },
    Download {
        id: u64,
        remote: String,
        local: PathBuf,
        overwrite: bool,
    },
    Delete {
        id: u64,
        remote: String,
        is_dir: bool,
    },
    Mkdir {
        id: u64,
        remote_dir: String,
        name: String,
    },
}
impl SftpRequest {
    pub fn id(&self) -> u64 {
        match self {
            Self::List { id, .. }
            | Self::Upload { id, .. }
            | Self::Download { id, .. }
            | Self::Delete { id, .. }
            | Self::Mkdir { id, .. } => *id,
        }
    }
}

#[derive(Debug)]
pub enum SftpEvent {
    Listed {
        id: u64,
        path: String,
        entries: Vec<RemoteEntry>,
    },
    Progress {
        id: u64,
        transferred: u64,
        total: u64,
    },
    Finished {
        id: u64,
        message: String,
        refresh: bool,
    },
    Failed {
        id: u64,
        message: String,
    },
}

#[derive(Debug)]
pub enum SshCommand {
    Write(Vec<u8>),
    Sftp(SftpRequest),
    Disconnect,
}
#[derive(Debug)]
pub enum SshEvent {
    Connected,
    Received(Vec<u8>),
    Sftp(SftpEvent),
    Closed(String),
}

pub struct SshHandle {
    pub events: mpsc::Receiver<SshEvent>,
    commands: tokio::sync::mpsc::UnboundedSender<SshCommand>,
}
impl SshHandle {
    pub fn spawn(settings: SshSettings, password: String) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("ssh-client".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = event_tx.send(SshEvent::Closed(format!("无法启动网络运行时：{e}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    if let Err(e) = run(settings, password, event_tx.clone(), command_rx).await {
                        let _ = event_tx.send(SshEvent::Closed(format!("{e:#}")));
                    }
                });
            })
            .ok();
        Self {
            events: event_rx,
            commands: command_tx,
        }
    }
    pub fn send(&self, command: SshCommand) {
        let _ = self.commands.send(command);
    }
}
impl Drop for SshHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(SshCommand::Disconnect);
    }
}

struct ClientHandler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
}
impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let public = key.public_key();
        let entry = if self.port == 22 {
            self.host.clone()
        } else {
            format!("[{}]:{}", self.host, self.port)
        };
        let recorded = russh::keys::known_hosts::known_host_keys_path(
            &self.host,
            self.port,
            &self.known_hosts,
        )
        .map_err(|e| anyhow!("读取 known_hosts 失败：{e}"))?;
        for (line, old) in recorded {
            if old == public {
                return Ok(true);
            }
            if old.algorithm() == public.algorithm() {
                bail!(
                    "服务器主机密钥与记录不一致（known_hosts 第 {line} 行），可能存在中间人攻击，已拒绝连接。\n如确认设备重装，可删除 {} 后重试。",
                    self.known_hosts.display()
                );
            }
        }
        let openssh = public
            .to_openssh()
            .map_err(|e| anyhow!("无法编码服务器公钥：{e}"))?;
        if let Some(parent) = self.known_hosts.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.known_hosts)
            .map_err(|e| anyhow!("无法写入 known_hosts：{e}"))?;
        writeln!(file, "{entry} {openssh}").ok();
        Ok(true)
    }
}

fn preferred_algorithms(settings: &SshSettings) -> russh::Preferred {
    let mut preferred = russh::Preferred::default();
    if !settings.legacy_algorithms {
        return preferred;
    }
    let mut kex = preferred.kex.to_vec();
    for name in [
        russh::kex::DH_G14_SHA256,
        russh::kex::DH_GEX_SHA256,
        russh::kex::ECDH_SHA2_NISTP256,
        russh::kex::ECDH_SHA2_NISTP384,
        russh::kex::DH_G14_SHA1,
        russh::kex::DH_GEX_SHA1,
        russh::kex::DH_G1_SHA1,
    ] {
        if !kex.contains(&name) {
            kex.push(name);
        }
    }
    preferred.kex = Cow::Owned(kex);
    let mut keys = preferred.key.to_vec();
    for alg in [Algorithm::Rsa { hash: None }, Algorithm::Dsa] {
        if !keys.contains(&alg) {
            keys.push(alg);
        }
    }
    preferred.key = Cow::Owned(keys);
    let mut ciphers = preferred.cipher.to_vec();
    for name in [
        russh::cipher::AES_128_CBC,
        russh::cipher::AES_192_CBC,
        russh::cipher::AES_256_CBC,
        russh::cipher::TRIPLE_DES_CBC,
    ] {
        if !ciphers.contains(&name) {
            ciphers.push(name);
        }
    }
    preferred.cipher = Cow::Owned(ciphers);
    let mut macs = preferred.mac.to_vec();
    if !macs.contains(&russh::mac::HMAC_SHA1) {
        macs.push(russh::mac::HMAC_SHA1);
    }
    preferred.mac = Cow::Owned(macs);
    preferred
}

type Session = Arc<tokio::sync::Mutex<client::Handle<ClientHandler>>>;

async fn run(
    settings: SshSettings,
    password: String,
    events: mpsc::Sender<SshEvent>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<SshCommand>,
) -> anyhow::Result<()> {
    let config = Arc::new(client::Config {
        preferred: preferred_algorithms(&settings),
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 4,
        inactivity_timeout: Some(Duration::from_secs(300)),
        ..Default::default()
    });
    let handler = ClientHandler {
        host: settings.host.clone(),
        port: settings.port,
        known_hosts: crate::config::known_hosts_path(),
    };
    let connect = tokio::time::timeout(
        Duration::from_secs(8),
        client::connect(config, (settings.host.as_str(), settings.port), handler),
    )
    .await
    .map_err(|_| {
        anyhow!(
            "连接 {}:{} 超时（8 秒），请检查设备是否开机、IP 与端口",
            settings.host,
            settings.port
        )
    })?;
    let mut session = connect?;

    let mut auth = session
        .authenticate_password(&settings.username, password.clone())
        .await
        .context("发送密码认证请求失败")?;
    if !auth.success() {
        let mut response = session
            .authenticate_keyboard_interactive_start(&settings.username, None::<String>)
            .await
            .context("服务器不允许密码认证，且无法开始交互式认证")?;
        loop {
            match response {
                KeyboardInteractiveAuthResponse::Success => {
                    auth = AuthResult::Success;
                    break;
                }
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods, ..
                } => {
                    bail!(
                        "认证失败，服务器允许的认证方式：{remaining_methods:?}\n请检查用户名和密码。"
                    );
                }
                KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                    let responses = vec![password.clone(); prompts.len()];
                    response = session
                        .authenticate_keyboard_interactive_respond(responses)
                        .await
                        .context("交互式认证应答失败")?;
                }
            }
        }
    }
    if !auth.success() {
        bail!("认证失败：用户名或密码错误");
    }

    let session: Session = Arc::new(tokio::sync::Mutex::new(session));
    let mut channel = session
        .lock()
        .await
        .channel_open_session()
        .await
        .context("无法打开 SSH 通道")?;
    channel
        .request_pty(true, "xterm", 120, 40, 0, 0, &[])
        .await
        .context("申请伪终端失败")?;
    channel
        .request_shell(true)
        .await
        .context("启动远程 shell 失败")?;
    let _ = events.send(SshEvent::Connected);
    let mut writer = channel.make_writer();

    loop {
        tokio::select! {
            message = channel.wait() => {
                match message {
                    Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                        let _ = events.send(SshEvent::Received(data.to_vec()));
                    }
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                        let _ = events.send(SshEvent::Closed("远端已关闭连接".into()));
                        break;
                    }
                    _ => {}
                }
            }
            command = commands.recv() => {
                match command {
                    Some(SshCommand::Write(bytes)) => {
                        writer.write_all(&bytes).await.context("终端写入失败")?;
                        writer.flush().await.ok();
                    }
                    Some(SshCommand::Sftp(request)) => spawn_sftp(session.clone(), request, events.clone()),
                    Some(SshCommand::Disconnect) | None => break,
                }
            }
        }
    }
    Ok(())
}

fn spawn_sftp(session: Session, request: SftpRequest, events: mpsc::Sender<SshEvent>) {
    let id = request.id();
    tokio::spawn(async move {
        let result = async {
            let channel = session
                .lock()
                .await
                .channel_open_session()
                .await
                .context("无法打开 SFTP 通道")?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .context("服务器拒绝 SFTP 子系统")?;
            let sftp = SftpSession::new(channel.into_stream())
                .await
                .context("SFTP 握手失败")?;
            let outcome = handle_sftp(&sftp, request, &events).await;
            let _ = sftp.close().await;
            outcome
        }
        .await;
        if let Err(e) = result {
            let _ = events.send(SshEvent::Sftp(SftpEvent::Failed {
                id,
                message: format!("{e:#}"),
            }));
        }
    });
}

async fn handle_sftp(
    sftp: &SftpSession,
    request: SftpRequest,
    events: &mpsc::Sender<SshEvent>,
) -> anyhow::Result<()> {
    match request {
        SftpRequest::List { id, path } => {
            let canonical = sftp
                .canonicalize(path.clone())
                .await
                .unwrap_or(path.clone());
            let mut dir = sftp
                .read_dir(canonical.clone())
                .await
                .with_context(|| format!("无法打开目录 {canonical}"))?;
            let mut entries = Vec::new();
            for entry in dir.by_ref() {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let meta = entry.metadata();
                entries.push(RemoteEntry {
                    name,
                    path: entry.path(),
                    is_dir: meta.is_dir(),
                    size: meta.len(),
                    modified: meta.mtime,
                });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            let _ = events.send(SshEvent::Sftp(SftpEvent::Listed {
                id,
                path: canonical,
                entries,
            }));
        }
        SftpRequest::Upload {
            id,
            local,
            remote_dir,
            overwrite,
        } => {
            let name = local
                .file_name()
                .and_then(|n| n.to_str())
                .context("本机文件路径无效")?
                .to_string();
            let remote = remote_join(&remote_dir, &name);
            if !overwrite && sftp.try_exists(remote.clone()).await.unwrap_or(false) {
                bail!("远程已存在同名文件：{remote}\n勾选“覆盖”后可继续。");
            }
            let mut source = tokio::fs::File::open(&local)
                .await
                .with_context(|| format!("无法读取本机文件 {}", local.display()))?;
            let total = source.metadata().await.map(|m| m.len()).unwrap_or(0);
            let mut target = sftp
                .open_with_flags(
                    remote.clone(),
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
                )
                .await
                .with_context(|| format!("无法创建远程文件 {remote}"))?;
            copy_progress(&mut source, &mut target, total, id, &remote, events).await?;
            target.flush().await.ok();
            let _ = target.close().await;
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已上传 {} → {remote}（{total} 字节）", local.display()),
                refresh: true,
            }));
        }
        SftpRequest::Download {
            id,
            remote,
            local,
            overwrite,
        } => {
            let mut source = sftp
                .open(remote.clone())
                .await
                .with_context(|| format!("无法打开远程文件 {remote}"))?;
            let meta = source.metadata().await.context("无法读取远程文件信息")?;
            if meta.is_dir() {
                bail!("{remote} 是目录，不能下载");
            }
            let total = meta.len();
            if !overwrite && tokio::fs::try_exists(&local).await.unwrap_or(false) {
                bail!(
                    "本机已存在 {}，请勾选“覆盖”或更换保存目录。",
                    local.display()
                );
            }
            if let Some(parent) = local.parent() {
                tokio::fs::create_dir_all(parent).await.ok();
            }
            let mut target = tokio::fs::File::create(&local)
                .await
                .with_context(|| format!("无法写入本机文件 {}", local.display()))?;
            copy_progress(&mut source, &mut target, total, id, &remote, events).await?;
            target.flush().await.ok();
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已下载 {remote} → {}（{total} 字节）", local.display()),
                refresh: false,
            }));
        }
        SftpRequest::Delete { id, remote, is_dir } => {
            if is_dir {
                sftp.remove_dir(remote.clone())
                    .await
                    .with_context(|| format!("无法删除目录 {remote}（目录必须为空）"))?;
            } else {
                sftp.remove_file(remote.clone())
                    .await
                    .with_context(|| format!("无法删除文件 {remote}"))?;
            }
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已删除 {remote}"),
                refresh: true,
            }));
        }
        SftpRequest::Mkdir {
            id,
            remote_dir,
            name,
        } => {
            let path = remote_join(&remote_dir, &name);
            sftp.create_dir(path.clone())
                .await
                .with_context(|| format!("无法创建目录 {path}"))?;
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已创建目录 {path}"),
                refresh: true,
            }));
        }
    }
    Ok(())
}

async fn copy_progress<R, W>(
    source: &mut R,
    target: &mut W,
    total: u64,
    id: u64,
    path: &str,
    events: &mpsc::Sender<SshEvent>,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 32 * 1024];
    let mut done = 0u64;
    let mut last = Instant::now();
    loop {
        let n = source.read(&mut buf).await.context("读取数据失败")?;
        if n == 0 {
            break;
        }
        target
            .write_all(&buf[..n])
            .await
            .with_context(|| format!("传输 {path} 失败"))?;
        done += n as u64;
        if last.elapsed() >= Duration::from_millis(80) {
            last = Instant::now();
            let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
                id,
                transferred: done,
                total,
            }));
        }
    }
    let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
        id,
        transferred: done,
        total,
    }));
    Ok(())
}

pub fn remote_join(dir: &str, name: &str) -> String {
    let dir = dir.trim();
    if dir.is_empty() || dir == "." {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn joins_posix_paths() {
        assert_eq!(remote_join(".", "a"), "a");
        assert_eq!(remote_join("/tmp", "a"), "/tmp/a");
        assert_eq!(remote_join("/tmp/", "a"), "/tmp/a");
        assert_eq!(remote_join("/", "a"), "/a");
    }
    #[test]
    fn legacy_algorithms_present() {
        let p = preferred_algorithms(&SshSettings::default());
        assert!(p.kex.contains(&russh::kex::DH_G14_SHA1));
        assert!(p.cipher.contains(&russh::cipher::AES_128_CBC));
        assert!(p.mac.contains(&russh::mac::HMAC_SHA1));
    }
}
