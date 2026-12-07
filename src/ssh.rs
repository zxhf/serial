use crate::config::Settings;
use anyhow::{Context, Result, anyhow, bail};
use russh::ChannelMsg;
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::PublicKeyOrCertificate;
use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

const TRANSFER_BUFFER: usize = 32 * 1024;

#[derive(Clone, Debug)]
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
    pub commands: tokio::sync::mpsc::UnboundedSender<SshCommand>,
    pub events: std::sync::mpsc::Receiver<SshEvent>,
}

impl SshHandle {
    pub fn spawn(settings: crate::config::SshSettings, password: String) -> Self {
        let (command_tx, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let thread_tx = event_tx.clone();
        let _ = std::thread::Builder::new()
            .name("ssh-session".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build();
                let result = match runtime {
                    Ok(runtime) => runtime.block_on(run(settings, password, command_rx, event_tx)),
                    Err(err) => Err(anyhow!("无法启动网络线程：{err}")),
                };
                if let Err(err) = result {
                    let _ = thread_tx.send(SshEvent::Closed(format!("{err:#}")));
                }
            });
        Self {
            commands: command_tx,
            events: event_rx,
        }
    }

    pub fn send(&self, command: SshCommand) {
        let _ = self.commands.send(command);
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
        let key = server_public_key.public_key();
        match check_known_hosts_path(&self.host, self.port, &key, &self.known_hosts) {
            Ok(true) => Ok(true),
            Ok(false) => {
                learn_known_hosts_path(&self.host, self.port, &key, &self.known_hosts)
                    .map_err(|err| anyhow!("无法记录服务器主机密钥：{err}"))?;
                Ok(true)
            }
            Err(err) => Err(anyhow!(
                "服务器主机密钥与 {} 中记录不一致，已拒绝连接（可能是设备重装或中间人攻击）。\n如确认设备已重装，可删除该文件后重试。详情：{err}",
                self.known_hosts.display()
            )),
        }
    }
}

async fn run(
    settings: crate::config::SshSettings,
    password: String,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<SshCommand>,
    events: std::sync::mpsc::Sender<SshEvent>,
) -> Result<()> {
    if settings.host.trim().is_empty() {
        bail!("请填写主机地址");
    }
    let address = format!("{}:{}", settings.host.trim(), settings.port);

    let precheck = tokio::time::timeout(
        Duration::from_secs(6),
        tokio::net::TcpStream::connect(&address),
    )
    .await;
    match precheck {
        Err(_) => bail!("连接 {address} 超时（6 秒），请检查 IP、端口、网络和防火墙"),
        Ok(Err(err)) => bail!("无法连接 {address}：{err}"),
        Ok(Ok(stream)) => drop(stream),
    }

    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: Some(Duration::from_secs(20)),
        keepalive_max: 3,
        nodelay: true,
        preferred: preferred_algorithms(&settings),
        ..Default::default()
    });
    let handler = ClientHandler {
        host: settings.host.trim().to_string(),
        port: settings.port,
        known_hosts: Settings::known_hosts_path(),
    };
    let mut session = client::connect(config, address.as_str(), handler)
        .await
        .map_err(|err| anyhow!("SSH 握手失败：{err:#}"))?;

    authenticate(&mut session, &settings.username, &password).await?;

    let mut channel = session
        .channel_open_session()
        .await
        .map_err(|err| anyhow!("打开 SSH 会话失败：{err}"))?;
    channel
        .request_pty(true, "xterm-256color", 100, 30, 0, 0, &[])
        .await
        .map_err(|err| anyhow!("申请伪终端失败：{err}"))?;
    channel
        .request_shell(true)
        .await
        .map_err(|err| anyhow!("启动远程 shell 失败：{err}"))?;

    let _ = events.send(SshEvent::Connected);

    let session = Arc::new(Mutex::new(session));
    loop {
        tokio::select! {
            message = channel.wait() => match message {
                Some(ChannelMsg::Data { data }) => {
                    let _ = events.send(SshEvent::Received(data.to_vec()));
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    let _ = events.send(SshEvent::Received(data.to_vec()));
                }
                Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                    let _ = events.send(SshEvent::Closed("远程主机关闭了连接".into()));
                    break;
                }
                _ => {}
            },
            command = commands.recv() => match command {
                Some(SshCommand::Write(bytes)) => {
                    if let Err(err) = channel.data(&bytes[..]).await {
                        let _ = events.send(SshEvent::Closed(format!("发送数据失败：{err}")));
                        break;
                    }
                }
                Some(SshCommand::Sftp(request)) => {
                    let id = request.id();
                    let session = session.clone();
                    let events = events.clone();
                    tokio::spawn(async move {
                        if let Err(err) = serve_sftp(session, request, events.clone()).await {
                            let _ = events.send(SshEvent::Sftp(SftpEvent::Failed {
                                id,
                                message: format!("{err:#}"),
                            }));
                        }
                    });
                }
                Some(SshCommand::Disconnect) | None => {
                    let _ = channel.close().await;
                    let _ = events.send(SshEvent::Closed("已断开连接".into()));
                    break;
                }
            }
        }
    }
    Ok(())
}

