use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys::known_hosts;
use russh::{ChannelMsg, Disconnect};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::config::SshSettings;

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

struct SshHandler {
    host: String,
    port: u16,
    trust_unknown_host: bool,
}

impl client::Handler for SshHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let public_key = server_public_key.public_key();
        match known_hosts::check_known_hosts(&self.host, self.port, &public_key) {
            Ok(true) => Ok(true),
            Ok(false) if self.trust_unknown_host => {
                let has_any_record = known_hosts::known_host_keys(&self.host, self.port)
                    .is_ok_and(|records| !records.is_empty());
                if has_any_record {
                    eprintln!("SSH 服务器提供了与 known_hosts 不同算法的主机密钥，已拒绝");
                    return Err(russh::Error::KeyChanged { line: 0 });
                }
                known_hosts::learn_known_hosts(&self.host, self.port, &public_key)?;
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(error) => {
                eprintln!("SSH 主机密钥校验失败：{error}");
                Err(russh::Error::KeyChanged { line: 0 })
            }
        }
    }
}

pub struct SshConnection {
    command_tx: UnboundedSender<SshCommand>,
    event_rx: UnboundedReceiver<SshEvent>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl SshConnection {
    pub fn connect(
        settings: &SshSettings,
        password: String,
        trust_unknown_host: bool,
    ) -> Result<Self> {
        if settings.host.trim().is_empty() {
            return Err(anyhow!("请填写 SSH 主机地址"));
        }
        if settings.username.trim().is_empty() {
            return Err(anyhow!("请填写 SSH 用户名"));
        }

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .context("无法创建 SSH 网络运行时")?;
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let settings = settings.clone();

        runtime.spawn(async move {
            if let Err(error) = run_session(
                settings,
                password,
                trust_unknown_host,
                command_rx,
                event_tx.clone(),
            )
            .await
            {
                let _ = event_tx.send(SshEvent::Closed(Some(format!("{error:#}"))));
            }
        });

        Ok(Self {
            command_tx,
            event_rx,
            runtime: Some(runtime),
        })
    }

    pub fn try_recv(&mut self) -> Option<SshEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn send(&self, bytes: Vec<u8>) -> Result<()> {
        self.command_tx
            .send(SshCommand::Write(bytes))
            .map_err(|_| anyhow!("SSH 会话已关闭"))
    }

    pub fn close(&mut self) {
        let _ = self.command_tx.send(SshCommand::Close);
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

impl Drop for SshConnection {
    fn drop(&mut self) {
        self.close();
    }
}

fn is_password_prompt(prompt: &str) -> bool {
    let prompt = prompt.to_ascii_lowercase();
    prompt.contains("password")
        || prompt.contains("passwd")
        || prompt.contains("密码")
        || prompt.contains("口令")
}

async fn run_session(
    settings: SshSettings,
    password: String,
    trust_unknown_host: bool,
    mut command_rx: UnboundedReceiver<SshCommand>,
    event_tx: UnboundedSender<SshEvent>,
) -> Result<()> {
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        inactivity_timeout: None,
        ..Default::default()
    });
    let handler = SshHandler {
        host: settings.host.trim().to_owned(),
        port: settings.port,
        trust_unknown_host,
    };
    let address = (settings.host.trim(), settings.port);
    let mut session = tokio::time::timeout(
        Duration::from_secs(settings.connect_timeout_secs.max(3)),
        client::connect(config, address, handler),
    )
    .await
    .context("SSH 连接超时")?
    .context("SSH 连接失败，请检查地址、端口和网络")?;

    let auth = session
        .authenticate_password(settings.username.trim(), password.clone())
        .await
        .context("SSH 密码认证请求失败")?;
    let authenticated = if auth.success() {
        true
    } else {
        match session
            .authenticate_keyboard_interactive_start(settings.username.trim(), None::<String>)
            .await
        {
            Ok(KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. }) => {
                if prompts.is_empty()
                    || prompts
                        .iter()
                        .any(|prompt| !is_password_prompt(&prompt.prompt))
                {
                    return Err(anyhow!(
                        "服务器要求验证码或额外键盘交互，当前版本仅支持密码提示"
                    ));
                }
                let responses = prompts.iter().map(|_| password.clone()).collect::<Vec<_>>();
                match session
                    .authenticate_keyboard_interactive_respond(responses)
                    .await?
                {
                    KeyboardInteractiveAuthResponse::Success => true,
                    KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                        if prompts
                            .iter()
                            .any(|prompt| !is_password_prompt(&prompt.prompt))
                        {
                            return Err(anyhow!("服务器要求额外验证，无法继续自动登录"));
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

    if !authenticated {
        return Err(anyhow!(
            "SSH 登录失败：用户名或密码错误，或服务器拒绝密码登录"
        ));
    }

    let channel = session.channel_open_session().await?;
    channel
        .request_pty(false, "xterm-256color", 120, 35, 0, 0, &[])
        .await?;
    channel.request_shell(false).await?;
    let _ = event_tx.send(SshEvent::Connected);

    let mut channel = channel;
    loop {
        tokio::select! {
            command = command_rx.recv() => {
                match command {
                    Some(SshCommand::Write(bytes)) => {
                        channel.data_bytes(bytes.clone()).await?;
                        let _ = event_tx.send(SshEvent::Sent(bytes.len()));
                    }
                    Some(SshCommand::Close) | None => {
                        let _ = channel.eof().await;
                        let _ = session.disconnect(Disconnect::ByApplication, "用户断开", "zh-CN").await;
                        let _ = event_tx.send(SshEvent::Closed(None));
                        return Ok(());
                    }
                }
            }
            message = channel.wait() => {
                match message {
                    Some(ChannelMsg::Data { data }) => {
                        let _ = event_tx.send(SshEvent::Received(data.to_vec()));
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        let _ = event_tx.send(SshEvent::Received(data.to_vec()));
                    }
                    Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                        let _ = event_tx.send(SshEvent::Closed(None));
                        return Ok(());
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        let _ = event_tx.send(SshEvent::Closed(Some(format!(
                            "远程 shell 已退出（状态码 {exit_status}）"
                        ))));
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
    }
}
