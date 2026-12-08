use anyhow::{Context, Result, anyhow, bail};
use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::PublicKeyOrCertificate;
use russh::{ChannelMsg, Disconnect};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::OpenFlags;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CHUNK: usize = 32 * 1024;

#[derive(Clone, Debug)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
}

#[derive(Clone, Debug)]
pub enum SftpRequest {
    List {
        id: u64,
        path: String,
    },
    Upload {
        id: u64,
        local: String,
        remote: String,
    },
    Download {
        id: u64,
        remote: String,
        local: String,
    },
    Delete {
        id: u64,
        path: String,
        is_dir: bool,
    },
    Mkdir {
        id: u64,
        path: String,
    },
}

#[derive(Clone, Debug)]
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
        refresh: Option<String>,
    },
    Failed {
        id: u64,
        error: String,
    },
}

#[derive(Debug)]
pub enum SshEvent {
    Status(String),
    Output(String),
    Sftp(SftpEvent),
    Disconnected,
}

#[derive(Debug)]
pub enum SshCommand {
    Write(Vec<u8>),
    Sftp(SftpRequest),
    Disconnect,
}

pub struct SshHandle {
    tx: UnboundedSender<SshCommand>,
}

impl SshHandle {
    pub fn send(&self, cmd: SshCommand) {
        let _ = self.tx.send(cmd);
    }
}

struct ClientHandler;

impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

pub fn spawn(config: SshConfig, events: Sender<SshEvent>) -> SshHandle {
    let (tx, rx) = unbounded_channel();
    tokio::spawn(async move {
        if let Err(e) = run(config.clone(), events.clone(), rx).await {
            let _ = events.send(SshEvent::Status(format!("连接失败: {e:#}")));
            let _ = events.send(SshEvent::Disconnected);
        }
    });
    SshHandle { tx }
}

async fn connect_session(config: &SshConfig) -> Result<Handle<ClientHandler>> {
    let ssh_config = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(120)),
        nodelay: true,
        ..Default::default()
    });
    let addr = (config.host.clone(), config.port);
    let mut session = tokio::time::timeout(
        CONNECT_TIMEOUT,
        client::connect(ssh_config, addr, ClientHandler),
    )
    .await
    .map_err(|_| anyhow!("连接 {}:{} 超时", config.host, config.port))??;

    let mut ok = session
        .authenticate_password(&config.username, &config.password)
        .await
        .context("密码认证请求失败")?
        .success();
    if !ok {
        let mut response = session
            .authenticate_keyboard_interactive_start(&config.username, None::<String>)
            .await
            .context("键盘交互认证请求失败")?;
        loop {
            match response {
                KeyboardInteractiveAuthResponse::Success => {
                    ok = true;
                    break;
                }
                KeyboardInteractiveAuthResponse::Failure { .. } => break,
                KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                    let answers = prompts
                        .iter()
                        .map(|_| config.password.clone())
                        .collect::<Vec<_>>();
                    response = session
                        .authenticate_keyboard_interactive_respond(answers)
                        .await
                        .context("键盘交互认证应答失败")?;
                }
            }
        }
    }
    if !ok {
        bail!("认证失败，请检查用户名和密码");
    }
    Ok(session)
}