async fn authenticate(
    session: &mut client::Handle<ClientHandler>,
    username: &str,
    password: &str,
) -> Result<()> {
    let result = session
        .authenticate_password(username, password)
        .await
        .map_err(|err| anyhow!("发送密码认证失败：{err}"))?;
    if result.success() {
        return Ok(());
    }

    let mut response = session
        .authenticate_keyboard_interactive_start(username, None::<String>)
        .await
        .map_err(|err| anyhow!("服务器不允许密码或键盘交互认证：{err}"))?;
    loop {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(()),
            KeyboardInteractiveAuthResponse::Failure {
                remaining_methods, ..
            } => {
                bail!(
                    "认证失败：用户名或密码错误。服务器允许的认证方式：{:?}",
                    remaining_methods
                );
            }
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                if prompts.is_empty() {
                    bail!("认证失败：服务器未提供可应答的密码提示");
                }
                let answers = vec![password.to_string(); prompts.len()];
                response = session
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(|err| anyhow!("键盘交互认证失败：{err}"))?;
            }
        }
    }
}

fn preferred_algorithms(settings: &crate::config::SshSettings) -> russh::Preferred {
    let mut preferred = russh::Preferred::default();
    if !settings.legacy_algorithms {
        return preferred;
    }

    let mut kex = preferred.kex.to_vec();
    for algorithm in [
        russh::kex::ECDH_SHA2_NISTP256,
        russh::kex::DH_G14_SHA256,
        russh::kex::DH_GEX_SHA256,
        russh::kex::DH_G14_SHA1,
        russh::kex::DH_GEX_SHA1,
        russh::kex::DH_G1_SHA1,
    ] {
        if !kex.contains(&algorithm) {
            kex.push(algorithm);
        }
    }
    preferred.kex = Cow::Owned(kex);

    let mut ciphers = preferred.cipher.to_vec();
    for algorithm in [
        russh::cipher::AES_256_CBC,
        russh::cipher::AES_128_CBC,
        russh::cipher::AES_256_CTR,
        russh::cipher::TRIPLE_DES_CBC,
    ] {
        if !ciphers.contains(&algorithm) {
            ciphers.push(algorithm);
        }
    }
    preferred.cipher = Cow::Owned(ciphers);

    let mut macs = preferred.mac.to_vec();
    if !macs.contains(&russh::mac::HMAC_SHA1) {
        macs.push(russh::mac::HMAC_SHA1);
    }
    preferred.mac = Cow::Owned(macs);

    let mut keys = preferred.key.to_vec();
    if !keys.contains(&russh::keys::Algorithm::Dsa) {
        keys.push(russh::keys::Algorithm::Dsa);
    }
    preferred.key = Cow::Owned(keys);

    preferred
}

