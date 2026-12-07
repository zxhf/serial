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
}

impl SftpRequest {
    pub fn id(&self) -> u64 {
        match self {
            SftpRequest::List { id, .. }
            | SftpRequest::Upload { id, .. }
            | SftpRequest::Download { id, .. } => *id,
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
        uploaded: bool,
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
                    Ok(runtime) => runtime,
                    Err(err) => {
                        let _ =
                            event_tx.send(SshEvent::Closed(format!("无法启动网络运行时：{err}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    if let Err(err) = run(settings, password, event_tx.clone(), command_rx).await {
                        let _ = event_tx.send(SshEvent::Closed(format!("{err:#}")));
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
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let public = server_public_key.public_key();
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
        .map_err(|err| anyhow!("读取 known_hosts 失败：{err}"))?;
        for (line, key) in recorded {
            if key == public {
                return Ok(true);
            }
            if key.algorithm() == public.algorithm() {
                bail!(
                    "服务器主机密钥与记录不一致（known_hosts 第 {line} 行），可能存在中间人攻击，已拒绝连接。\n如确认设备已重装系统，可删除 {} 后重试。",
                    self.known_hosts.display()
                );
            }
        }

        let openssh = public
            .to_openssh()
            .map_err(|err| anyhow!("无法编码服务器公钥：{err}"))?;
        if let Some(parent) = self.known_hosts.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.known_hosts)
            .map_err(|err| anyhow!("无法写入 known_hosts：{err}"))?;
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

    let mut key = preferred.key.to_vec();
    for algorithm in [Algorithm::Rsa { hash: None }, Algorithm::Dsa] {
        if !key.contains(&algorithm) {
            key.push(algorithm);
        }
    }
    preferred.key = Cow::Owned(key);

    let mut cipher = preferred.cipher.to_vec();
    for name in [
        russh::cipher::AES_128_CBC,
        russh::cipher::AES_192_CBC,
        russh::cipher::AES_256_CBC,
        russh::cipher::TRIPLE_DES_CBC,
    ] {
        if !cipher.contains(&name) {
            cipher.push(name);
        }
    }
    preferred.cipher = Cow::Owned(cipher);

    let mut mac = preferred.mac.to_vec();
    for name in [russh::mac::HMAC_SHA1] {
        if !mac.contains(&name) {
            mac.push(name);
        }
    }
    preferred.mac = Cow::Owned(mac);
    preferred
}

type Session = Arc<tokio::sync::Mutex<client::Handle<ClientHandler>>>;

async fn run(
    settings: SshSettings,
    password: String,
    events: mpsc::Sender<SshEvent>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<SshCommand>,
) -> anyhow::Result<()> {
    let config = client::Config {
        preferred: preferred_algorithms(&settings),
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 4,
        inactivity_timeout: Some(Duration::from_secs(300)),
        ..Default::default()
    };
    let config = Arc::new(config);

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
            "连接 {}:{} 超时（8 秒），请检查设备是否开机、IP 与端口是否正确",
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
        .context("无法打开 SSH 会话通道")?;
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
                    Some(SshCommand::Sftp(request)) => {
                        spawn_sftp(session.clone(), request, events.clone());
                    }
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
        if let Err(err) = result {
            let _ = events.send(SshEvent::Sftp(SftpEvent::Failed {
                id,
                message: format!("{err:#}"),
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
            let mut dir = sftp
                .read_dir(path.clone())
                .await
                .with_context(|| format!("无法打开远程目录 {path}"))?;
            let mut entries = Vec::new();
            for entry in dir.by_ref() {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let metadata = entry.metadata();
                entries.push(RemoteEntry {
                    name,
                    path: entry.path(),
                    is_dir: metadata.is_dir(),
                    size: metadata.len(),
                });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            let _ = events.send(SshEvent::Sftp(SftpEvent::Listed { id, path, entries }));
        }
        SftpRequest::Upload {
            id,
            local,
            remote_dir,
            overwrite,
        } => {
            let name = local
                .file_name()
                .and_then(|name| name.to_str())
                .context("本机文件路径无效")?
                .to_string();
            let remote = remote_join(&remote_dir, &name);
            if !overwrite && sftp.try_exists(remote.clone()).await.unwrap_or(false) {
                bail!("远程已存在同名文件：{remote}\n勾选“允许覆盖”后可覆盖。");
            }
            let mut source = tokio::fs::File::open(&local)
                .await
                .with_context(|| format!("无法读取本机文件 {}", local.display()))?;
            let total = source.metadata().await.map(|meta| meta.len()).unwrap_or(0);
            let mut target = sftp
                .open_with_flags(
                    remote.clone(),
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
                )
                .await
                .with_context(|| format!("无法创建远程文件 {remote}"))?;
            copy_with_progress(&mut source, &mut target, total, id, "上传", &remote, events)
                .await?;
            target.flush().await.ok();
            let _ = target.close().await;
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已上传 {} → {remote}（{total} 字节）", local.display()),
                uploaded: true,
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
            let metadata = source.metadata().await.context("无法读取远程文件信息")?;
            if metadata.is_dir() {
                bail!("{remote} 是目录，不能下载");
            }
            let total = metadata.len();
            if !overwrite && tokio::fs::try_exists(&local).await.unwrap_or(false) {
                bail!(
                    "本机已存在文件 {}，请勾选“允许覆盖”或更换保存目录。",
                    local.display()
                );
            }
            if let Some(parent) = local.parent() {
                tokio::fs::create_dir_all(parent).await.ok();
            }
            let mut target = tokio::fs::File::create(&local)
                .await
                .with_context(|| format!("无法写入本机文件 {}", local.display()))?;
            copy_with_progress(&mut source, &mut target, total, id, "下载", &remote, events)
                .await?;
            target.flush().await.ok();
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已下载 {remote} → {}（{total} 字节）", local.display()),
                uploaded: false,
            }));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn copy_with_progress<R, W>(
    source: &mut R,
    target: &mut W,
    total: u64,
    id: u64,
    label: &str,
    path: &str,
    events: &mpsc::Sender<SshEvent>,
) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buffer = vec![0u8; 32 * 1024];
    let mut done = 0u64;
    let mut last_report = Instant::now();
    loop {
        let count = source.read(&mut buffer).await.context("读取数据失败")?;
        if count == 0 {
            break;
        }
        target
            .write_all(&buffer[..count])
            .await
            .with_context(|| format!("{label} {path} 失败"))?;
        done += count as u64;
        if last_report.elapsed() >= Duration::from_millis(80) {
            last_report = Instant::now();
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
    fn joins_remote_paths_with_posix_separators() {
        assert_eq!(remote_join(".", "a.txt"), "a.txt");
        assert_eq!(remote_join("/tmp", "a.txt"), "/tmp/a.txt");
        assert_eq!(remote_join("/tmp/", "a.txt"), "/tmp/a.txt");
        assert_eq!(remote_join("/", "a.txt"), "/a.txt");
        assert_eq!(remote_join("", "a.txt"), "a.txt");
    }

    #[test]
    fn legacy_algorithms_are_appended_after_defaults() {
        let settings = SshSettings::default();
        let preferred = preferred_algorithms(&settings);
        let defaults = russh::Preferred::default();
        assert!(preferred.kex.len() > defaults.kex.len());
        assert!(preferred.kex.contains(&russh::kex::DH_G14_SHA1));
        assert!(preferred.cipher.contains(&russh::cipher::AES_128_CBC));
        assert!(preferred.mac.contains(&russh::mac::HMAC_SHA1));
        assert_eq!(&preferred.kex[..defaults.kex.len()], &defaults.kex[..]);
    }

    fn next_sftp_event(handle: &SshHandle, timeout: Duration) -> Option<SftpEvent> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match handle.events.recv_timeout(Duration::from_millis(100)) {
                Ok(SshEvent::Sftp(event)) => return Some(event),
                Ok(SshEvent::Closed(message)) => panic!("连接被关闭：{message}"),
                _ => {}
            }
        }
        None
    }

    #[test]
    #[ignore]
    fn real_ssh_and_sftp_roundtrip() {
        let settings = SshSettings {
            host: "127.0.0.1".into(),
            port: 2222,
            username: "sscomtest".into(),
            legacy_algorithms: true,
        };
        let handle = SshHandle::spawn(settings, "testpass".into());

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut shell = String::new();
        let mut connected = false;
        while Instant::now() < deadline && !connected {
            match handle.events.recv_timeout(Duration::from_millis(100)) {
                Ok(SshEvent::Connected) => connected = true,
                Ok(SshEvent::Received(data)) => {
                    shell.push_str(&String::from_utf8_lossy(&data));
                }
                Ok(SshEvent::Closed(message)) => panic!("无法连接：{message}"),
                _ => {}
            }
        }
        assert!(connected, "未收到 Connected 事件");

        handle.send(SshCommand::Write(b"echo SSCOM_OK\r".to_vec()));
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && !shell.contains("SSCOM_OK") {
            if let Ok(SshEvent::Received(data)) =
                handle.events.recv_timeout(Duration::from_millis(100))
            {
                shell.push_str(&String::from_utf8_lossy(&data));
            }
        }
        assert!(shell.contains("SSCOM_OK"), "shell 输出：{shell}");

        handle.send(SshCommand::Sftp(SftpRequest::List {
            id: 1,
            path: ".".into(),
        }));
        let mut listed = false;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && !listed {
            match next_sftp_event(&handle, Duration::from_secs(1)) {
                Some(SftpEvent::Listed { id: 1, .. }) => listed = true,
                Some(SftpEvent::Failed { message, .. }) => panic!("列目录失败：{message}"),
                _ => {}
            }
        }
        assert!(listed, "未收到目录列表");

        let local_dir = std::env::temp_dir().join("sscom-sftp-test");
        std::fs::create_dir_all(&local_dir).unwrap();
        let source = local_dir.join("upload.bin");
        let content: Vec<u8> = (0..100_000u32).map(|value| (value % 251) as u8).collect();
        std::fs::write(&source, &content).unwrap();

        handle.send(SshCommand::Sftp(SftpRequest::Upload {
            id: 2,
            local: source,
            remote_dir: ".".into(),
            overwrite: true,
        }));
        let target = local_dir.join("download.bin");
        let _ = std::fs::remove_file(&target);
        let mut uploaded = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !uploaded {
            match next_sftp_event(&handle, Duration::from_secs(1)) {
                Some(SftpEvent::Finished {
                    id: 2,
                    message,
                    uploaded: true,
                }) => {
                    println!("{message}");
                    uploaded = true;
                }
                Some(SftpEvent::Failed { message, .. }) => panic!("上传失败：{message}"),
                _ => {}
            }
        }
        assert!(uploaded, "上传未完成");

        handle.send(SshCommand::Sftp(SftpRequest::Download {
            id: 3,
            remote: "./upload.bin".into(),
            local: target.clone(),
            overwrite: true,
        }));
        let mut downloaded = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !downloaded {
            match next_sftp_event(&handle, Duration::from_secs(1)) {
                Some(SftpEvent::Finished {
                    id: 3,
                    message,
                    uploaded: false,
                }) => {
                    println!("{message}");
                    downloaded = true;
                }
                Some(SftpEvent::Failed { message, .. }) => panic!("下载失败：{message}"),
                _ => {}
            }
        }
        assert!(downloaded, "下载未完成");
        assert_eq!(std::fs::read(&target).unwrap(), content, "回读内容不一致");
        println!("SFTP_ROUNDTRIP_OK {} bytes", content.len());
        handle.send(SshCommand::Disconnect);
    }
}