async fn run(
    config: SshConfig,
    events: Sender<SshEvent>,
    mut commands: UnboundedReceiver<SshCommand>,
) -> Result<()> {
    let _ = events.send(SshEvent::Status(format!(
        "正在连接 {}:{} ...",
        config.host, config.port
    )));
    let session = connect_session(&config).await?;
    let _ = events.send(SshEvent::Status("认证成功，正在打开终端...".into()));

    let mut channel = session.channel_open_session().await?;
    channel
        .request_pty(true, "xterm-256color", 160, 48, 0, 0, &[])
        .await?;
    channel.request_shell(true).await?;
    let mut writer = channel.make_writer();

    // 关闭远端回显与提示符，并输出唯一就绪标记。
    // 标记使用八进制转义，避免初始化命令行本身被回显时误匹配。
    let init = b"stty -echo 2>/dev/null; if command -v unsetopt >/dev/null 2>&1; then unsetopt zle 2>/dev/null; fi; set +o emacs 2>/dev/null; set +o vi 2>/dev/null; export PS1='' PS2=''; unset PROMPT_COMMAND; printf '\\137\\137\\123\\123\\103\\117\\115\\137\\122\\105\\101\\104\\131\\137\\137\\n'\n";
    writer.write_all(init).await?;
    writer.flush().await?;
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut ready = false;
    let mut pending = String::new();

    let _ = events.send(SshEvent::Status("已连接".into()));
    let _ = events.send(SshEvent::Output("\x1b[2J".into()));

    loop {
        tokio::select! {
            message = channel.wait() => {
                match message {
                    Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                        if data.is_empty() {
                            continue;
                        }
                        let mut text = String::from_utf8_lossy(&data).into_owned();
                        if !ready {
                            pending.push_str(&text);
                            if let Some(position) = pending.find("__SSCOM_READY__") {
                                ready = true;
                                text = pending[position + "__SSCOM_READY__".len()..].to_string();
                                pending.clear();
                                text = text.trim_start_matches(['\r', '\n']).to_string();
                            } else if tokio::time::Instant::now() >= ready_deadline {
                                ready = true;
                                text = std::mem::take(&mut pending);
                            } else {
                                if pending.len() > 8192 {
                                    let mut cut = pending.len() - 64;
                                    while cut < pending.len() && !pending.is_char_boundary(cut) {
                                        cut += 1;
                                    }
                                    pending.drain(..cut);
                                }
                                continue;
                            }
                        }
                        if !text.is_empty()
                            && events.send(SshEvent::Output(text)).is_err()
                        {
                            return Ok(());
                        }
                    }
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                        let _ = events.send(SshEvent::Status("连接已关闭".into()));
                        let _ = events.send(SshEvent::Disconnected);
                        return Ok(());
                    }
                    _ => {}
                }
            }
            command = commands.recv() => {
                match command {
                    Some(SshCommand::Write(bytes)) => {
                        writer.write_all(&bytes).await.context("写入 SSH 通道失败")?;
                        writer.flush().await?;
                    }
                    Some(SshCommand::Sftp(request)) => {
                        tokio::spawn(handle_sftp(config.clone(), events.clone(), request));
                    }
                    Some(SshCommand::Disconnect) | None => {
                        let _ = channel.close().await;
                        let _ = session.disconnect(Disconnect::ByApplication, "", "en").await;
                        let _ = events.send(SshEvent::Status("已断开".into()));
                        let _ = events.send(SshEvent::Disconnected);
                        return Ok(());
                    }
                }
            }
        }
    }
}

async fn handle_sftp(config: SshConfig, events: Sender<SshEvent>, request: SftpRequest) {
    let id = match &request {
        SftpRequest::List { id, .. }
        | SftpRequest::Upload { id, .. }
        | SftpRequest::Download { id, .. }
        | SftpRequest::Delete { id, .. }
        | SftpRequest::Mkdir { id, .. } => *id,
    };
    if let Err(e) = execute_sftp(config, &events, request).await {
        let _ = events.send(SshEvent::Sftp(SftpEvent::Failed {
            id,
            error: format!("{e:#}"),
        }));
    }
}