async fn serve_sftp(
    session: Arc<Mutex<client::Handle<ClientHandler>>>,
    request: SftpRequest,
    events: std::sync::mpsc::Sender<SshEvent>,
) -> Result<()> {
    let id = request.id();
    let channel = {
        let handle = session.lock().await;
        handle
            .channel_open_session()
            .await
            .context("打开 SFTP 通道失败")?
    };
    channel
        .request_subsystem(true, "sftp")
        .await
        .context("请求 SFTP 子系统失败（服务器可能未启用 sftp）")?;
    let sftp = SftpSession::new(channel.into_stream())
        .await
        .context("初始化 SFTP 会话失败（服务器可能未启用 sftp）")?;
    let sftp = Arc::new(sftp);

    let event = match request {
        SftpRequest::List { id, path } => list_dir(&sftp, id, &path).await,
        SftpRequest::Upload {
            id,
            local,
            remote_dir,
            overwrite,
        } => upload_file(&sftp, &events, id, &local, &remote_dir, overwrite).await,
        SftpRequest::Download {
            id,
            remote,
            local,
            overwrite,
        } => download_file(&sftp, &events, id, &remote, &local, overwrite).await,
    };

    match event {
        Ok(event) => {
            let _ = events.send(SshEvent::Sftp(event));
            Ok(())
        }
        Err(err) => {
            let _ = events.send(SshEvent::Sftp(SftpEvent::Failed {
                id,
                message: format!("{err:#}"),
            }));
            Ok(())
        }
    }
}

async fn list_dir(sftp: &SftpSession, id: u64, path: &str) -> Result<SftpEvent> {
    let target = if path.trim().is_empty() {
        "/".to_string()
    } else {
        path.trim().to_string()
    };
    let dir = sftp
        .read_dir(target.clone())
        .await
        .with_context(|| format!("读取远程目录失败：{target}"))?;
    let mut entries: Vec<RemoteEntry> = Vec::new();
    for entry in dir {
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        entries.push(RemoteEntry {
            name,
            path: entry.path(),
            is_dir: entry.file_type().is_dir(),
            size: entry.metadata().len(),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(SftpEvent::Listed {
        id,
        path: target,
        entries,
    })
}

async fn upload_file(
    sftp: &SftpSession,
    events: &std::sync::mpsc::Sender<SshEvent>,
    id: u64,
    local: &Path,
    remote_dir: &str,
    overwrite: bool,
) -> Result<SftpEvent> {
    let name = local
        .file_name()
        .ok_or_else(|| anyhow!("本地文件路径无效：{}", local.display()))?
        .to_string_lossy()
        .to_string();
    let metadata = tokio::fs::metadata(local)
        .await
        .with_context(|| format!("无法读取本地文件：{}", local.display()))?;
    if !metadata.is_file() {
        bail!("不是普通文件：{}", local.display());
    }
    let total = metadata.len();
    let remote = remote_join(remote_dir, &name);
    if !overwrite && sftp.try_exists(remote.clone()).await.unwrap_or(false) {
        bail!("远程已存在 {remote}，如需覆盖请勾选“允许覆盖”");
    }

    let mut source = tokio::fs::File::open(local)
        .await
        .with_context(|| format!("打开本地文件失败：{}", local.display()))?;
    let mut target = sftp
        .open_with_flags(
            remote.clone(),
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        )
        .await
        .with_context(|| format!("创建远程文件失败：{remote}"))?;

    let mut buffer = vec![0u8; TRANSFER_BUFFER];
    let mut transferred = 0u64;
    let mut last_report = Instant::now();
    loop {
        let read = source
            .read(&mut buffer)
            .await
            .with_context(|| format!("读取本地文件失败：{}", local.display()))?;
        if read == 0 {
            break;
        }
        target
            .write_all(&buffer[..read])
            .await
            .with_context(|| format!("写入远程文件失败：{remote}"))?;
        transferred += read as u64;
        if last_report.elapsed() >= Duration::from_millis(80) {
            let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
                id,
                transferred,
                total,
            }));
            last_report = Instant::now();
        }
    }
    target.shutdown().await.ok();
    let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
        id,
        transferred,
        total,
    }));
    Ok(SftpEvent::Finished {
        id,
        message: format!(
            "已上传 {} → {}（{} 字节）",
            local.display(),
            remote,
            transferred
        ),
        uploaded: true,
    })
}