async fn execute_sftp(
    config: SshConfig,
    events: &Sender<SshEvent>,
    request: SftpRequest,
) -> Result<()> {
    let session = connect_session(&config).await?;
    let channel = session.channel_open_session().await?;
    channel.request_subsystem(true, "sftp").await?;
    let stream = channel.into_stream();
    let sftp = SftpSession::new(stream).await.context("SFTP 初始化失败")?;

    match request {
        SftpRequest::List { id, path } => {
            let resolved = sftp.canonicalize(&path).await.unwrap_or(path.clone());
            let mut entries = Vec::new();
            for item in sftp.read_dir(&resolved).await? {
                let name = item.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let metadata = item.metadata();
                entries.push(RemoteEntry {
                    name,
                    path: item.path(),
                    is_dir: metadata.is_dir(),
                    size: metadata.len(),
                    modified: metadata.modified().ok().and_then(system_secs).unwrap_or(0),
                });
            }
            entries.sort_by(|a, b| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            let _ = events.send(SshEvent::Sftp(SftpEvent::Listed {
                id,
                path: resolved,
                entries,
            }));
        }
        SftpRequest::Upload { id, local, remote } => {
            let total = tokio::fs::metadata(&local)
                .await
                .with_context(|| format!("读取本地文件 {local} 失败"))?
                .len();
            let mut source = tokio::fs::File::open(&local)
                .await
                .with_context(|| format!("打开本地文件 {local} 失败"))?;
            let mut target = sftp
                .open_with_flags(
                    &remote,
                    OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::TRUNCATE,
                )
                .await
                .with_context(|| format!("创建远端文件 {remote} 失败"))?;
            let mut buffer = vec![0u8; CHUNK];
            let mut transferred = 0u64;
            let mut last = tokio::time::Instant::now();
            loop {
                let read = source.read(&mut buffer).await?;
                if read == 0 {
                    break;
                }
                target
                    .write_all(&buffer[..read])
                    .await
                    .with_context(|| format!("写入远端文件 {remote} 失败"))?;
                transferred += read as u64;
                if last.elapsed() >= Duration::from_millis(80) {
                    last = tokio::time::Instant::now();
                    let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
                        id,
                        transferred,
                        total,
                    }));
                }
            }
            target.shutdown().await.ok();
            let refresh = parent_of(&remote);
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("上传完成: {remote}"),
                refresh,
            }));
        }
        SftpRequest::Download { id, remote, local } => {
            let mut source = sftp
                .open(&remote)
                .await
                .with_context(|| format!("打开远端文件 {remote} 失败"))?;
            let total = sftp.metadata(&remote).await.map(|m| m.len()).unwrap_or(0);
            if let Some(parent) = std::path::Path::new(&local).parent() {
                tokio::fs::create_dir_all(parent).await.ok();
            }
            let mut target = tokio::fs::File::create(&local)
                .await
                .with_context(|| format!("创建本地文件 {local} 失败"))?;
            let mut buffer = vec![0u8; CHUNK];
            let mut transferred = 0u64;
            let mut last = tokio::time::Instant::now();
            loop {
                let read = source.read(&mut buffer).await?;
                if read == 0 {
                    break;
                }
                target.write_all(&buffer[..read]).await?;
                transferred += read as u64;
                if last.elapsed() >= Duration::from_millis(80) {
                    last = tokio::time::Instant::now();
                    let _ = events.send(SshEvent::Sftp(SftpEvent::Progress {
                        id,
                        transferred,
                        total,
                    }));
                }
            }
            target.flush().await?;
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("下载完成: {local}（{transferred} 字节）"),
                refresh: None,
            }));
        }
        SftpRequest::Delete { id, path, is_dir } => {
            if is_dir {
                sftp.remove_dir(&path)
                    .await
                    .with_context(|| format!("删除目录 {path} 失败（可能非空）"))?;
            } else {
                sftp.remove_file(&path)
                    .await
                    .with_context(|| format!("删除文件 {path} 失败"))?;
            }
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已删除: {path}"),
                refresh: parent_of(&path),
            }));
        }
        SftpRequest::Mkdir { id, path } => {
            sftp.create_dir(&path)
                .await
                .with_context(|| format!("创建目录 {path} 失败"))?;
            let _ = events.send(SshEvent::Sftp(SftpEvent::Finished {
                id,
                message: format!("已创建目录: {path}"),
                refresh: parent_of(&path),
            }));
        }
    }
    let _ = sftp.close().await;
    let _ = session
        .disconnect(Disconnect::ByApplication, "", "en")
        .await;
    Ok(())
}

fn system_secs(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

pub fn parent_of(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Some("/".into());
    }
    match trimmed.rsplit_once('/') {
        Some(("", _)) => Some("/".into()),
        Some((parent, _)) => Some(parent.to_string()),
        None => Some(".".into()),
    }
}

pub fn join_remote(base: &str, name: &str) -> String {
    if name.starts_with('/') {
        name.to_string()
    } else if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents() {
        assert_eq!(parent_of("/root/a.txt").as_deref(), Some("/root"));
        assert_eq!(parent_of("/root").as_deref(), Some("/"));
        assert_eq!(parent_of("/").as_deref(), Some("/"));
        assert_eq!(parent_of("a.txt").as_deref(), Some("."));
    }

    #[test]
    fn joins() {
        assert_eq!(join_remote("/root", "a"), "/root/a");
        assert_eq!(join_remote("/root/", "a"), "/root/a");
        assert_eq!(join_remote("/root", "/etc"), "/etc");
    }
}