async fn download_file(
    sftp: &SftpSession,
    events: &std::sync::mpsc::Sender<SshEvent>,
    id: u64,
    remote: &str,
    local: &Path,
    overwrite: bool,
) -> Result<SftpEvent> {
    let metadata = sftp
        .metadata(remote.to_string())
        .await
        .with_context(|| format!("远程文件不存在或不可读：{remote}"))?;
    if metadata.is_dir() {
        bail!("不能下载目录：{remote}");
    }
    let total = metadata.len();
    if !overwrite && tokio::fs::try_exists(local).await.unwrap_or(false) {
        bail!("本地已存在 {}，如需覆盖请勾选“允许覆盖”", local.display());
    }
    if let Some(parent) = local.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("创建本地目录失败：{}", parent.display()))?;
    }

    let mut source = sftp
        .open(remote.to_string())
        .await
        .with_context(|| format!("打开远程文件失败：{remote}"))?;
    let mut target = tokio::fs::File::create(local)
        .await
        .with_context(|| format!("创建本地文件失败：{}", local.display()))?;

    let mut buffer = vec![0u8; TRANSFER_BUFFER];
    let mut transferred = 0u64;
    let mut last_report = Instant::now();
    loop {
        let read = source
            .read(&mut buffer)
            .await
            .with_context(|| format!("读取远程文件失败：{remote}"))?;
        if read == 0 {
            break;
        }
        target
            .write_all(&buffer[..read])
            .await
            .with_context(|| format!("写入本地文件失败：{}", local.display()))?;
        transferred += read as u64;
        if last_report.elapsed() >= Duration::from_millis(80) {
            let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
                id,
                transferred,
                total,
            }));
            last_report = Instant::now();
        }
    }
    target.flush().await.ok();
    let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
        id,
        transferred,
        total,
    }));
    Ok(SftpEvent::Finished {
        id,
        message: format!(
            "已下载 {} → {}（{} 字节）",
            remote,
            local.display(),
            transferred
        ),
        uploaded: false,
    })
}

pub fn remote_join(dir: &str, name: &str) -> String {
    let dir = dir.trim();
    if dir.is_empty() || dir == "." {
        return name.to_string();
    }
    if dir.ends_with('/') {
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
        assert_eq!(remote_join("/tmp", "a.txt"), "/tmp/a.txt");
        assert_eq!(remote_join("/tmp/", "a.txt"), "/tmp/a.txt");
        assert_eq!(remote_join(".", "a.txt"), "a.txt");
        assert_eq!(remote_join("", "a.txt"), "a.txt");
        assert_eq!(remote_join("/", "a.txt"), "/a.txt");
    }

    #[test]
    fn legacy_algorithms_are_appended_after_defaults() {
        let settings = crate::config::SshSettings::default();
        let preferred = preferred_algorithms(&settings);
        let kex = preferred.kex.to_vec();
        assert!(kex.len() > 3);
        assert!(kex.contains(&russh::kex::DH_G14_SHA1));
        let default_count = russh::Preferred::default().kex.len();
        assert_eq!(&kex[..default_count], &russh::Preferred::default().kex[..]);
    }

    fn next_sftp_event(handle: &SshHandle, timeout: Duration) -> Option<SftpEvent> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match handle.events.recv_timeout(Duration::from_millis(100)) {
                Ok(SshEvent::Sftp(event)) => return Some(event),
                Ok(SshEvent::Closed(message)) => panic!("连接被关闭：{message}"),
                Ok(_) => {}
                Err(_) => {}
            }
        }
        None
    }

    #[test]
    #[ignore]
    fn real_ssh_and_sftp_roundtrip() {
        let host = std::env::var("SSCOM_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".into());
        let port: u16 = std::env::var("SSCOM_TEST_PORT")
            .unwrap_or_else(|_| "2222".into())
            .parse()
            .unwrap();
        let username = std::env::var("SSCOM_TEST_USER").unwrap_or_else(|_| "sscomtest".into());
        let password = std::env::var("SSCOM_TEST_PASS").unwrap_or_else(|_| "testpass".into());
        let settings = crate::config::SshSettings {
            host,
            port,
            username,
            legacy_algorithms: true,
        };
        let handle = SshHandle::spawn(settings, password);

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
                Some(_) => {}
                None => {}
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
            local: source.clone(),
            remote_dir: ".".into(),
            overwrite: true,
        }));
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
                Some(_) => {}
                None => {}
            }
        }
        assert!(uploaded, "上传未完成");

        let target = local_dir.join("download.bin");
        let _ = std::fs::remove_file(&target);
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
                Some(_) => {}
                None => {}
            }
        }
        assert!(downloaded, "下载未完成");
        assert_eq!(std::fs::read(&target).unwrap(), content, "回读内容不一致");
        println!("SFTP_ROUNDTRIP_OK {} bytes", content.len());
        handle.send(SshCommand::Disconnect);
    }
}
