use chrono::{DateTime, Local};
use eframe::egui::{
    self, Align, Color32, ComboBox, Context, FontId, Layout, RichText, ScrollArea, SidePanel,
    TopBottomPanel, Ui, Vec2,
};
use sscom_rs::config::{
    self, AppSettings, ConnectionMode, FlowControlSetting, ParitySetting, QuickCommand,
    SerialSettings,
};
use sscom_rs::console_login::ConsoleLogin;
use sscom_rs::protocol::{self, LineEnding, TextEncoding};
use sscom_rs::serial::{PortInfo, SerialConnection, SerialEvent, list_ports};
use sscom_rs::ssh::{RemoteEntry, SftpEvent, SftpRequest, SshConnection, SshEvent};
use sscom_rs::terminal::AnsiFilter;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::time::{Duration, Instant};

const MAX_LOG: usize = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Serial,
    Terminal,
    Files,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SftpOp {
    List,
    Upload,
    Download,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Rx,
    Tx,
}
struct Entry {
    time: DateTime<Local>,
    dir: Dir,
    bytes: Vec<u8>,
    ssh: bool,
}

pub struct SerialApp {
    s: AppSettings,
    ports: Vec<PortInfo>,
    serial: Option<SerialConnection>,
    ssh: Option<SshConnection>,
    ssh_password: String,
    console_password: String,
    trust: bool,
    connecting: bool,
    attempt: Instant,
    input: String,
    entries: Vec<Entry>,
    log_bytes: usize,
    display: String,
    dirty: bool,
    rx: u64,
    tx: u64,
    pending: VecDeque<Vec<u8>>,
    status: String,
    error: bool,
    timed: bool,
    next_tick: Instant,
    help: bool,
    quick_send: Option<QuickCommand>,
    last_ports: Instant,
    saved_json: String,
    last_save: Instant,
    tab: MainTab,
    terminal_output: String,
    terminal_filter: AnsiFilter,
    terminal_decoder: encoding_rs::Decoder,
    terminal_dirty: bool,
    ssh_command: String,
    ssh_history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    sftp_path: String,
    sftp_entries: Vec<RemoteEntry>,
    sftp_selected: Option<usize>,
    sftp_busy: bool,
    sftp_message: String,
    sftp_error: bool,
    sftp_overwrite: bool,
    sftp_next_id: u64,
    sftp_ops: HashMap<u64, SftpOp>,
    sftp_transfer: Option<(String, u64, u64)>,
}

impl SerialApp {
    pub fn new(s: AppSettings) -> Self {
        let saved_json = serde_json::to_string(&s).unwrap_or_default();
        let ssh_mode = s.connection_mode == ConnectionMode::Ssh;
        let terminal_decoder = encoding_rs::UTF_8.new_decoder();
        let mut a = Self {
            s,
            ports: Vec::new(),
            serial: None,
            ssh: None,
            // The user explicitly supplied the target's initial password.
            // Keep it in memory only; settings serialization never sees it.
            ssh_password: "root".into(),
            console_password: String::new(),
            trust: false,
            connecting: false,
            attempt: Instant::now(),
            input: String::new(),
            entries: Vec::new(),
            log_bytes: 0,
            display: String::new(),
            dirty: false,
            rx: 0,
            tx: 0,
            pending: VecDeque::new(),
            status: if ssh_mode {
                "目标 192.168.0.100:22，初始密码已填入（仅本次运行）；首次连接请勾选信任新主机"
                    .into()
            } else {
                "就绪：选择串口后打开".into()
            },
            error: false,
            timed: false,
            next_tick: Instant::now(),
            help: false,
            quick_send: None,
            last_ports: Instant::now(),
            saved_json,
            last_save: Instant::now(),
            tab: if ssh_mode {
                MainTab::Terminal
            } else {
                MainTab::Serial
            },
            terminal_output: String::new(),
            terminal_filter: AnsiFilter::default(),
            terminal_decoder,
            terminal_dirty: false,
            ssh_command: String::new(),
            ssh_history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            sftp_path: ".".into(),
            sftp_entries: Vec::new(),
            sftp_selected: None,
            sftp_busy: false,
            sftp_message: String::new(),
            sftp_error: false,
            sftp_overwrite: false,
            sftp_next_id: 1,
            sftp_ops: HashMap::new(),
            sftp_transfer: None,
        };
        a.refresh_ports();
        a
    }

    fn connected(&self) -> bool {
        self.serial.is_some() || self.ssh.is_some()
    }
    fn is_ssh(&self) -> bool {
        self.s.connection_mode == ConnectionMode::Ssh
    }

    fn select_tab(&mut self, tab: MainTab) {
        if self.connecting {
            return;
        }
        if self.serial.is_some() && tab != MainTab::Serial {
            return;
        }
        if self.ssh.is_some() && tab == MainTab::Serial {
            return;
        }
        self.tab = tab;
        self.s.connection_mode = if tab == MainTab::Serial {
            ConnectionMode::Serial
        } else {
            ConnectionMode::Ssh
        };
        if tab == MainTab::Terminal {
            self.s.send_line_ending = LineEnding::Cr;
        }
        if tab == MainTab::Files && self.ssh.is_some() {
            self.request_sftp_list();
        }
    }

    fn refresh_ports(&mut self) {
        self.ports = list_ports();
        self.last_ports = Instant::now();
        if self.s.serial.port.is_empty()
            && let Some(p) = self.ports.first()
        {
            self.s.serial.port = p.name.clone();
        }
    }
    fn status(&mut self, msg: impl Into<String>, err: bool) {
        self.status = msg.into();
        self.error = err;
    }

    fn toggle(&mut self) {
        if self.connected() || self.connecting {
            self.close("连接已关闭", false);
            return;
        }
        self.timed = false;
        self.pending.clear();
        if self.is_ssh() {
            if self.ssh_password.is_empty() {
                self.status("请输入 SSH 密码", true);
                return;
            }
            match SshConnection::connect(&self.s.ssh, self.ssh_password.clone(), self.trust) {
                Ok(c) => {
                    self.ssh = Some(c);
                    self.connecting = true;
                    self.attempt = Instant::now();
                    self.status(
                        format!("正在连接 {}:{} …", self.s.ssh.host, self.s.ssh.port),
                        false,
                    );
                }
                Err(e) => self.status(format!("{e:#}"), true),
            }
            return;
        }
        if let Err(e) = validate_serial(&self.s.serial) {
            self.status(e, true);
            return;
        }
        let login = if self.s.console_login.enabled {
            if self.console_password.is_empty() {
                self.status("请输入控制台登录密码", true);
                return;
            }
            Some(ConsoleLogin::with_timeout(
                self.s.console_login.username.clone(),
                self.console_password.clone(),
                Duration::from_secs(self.s.console_login.prompt_timeout_secs.max(3)),
            ))
        } else {
            None
        };
        match SerialConnection::open_with_login(&self.s.serial, self.s.dtr, self.s.rts, login) {
            Ok(c) => {
                self.serial = Some(c);
                self.status(
                    format!(
                        "已打开 {} @ {} bps",
                        self.s.serial.port, self.s.serial.baud_rate
                    ),
                    false,
                );
            }
            Err(e) => self.status(format!("{e:#}"), true),
        }
    }

    fn close(&mut self, msg: &str, err: bool) {
        if let Some(mut c) = self.serial.take() {
            c.close();
        }
        if let Some(mut c) = self.ssh.take() {
            c.close();
        }
        self.connecting = false;
        self.timed = false;
        self.pending.clear();
        self.sftp_ops.clear();
        self.sftp_busy = false;
        self.sftp_transfer = None;
        self.status(msg, err);
    }

    fn poll_serial(&mut self) {
        let mut events = Vec::new();
        let mut closed = None;
        if let Some(c) = self.serial.as_ref() {
            for _ in 0..512 {
                match c.try_recv() {
                    Ok(e) => events.push(e),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => {
                        closed = Some(Some("串口线程意外退出".into()));
                        break;
                    }
                }
            }
        }
        for e in events {
            match e {
                SerialEvent::Received(b) => {
                    self.rx += b.len() as u64;
                    self.log(Dir::Rx, b, false);
                }
                SerialEvent::Sent(n) => {
                    self.tx += n as u64;
                    let b = self.pending.pop_front().unwrap_or_default();
                    if self.s.show_sent && !b.is_empty() {
                        self.log(Dir::Tx, b, false);
                    }
                }
                SerialEvent::Closed(e) => {
                    closed = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = closed {
            match e {
                Some(e) => self.close(&e, true),
                None => self.close("串口已断开", false),
            }
        }
    }

    fn poll_ssh(&mut self) {
        let mut events = Vec::new();
        if let Some(c) = self.ssh.as_mut() {
            for _ in 0..512 {
                match c.try_recv() {
                    Some(e) => events.push(e),
                    None => break,
                }
            }
        }
        let mut closed = None;
        for e in events {
            match e {
                SshEvent::Connected => {
                    self.connecting = false;
                    self.status(
                        format!("SSH 已登录 {}@{}", self.s.ssh.username, self.s.ssh.host),
                        false,
                    );
                    self.terminal_output.clear();
                    self.terminal_filter = AnsiFilter::default();
                    self.reset_ssh_decoder();
                    self.terminal_dirty = true;
                    self.sftp_path = ".".into();
                    self.sftp_entries.clear();
                    self.sftp_message = "打开“SSH 文件”页可浏览和传输文件".into();
                    self.sftp_error = false;
                }
                SshEvent::Received(b) => {
                    self.rx += b.len() as u64;
                    self.append_ssh_output(&b);
                }
                SshEvent::Sent(n) => {
                    self.tx += n as u64;
                    let b = self.pending.pop_front().unwrap_or_default();
                    if self.s.show_sent && !b.is_empty() {
                        self.log(Dir::Tx, b, false);
                    }
                }
                SshEvent::Sftp(event) => self.handle_sftp_event(event),
                SshEvent::Closed(e) => {
                    closed = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = closed {
            match e {
                Some(e) => self.close(&e, true),
                None => self.close("SSH 连接已断开", false),
            }
        } else if self.ssh.is_some()
            && self.connecting
            && self.attempt.elapsed()
                > Duration::from_secs(self.s.ssh.connect_timeout_secs.max(3) * 2 + 45)
        {
            self.close(
                "SSH 登录等待超时：服务器未完成认证或 shell 未响应，请查看设备 sshd 状态",
                true,
            );
        }
    }

    fn reset_ssh_decoder(&mut self) {
        self.terminal_decoder = match self.s.receive_encoding {
            TextEncoding::Utf8 => encoding_rs::UTF_8.new_decoder(),
            TextEncoding::Gbk => encoding_rs::GBK.new_decoder(),
        };
    }

    fn append_ssh_output(&mut self, bytes: &[u8]) {
        let filtered = self.terminal_filter.feed(bytes);
        if filtered.is_empty() {
            return;
        }
        let mut text = String::with_capacity(filtered.len() * 3 + 16);
        let (result, _, _) = self
            .terminal_decoder
            .decode_to_string(&filtered, &mut text, false);
        debug_assert_ne!(result, encoding_rs::CoderResult::OutputFull);
        self.terminal_output.push_str(&text);
        if self.terminal_output.len() > MAX_LOG {
            let excess = self.terminal_output.len() - MAX_LOG;
            let mut start = excess;
            while start < self.terminal_output.len()
                && !self.terminal_output.is_char_boundary(start)
            {
                start += 1;
            }
            self.terminal_output.drain(..start);
        }
        self.terminal_dirty = true;
    }

    fn handle_sftp_event(&mut self, event: SftpEvent) {
        match event {
            SftpEvent::Listed { id, path, entries } => {
                self.sftp_ops.remove(&id);
                self.sftp_busy = self.sftp_ops.values().any(|op| matches!(op, SftpOp::List));
                self.sftp_path = path;
                self.sftp_entries = entries;
                self.sftp_selected = None;
                self.sftp_message = format!(
                    "目录已刷新：{}（{} 项）",
                    self.sftp_path,
                    self.sftp_entries.len()
                );
                self.sftp_error = false;
            }
            SftpEvent::Progress {
                id,
                transferred,
                total,
            } => {
                let name = self
                    .sftp_transfer
                    .as_ref()
                    .map(|(name, _, _)| name.clone())
                    .unwrap_or_else(|| format!("传输 #{id}"));
                self.sftp_transfer = Some((name, transferred, total));
            }
            SftpEvent::Finished {
                id,
                message,
                uploaded,
            } => {
                self.sftp_ops.remove(&id);
                self.sftp_busy = false;
                self.sftp_transfer = None;
                self.sftp_message = message;
                self.sftp_error = false;
                self.status(
                    if uploaded {
                        "文件上传完成"
                    } else {
                        "文件下载完成"
                    },
                    false,
                );
                if uploaded && self.tab == MainTab::Files {
                    self.request_sftp_list();
                }
            }
            SftpEvent::Failed { id, message } => {
                self.sftp_ops.remove(&id);
                self.sftp_busy = false;
                self.sftp_transfer = None;
                self.sftp_message = message;
                self.sftp_error = true;
            }
        }
    }

    fn request_sftp_list(&mut self) {
        if self.ssh.is_none() || self.connecting {
            return;
        }
        let id = self.next_sftp_id();
        self.sftp_ops.insert(id, SftpOp::List);
        self.sftp_busy = true;
        self.sftp_message = "正在读取远程目录…".into();
        self.sftp_error = false;
        if let Some(c) = self.ssh.as_ref()
            && let Err(e) = c.sftp(SftpRequest::List {
                id,
                path: self.sftp_path.clone(),
            })
        {
            self.sftp_ops.remove(&id);
            self.sftp_busy = false;
            self.sftp_error = true;
            self.sftp_message = e.to_string();
        }
    }

    fn next_sftp_id(&mut self) -> u64 {
        let id = self.sftp_next_id;
        self.sftp_next_id = self.sftp_next_id.wrapping_add(1);
        id
    }

    fn log(&mut self, dir: Dir, bytes: Vec<u8>, ssh: bool) {
        if bytes.is_empty() {
            return;
        }
        self.log_bytes += bytes.len();
        self.entries.push(Entry {
            time: Local::now(),
            dir,
            bytes,
            ssh,
        });
        while self.log_bytes > MAX_LOG && self.entries.len() > 1 {
            let e = self.entries.remove(0);
            self.log_bytes = self.log_bytes.saturating_sub(e.bytes.len());
        }
        self.dirty = true;
    }

    fn rebuild(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let enc = match self.s.receive_encoding {
            TextEncoding::Utf8 => encoding_rs::UTF_8,
            TextEncoding::Gbk => encoding_rs::GBK,
        };
        let mut rx_dec = enc.new_decoder();
        let mut tx_dec = enc.new_decoder();
        let mut filter = AnsiFilter::default();
        let mut out = String::new();
        let mut prefix = true;
        let mut prev = None;

        for e in &self.entries {
            if e.dir == Dir::Tx && !self.s.show_sent {
                continue;
            }
            if prev.is_some_and(|d| d != e.dir) && !prefix {
                out.push('\n');
                prefix = true;
            }
            if prefix {
                if self.s.receive_timestamp {
                    let t = e.time.format("%H:%M:%S%.3f");
                    match e.dir {
                        Dir::Rx => out.push_str(&format!("[{t}] RX  ")),
                        Dir::Tx => out.push_str(&format!("[{t}] TX  ")),
                    }
                } else if e.dir == Dir::Tx {
                    out.push_str("TX  ");
                }
                prefix = false;
            }
            if self.s.receive_hex {
                out.push_str(&protocol::format_hex(&e.bytes));
                out.push('\n');
                prefix = true;
            } else {
                let dec = match e.dir {
                    Dir::Rx => &mut rx_dec,
                    Dir::Tx => &mut tx_dec,
                };
                let filtered;
                let src = if e.ssh {
                    filtered = filter.feed(&e.bytes);
                    &filtered
                } else {
                    &e.bytes
                };
                let mut text = String::new();
                text.reserve(src.len() * 3 + 16);
                let (r, _, _) = dec.decode_to_string(src, &mut text, false);
                debug_assert_ne!(r, encoding_rs::CoderResult::OutputFull);
                out.push_str(&text);
                if text.ends_with('\n') {
                    prefix = true;
                }
            }
            prev = Some(e.dir);
        }
        self.display = out;
    }

    fn payload(
        text: &str,
        hex: bool,
        enc: TextEncoding,
        end: LineEnding,
    ) -> Result<Vec<u8>, String> {
        if hex {
            protocol::parse_hex(text)
        } else {
            let mut b = protocol::encode_text(text, enc);
            b.extend_from_slice(end.bytes());
            Ok(b)
        }
    }
    fn send_input(&mut self) -> bool {
        match Self::payload(
            &self.input,
            self.s.send_hex,
            self.s.send_encoding,
            self.s.send_line_ending,
        ) {
            Ok(b) => self.send_bytes(b),
            Err(e) => {
                self.status(e, true);
                false
            }
        }
    }
    fn send_quick(&mut self, q: &QuickCommand) {
        let end = if q.append_line_ending {
            self.s.send_line_ending
        } else {
            LineEnding::None
        };
        match Self::payload(&q.payload, q.hex, self.s.send_encoding, end) {
            Ok(b) => {
                self.send_bytes(b);
            }
            Err(e) => self.status(format!("快捷指令“{}”：{e}", q.name), true),
        }
    }
    fn send_bytes(&mut self, bytes: Vec<u8>) -> bool {
        if bytes.is_empty() {
            self.status("发送内容为空", true);
            return false;
        }
        let result = if let Some(c) = self.serial.as_ref() {
            c.send(bytes.clone())
        } else if let Some(c) = self.ssh.as_ref() {
            if self.connecting {
                self.status("SSH 正在登录，请稍候", true);
                return false;
            }
            c.send(bytes.clone())
        } else {
            self.status(
                if self.is_ssh() {
                    "请先连接 SSH"
                } else {
                    "请先打开串口"
                },
                true,
            );
            self.timed = false;
            return false;
        };
        match result {
            Ok(()) => {
                self.pending.push_back(bytes);
                self.status("数据已写入发送队列", false);
                true
            }
            Err(e) => {
                self.status(format!("发送失败：{e}"), true);
                false
            }
        }
    }

    fn tick(&mut self, ctx: &Context) {
        if !self.timed {
            return;
        }
        if !self.connected() {
            self.timed = false;
            return;
        }
        let now = Instant::now();
        if now >= self.next_tick {
            if !self.send_input() {
                self.timed = false;
                return;
            }
            self.next_tick = now + Duration::from_millis(self.s.timed_interval_ms.max(10));
        }
        ctx.request_repaint_after(Duration::from_millis(20));
    }

    fn save_log(&mut self) {
        self.rebuild();
        if self.display.is_empty() {
            self.status("没有可保存的日志", true);
            return;
        }
        let name = format!("sscom-{}.txt", Local::now().format("%Y%m%d-%H%M%S"));
        let Some(path) = rfd::FileDialog::new()
            .set_title("保存日志")
            .set_file_name(name)
            .add_filter("文本文件", &["txt", "log"])
            .save_file()
        else {
            return;
        };
        match fs::write(&path, &self.display) {
            Ok(()) => self.status(format!("日志已保存：{}", path.display()), false),
            Err(e) => self.status(format!("保存失败：{e}"), true),
        }
    }
    fn clear(&mut self) {
        self.entries.clear();
        self.log_bytes = 0;
        self.display.clear();
        self.dirty = false;
        self.status("显示区已清空（计数保留）", false);
    }
    fn save_cfg(&mut self, show: bool) {
        match config::save_settings(&self.s) {
            Ok(()) => {
                self.saved_json = serde_json::to_string(&self.s).unwrap_or_default();
                self.last_save = Instant::now();
                if show {
                    self.status("配置已保存", false);
                }
            }
            Err(e) => self.status(format!("配置保存失败：{e:#}"), true),
        }
    }
    fn autosave(&mut self) {
        if self.last_save.elapsed() < Duration::from_secs(2) {
            return;
        }
        let now = serde_json::to_string(&self.s).unwrap_or_default();
        if now != self.saved_json {
            self.save_cfg(false);
        }
    }

    fn top(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (MainTab::Serial, "串口助手"),
                (MainTab::Terminal, "SSH 终端"),
                (MainTab::Files, "SSH 文件"),
            ] {
                let selected = self.tab == tab;
                let enabled = !(self.connecting
                    || self.serial.is_some() && tab != MainTab::Serial
                    || self.ssh.is_some() && tab == MainTab::Serial);
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::selectable(
                            selected,
                            RichText::new(label).strong().size(15.0),
                        ),
                    )
                    .clicked()
                {
                    self.select_tab(tab);
                }
            }
            ui.separator();
            if self.is_ssh() {
                self.ssh_panel(ui);
                self.connect_btn(ui);
            } else {
                self.serial_panel(ui);
            }
        });
        if self.is_ssh() {
            return;
        }
        self.console_panel(ui);
        if self.ports.is_empty() {
            ui.label(
                RichText::new("提示：可在端口下拉框顶部手动输入 COM3 或 /dev/ttyUSB0。")
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
        }
    }

    fn connect_btn(&mut self, ui: &mut Ui) {
        let (text, color) = if self.connected() || self.connecting {
            (
                if self.is_ssh() {
                    "断开 SSH"
                } else {
                    "关闭串口"
                },
                Color32::from_rgb(178, 74, 74),
            )
        } else if self.is_ssh() {
            ("连接并登录", Color32::from_rgb(35, 132, 91))
        } else {
            ("打开串口", Color32::from_rgb(35, 132, 91))
        };
        let r = ui.add(
            egui::Button::new(RichText::new(text).color(Color32::WHITE).strong())
                .fill(color)
                .min_size(Vec2::new(104.0, 28.0)),
        );
        if r.clicked() {
            self.toggle();
        }
    }

    fn ssh_panel(&mut self, ui: &mut Ui) {
        let enabled = !self.connected() && !self.connecting;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.label("主机");
                ui.add(
                    egui::TextEdit::singleline(&mut self.s.ssh.host)
                        .desired_width(140.0)
                        .hint_text("192.168.0.100"),
                );
                ui.label("端口");
                ui.add(
                    egui::DragValue::new(&mut self.s.ssh.port)
                        .range(1..=65535)
                        .speed(0.0),
                );
                ui.label("用户名");
                ui.add(egui::TextEdit::singleline(&mut self.s.ssh.username).desired_width(80.0));
            });
            ui.label("密码");
            ui.add(
                egui::TextEdit::singleline(&mut self.ssh_password)
                    .password(true)
                    .desired_width(110.0)
                    .hint_text("root"),
            );
            if ui
                .small_button("填入 192.168.0.100")
                .on_hover_text("填入目标设备地址、端口和用户名")
                .clicked()
            {
                self.s.ssh.host = "192.168.0.100".into();
                self.s.ssh.port = 22;
                self.s.ssh.username = "root".into();
            }
            ui.checkbox(&mut self.trust, "信任新主机")
                .on_hover_text("首次连接未知主机时记录公钥；密钥变更始终拒绝");
            ui.add_enabled_ui(enabled, |ui| {
                ui.checkbox(&mut self.s.ssh.legacy_algorithms, "旧设备兼容算法")
                    .on_hover_text(
                        "保留现代算法优先，并补充 SHA1 KEX/MAC、AES-CBC、3DES、ECDH 和 DSA 主机密钥",
                    );
            });
        });
    }

    fn serial_panel(&mut self, ui: &mut Ui) {
        let en = !self.connected();
        ui.label("端口");
        ui.add_enabled_ui(en, |ui| {
            let text = if self.s.serial.port.is_empty() {
                "选择端口".to_string()
            } else {
                self.s.serial.port.clone()
            };
            ComboBox::from_id_salt("port")
                .selected_text(text)
                .width(142.0)
                .show_ui(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.s.serial.port)
                            .desired_width(170.0)
                            .hint_text("手动输入端口"),
                    );
                    ui.separator();
                    if self.ports.is_empty() {
                        ui.label("未发现串口设备");
                    }
                    for p in &self.ports {
                        if ui
                            .selectable_label(self.s.serial.port == p.name, p.label())
                            .clicked()
                        {
                            self.s.serial.port = p.name.clone();
                        }
                    }
                });
        });
        if ui.small_button("刷新").clicked() {
            self.refresh_ports();
        }
        ui.label("波特率");
        ui.add_enabled_ui(en, |ui| {
            ComboBox::from_id_salt("baud")
                .selected_text(format!("{} bps", self.s.serial.baud_rate))
                .width(110.0)
                .show_ui(ui, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.s.serial.baud_rate)
                            .range(300..=3_000_000)
                            .speed(0.0)
                            .suffix(" bps"),
                    );
                    ui.separator();
                    for r in [
                        1200u32, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800,
                        921600,
                    ] {
                        ui.selectable_value(&mut self.s.serial.baud_rate, r, r.to_string());
                    }
                });
        });
        ui.label("数据位");
        ui.add_enabled_ui(en, |ui| {
            ComboBox::from_id_salt("bits")
                .selected_text(self.s.serial.data_bits.to_string())
                .width(56.0)
                .show_ui(ui, |ui| {
                    for b in [5u8, 6, 7, 8] {
                        ui.selectable_value(&mut self.s.serial.data_bits, b, b.to_string());
                    }
                });
        });
        ui.label("停止位");
        ui.add_enabled_ui(en, |ui| {
            ComboBox::from_id_salt("stop")
                .selected_text(self.s.serial.stop_bits.to_string())
                .width(50.0)
                .show_ui(ui, |ui| {
                    for b in [1u8, 2] {
                        ui.selectable_value(&mut self.s.serial.stop_bits, b, b.to_string());
                    }
                });
        });
        ui.label("校验");
        ui.add_enabled_ui(en, |ui| {
            ComboBox::from_id_salt("parity")
                .selected_text(self.s.serial.parity.label())
                .width(86.0)
                .show_ui(ui, |ui| {
                    for p in ParitySetting::ALL {
                        ui.selectable_value(&mut self.s.serial.parity, p, p.label());
                    }
                });
        });
        ui.label("流控");
        ui.add_enabled_ui(en, |ui| {
            ComboBox::from_id_salt("flow")
                .selected_text(self.s.serial.flow_control.label())
                .width(96.0)
                .show_ui(ui, |ui| {
                    for f in FlowControlSetting::ALL {
                        ui.selectable_value(&mut self.s.serial.flow_control, f, f.label());
                    }
                });
        });
    }

    fn console_panel(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let d = ui.checkbox(&mut self.s.dtr, "DTR").changed();
            let r = ui.checkbox(&mut self.s.rts, "RTS").changed();
            if d && let Some(c) = &self.serial {
                c.set_dtr(self.s.dtr);
            }
            if r && let Some(c) = &self.serial {
                c.set_rts(self.s.rts);
            }
            ui.separator();
            ui.checkbox(
                &mut self.s.console_login.enabled,
                "串口控制台自动登录 Linux",
            );
            ui.add_enabled_ui(self.s.console_login.enabled, |ui| {
                ui.label("账号");
                ui.add(
                    egui::TextEdit::singleline(&mut self.s.console_login.username)
                        .desired_width(80.0),
                );
                ui.label("密码");
                ui.add(
                    egui::TextEdit::singleline(&mut self.console_password)
                        .password(true)
                        .desired_width(110.0)
                        .hint_text("仅本次运行有效"),
                );
                ui.label("超时");
                ui.add(
                    egui::DragValue::new(&mut self.s.console_login.prompt_timeout_secs)
                        .range(3..=300)
                        .suffix(" 秒"),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.connect_btn(ui)
            });
        });
    }

    fn receive(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("数据接收");
            ui.separator();
            if ui.checkbox(&mut self.s.receive_hex, "HEX 显示").changed() {
                self.dirty = true;
            }
            if ui
                .checkbox(&mut self.s.receive_timestamp, "时间戳")
                .changed()
            {
                self.dirty = true;
            }
            if ui.checkbox(&mut self.s.show_sent, "显示已发送").changed() {
                self.dirty = true;
            }
            ui.checkbox(&mut self.s.auto_scroll, "自动滚动");
            ui.label("解码");
            let prev = self.s.receive_encoding;
            ComboBox::from_id_salt("rxenc")
                .selected_text(self.s.receive_encoding.label())
                .width(80.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.s.receive_encoding, TextEncoding::Utf8, "UTF-8");
                    ui.selectable_value(&mut self.s.receive_encoding, TextEncoding::Gbk, "GBK");
                });
            if prev != self.s.receive_encoding {
                self.dirty = true;
                self.reset_ssh_decoder();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("保存日志").clicked() {
                    self.save_log();
                }
                if ui.button("清空显示").clicked() {
                    self.clear();
                }
            });
        });
        egui::Frame::group(ui.style())
            .fill(Color32::from_rgb(16, 20, 24))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                let h = ui.available_size().y;
                ScrollArea::vertical()
                    .id_salt("rxscroll")
                    .stick_to_bottom(self.s.auto_scroll)
                    .auto_shrink([false, false])
                    .max_height(h)
                    .show(ui, |ui| {
                        if self.display.is_empty() {
                            ui.label(
                                RichText::new("等待接收数据…")
                                    .color(Color32::from_rgb(104, 116, 126))
                                    .size(14.0),
                            );
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.display)
                                        .font(FontId::new(14.0, egui::FontFamily::Monospace))
                                        .color(Color32::from_rgb(166, 231, 190)),
                                )
                                .selectable(true)
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                        ui.set_width(ui.available_width());
                    });
            });
    }

    fn send(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("数据发送");
            ui.separator();
            ui.checkbox(&mut self.s.send_hex, "HEX 发送");
            ui.label("编码");
            ComboBox::from_id_salt("txenc")
                .selected_text(self.s.send_encoding.label())
                .width(80.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.s.send_encoding, TextEncoding::Utf8, "UTF-8");
                    ui.selectable_value(&mut self.s.send_encoding, TextEncoding::Gbk, "GBK");
                });
            ui.label("结尾");
            ComboBox::from_id_salt("ending")
                .selected_text(self.s.send_line_ending.label())
                .width(110.0)
                .show_ui(ui, |ui| {
                    for e in [
                        LineEnding::None,
                        LineEnding::Lf,
                        LineEnding::Cr,
                        LineEnding::CrLf,
                    ] {
                        ui.selectable_value(&mut self.s.send_line_ending, e, e.label());
                    }
                });
            if self.s.send_hex {
                ui.label(RichText::new("HEX 忽略结尾，例 AA 55 01").small());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if self.timed {
                    "停止定时"
                } else {
                    "定时发送"
                };
                if ui
                    .add_enabled(
                        self.connected(),
                        egui::Button::new(label).min_size(Vec2::new(74.0, 26.0)),
                    )
                    .clicked()
                {
                    if self.timed {
                        self.timed = false;
                    } else {
                        self.timed = true;
                        self.next_tick = Instant::now()
                            + Duration::from_millis(self.s.timed_interval_ms.max(10));
                    }
                }
                ui.label("周期");
                ui.add(
                    egui::DragValue::new(&mut self.s.timed_interval_ms)
                        .range(10..=3_600_000)
                        .speed(10.0)
                        .suffix(" ms"),
                );
                if ui
                    .add_enabled(
                        self.connected(),
                        egui::Button::new(RichText::new("发送 ▶").color(Color32::WHITE).strong())
                            .fill(Color32::from_rgb(35, 112, 160))
                            .min_size(Vec2::new(86.0, 28.0)),
                    )
                    .clicked()
                {
                    self.send_input();
                }
            });
        });
        let r = ui.add(
            egui::TextEdit::multiline(&mut self.input)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .font(FontId::new(14.0, egui::FontFamily::Monospace))
                .hint_text(if self.s.send_hex {
                    "例如 AA 55 01 FF"
                } else {
                    "输入命令或文本；Ctrl+Enter 发送"
                }),
        );
        if r.has_focus() && ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Enter)) {
            self.send_input();
        }
    }

    fn send_ssh_line(&mut self) {
        if self.connecting || self.ssh.is_none() {
            self.status("请先连接并登录 SSH", true);
            return;
        }
        let line = std::mem::take(&mut self.ssh_command);
        if !line.is_empty() && self.ssh_history.last().map(String::as_str) != Some(line.as_str()) {
            self.ssh_history.push(line.clone());
            if self.ssh_history.len() > 200 {
                self.ssh_history.remove(0);
            }
        }
        self.history_index = None;
        self.history_draft.clear();
        let mut data = line.clone().into_bytes();
        data.push(b'\r');
        if self.send_bytes(data) {
            self.status("命令已发送", false);
        } else {
            self.ssh_command = line;
        }
    }

    fn ssh_control_byte(&mut self, byte: u8, name: &str) {
        if self.ssh.is_some() && !self.connecting && self.send_bytes(vec![byte]) {
            self.status(format!("已发送 {name}"), false);
        }
    }

    fn ssh_terminal(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("SSH 终端");
            ui.separator();
            ui.label(
                RichText::new("回车执行 · ↑/↓ 历史 · Tab 补全 · Ctrl+C 中断 · Ctrl+D EOF")
                    .small()
                    .color(ui.visuals().weak_text_color()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("清屏").clicked() {
                    self.terminal_output.clear();
                    self.terminal_dirty = true;
                }
                if ui.button("保存输出").clicked() {
                    self.save_terminal_log();
                }
            });
        });
        let output_height = ui.available_height() - 66.0;
        egui::Frame::group(ui.style())
            .fill(Color32::from_rgb(12, 15, 18))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("ssh_terminal_scroll")
                    .stick_to_bottom(self.s.auto_scroll)
                    .auto_shrink([false, false])
                    .max_height(output_height.max(100.0))
                    .show(ui, |ui| {
                        if self.terminal_output.is_empty() {
                            ui.label(
                                RichText::new(if self.ssh.is_some() {
                                    "等待远程 shell 输出…"
                                } else {
                                    "连接后在这里直接输入 Linux 命令"
                                })
                                .color(Color32::from_rgb(104, 116, 126))
                                .size(14.0),
                            );
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.terminal_output)
                                        .font(FontId::new(14.0, egui::FontFamily::Monospace))
                                        .color(Color32::from_rgb(190, 235, 205)),
                                )
                                .selectable(true)
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                        ui.set_width(ui.available_width());
                    });
            });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("$").monospace().strong());
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.ssh_command)
                    .desired_width(ui.available_width() - 96.0)
                    .font(FontId::new(15.0, egui::FontFamily::Monospace))
                    .hint_text("输入命令，回车执行；方向键调出历史"),
            );
            if response.clicked() {
                response.request_focus();
            }
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter {
                self.send_ssh_line();
                response.request_focus();
            } else if response.has_focus() {
                let up = ui.input(|i| i.key_pressed(egui::Key::ArrowUp));
                let down = ui.input(|i| i.key_pressed(egui::Key::ArrowDown));
                let tab = ui.input(|i| i.key_pressed(egui::Key::Tab));
                let ctrl = ui.input(|i| i.modifiers.ctrl);
                if up && !self.ssh_history.is_empty() {
                    let next = match self.history_index {
                        None => {
                            self.history_draft = self.ssh_command.clone();
                            self.ssh_history.len() - 1
                        }
                        Some(i) => i.saturating_sub(1),
                    };
                    self.history_index = Some(next);
                    self.ssh_command = self.ssh_history[next].clone();
                } else if down {
                    if let Some(i) = self.history_index {
                        if i + 1 < self.ssh_history.len() {
                            let next = i + 1;
                            self.history_index = Some(next);
                            self.ssh_command = self.ssh_history[next].clone();
                        } else {
                            self.history_index = None;
                            self.ssh_command = std::mem::take(&mut self.history_draft);
                        }
                    }
                } else if tab {
                    self.ssh_control_byte(9, "Tab");
                    response.request_focus();
                } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::C)) {
                    self.ssh_control_byte(3, "Ctrl+C");
                } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::D)) {
                    self.ssh_control_byte(4, "Ctrl+D");
                } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::L)) {
                    self.terminal_output.clear();
                }
            }
            if ui
                .add_enabled(
                    self.ssh.is_some() && !self.connecting,
                    egui::Button::new("发送 ⏎").min_size(Vec2::new(76.0, 26.0)),
                )
                .clicked()
            {
                self.send_ssh_line();
            }
        });
    }

    fn request_sftp_upload(&mut self) {
        if self.ssh.is_none() {
            self.sftp_message = "请先连接 SSH".into();
            self.sftp_error = true;
            return;
        }
        if self.sftp_transfer.is_some() {
            self.sftp_message = "已有文件传输正在进行，请等待完成".into();
            self.sftp_error = true;
            return;
        }
        let Some(local) = rfd::FileDialog::new()
            .set_title("选择要上传的本地文件")
            .pick_file()
        else {
            return;
        };
        let id = self.next_sftp_id();
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| local.display().to_string());
        let request = SftpRequest::Upload {
            id,
            local,
            remote_dir: self.sftp_path.clone(),
            overwrite: self.sftp_overwrite,
        };
        self.sftp_ops.insert(id, SftpOp::Upload);
        self.sftp_transfer = Some((name, 0, 0));
        self.sftp_message = "开始上传…".into();
        self.sftp_error = false;
        if let Err(e) = self.ssh.as_ref().expect("SSH checked").sftp(request) {
            self.sftp_ops.remove(&id);
            self.sftp_transfer = None;
            self.sftp_error = true;
            self.sftp_message = e.to_string();
        }
    }

    fn request_sftp_download(&mut self) {
        if self.sftp_transfer.is_some() {
            self.sftp_message = "已有文件传输正在进行，请等待完成".into();
            self.sftp_error = true;
            return;
        }
        let Some(index) = self.sftp_selected else {
            self.sftp_message = "请先在列表中选择一个文件".into();
            self.sftp_error = true;
            return;
        };
        let Some(entry) = self.sftp_entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.sftp_message = "目录暂不支持整目录下载，请选择文件".into();
            self.sftp_error = true;
            return;
        }
        let Some(local) = rfd::FileDialog::new()
            .set_title("选择下载文件的保存位置")
            .set_file_name(&entry.name)
            .save_file()
        else {
            return;
        };
        if !self.sftp_overwrite && local.exists() {
            self.sftp_message = format!(
                "本地文件已存在：{}；如确认覆盖，请勾选“覆盖已有文件”",
                local.display()
            );
            self.sftp_error = true;
            return;
        }
        let id = self.next_sftp_id();
        let request = SftpRequest::Download {
            id,
            remote: entry.path,
            local,
            overwrite: self.sftp_overwrite,
        };
        self.sftp_ops.insert(id, SftpOp::Download);
        self.sftp_transfer = Some((entry.name, 0, entry.size));
        self.sftp_message = "开始下载…".into();
        self.sftp_error = false;
        if let Err(e) = self.ssh.as_ref().expect("SSH checked").sftp(request) {
            self.sftp_ops.remove(&id);
            self.sftp_transfer = None;
            self.sftp_error = true;
            self.sftp_message = e.to_string();
        }
    }

    fn open_remote_dir(&mut self, path: String) {
        self.sftp_path = path;
        self.request_sftp_list();
    }

    fn remote_parent(path: &str) -> String {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return if path.starts_with('/') {
                "/".into()
            } else {
                ".".into()
            };
        }
        if trimmed == "." {
            return ".".into();
        }
        match trimmed.rfind('/') {
            Some(0) => "/".into(),
            Some(index) => trimmed[..index].to_string(),
            None => ".".into(),
        }
    }

    fn format_file_size(size: u64) -> String {
        const KIB: f64 = 1024.0;
        let size_f = size as f64;
        if size >= 1024 * 1024 * 1024 {
            format!("{:.2} GiB", size_f / (KIB * KIB * KIB))
        } else if size >= 1024 * 1024 {
            format!("{:.2} MiB", size_f / (KIB * KIB))
        } else if size >= 1024 {
            format!("{:.1} KiB", size_f / KIB)
        } else {
            format!("{size} B")
        }
    }

    fn ssh_files(&mut self, ui: &mut Ui) {
        let connected = self.ssh.is_some() && !self.connecting;
        ui.horizontal_wrapped(|ui| {
            ui.heading("SSH 文件");
            ui.separator();
            ui.add_enabled_ui(connected, |ui| {
                if ui.button("上级目录").clicked() {
                    let parent = Self::remote_parent(&self.sftp_path);
                    self.open_remote_dir(parent);
                }
                if ui.button("刷新").clicked() {
                    self.request_sftp_list();
                }
                ui.label("远程目录");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.sftp_path)
                        .desired_width(ui.available_width().max(220.0))
                        .hint_text("/root、/tmp 或 ."),
                );
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let path = self.sftp_path.trim().to_string();
                    self.open_remote_dir(path);
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled(
                connected,
                egui::Button::new("上传本地文件到当前目录")
                    .fill(Color32::from_rgb(35, 112, 160))
                    .min_size(Vec2::new(190.0, 28.0)),
            )
            .clicked()
            .then(|| self.request_sftp_upload());
            if ui
                .add_enabled(
                    connected && self.sftp_selected.is_some(),
                    egui::Button::new("下载选中文件").min_size(Vec2::new(120.0, 28.0)),
                )
                .clicked()
            {
                self.request_sftp_download();
            }
            ui.checkbox(&mut self.sftp_overwrite, "覆盖已有文件（谨慎）");
            if self.sftp_busy {
                ui.spinner();
                ui.label("正在读取目录…");
            }
        });
        if let Some((name, transferred, total)) = &self.sftp_transfer {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{name}：{} / {}",
                    Self::format_file_size(*transferred),
                    Self::format_file_size(*total)
                ));
                let fraction = if *total > 0 {
                    (*transferred as f32 / *total as f32).clamp(0.0, 1.0)
                } else if *transferred > 0 {
                    0.5
                } else {
                    0.0
                };
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(260.0)
                        .show_percentage(),
                );
            });
        }
        let message_color = if self.sftp_error {
            Color32::from_rgb(235, 135, 135)
        } else {
            ui.visuals().weak_text_color()
        };
        ui.label(RichText::new(&self.sftp_message).color(message_color));
        ui.separator();

        if !connected {
            ui.label("请先在“SSH 终端”页连接并登录，再进行文件上传/下载。");
            return;
        }
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("sftp_file_scroll")
                .auto_shrink([false, false])
                .max_height(ui.available_height())
                .show(ui, |ui| {
                    egui::Grid::new("sftp_file_grid")
                        .num_columns(3)
                        .striped(true)
                        .min_col_width(80.0)
                        .show(ui, |ui| {
                            ui.label(RichText::new("名称").strong());
                            ui.label(RichText::new("类型").strong());
                            ui.label(RichText::new("大小").strong());
                            ui.end_row();
                            let mut open_dir = None;
                            for (index, entry) in self.sftp_entries.iter().enumerate() {
                                let selected = self.sftp_selected == Some(index);
                                let label = if entry.is_dir {
                                    format!("[目录] {}/", entry.name)
                                } else {
                                    format!("[文件] {}", entry.name)
                                };
                                let response = ui.selectable_label(selected, label);
                                if response.clicked() {
                                    self.sftp_selected = Some(index);
                                }
                                if response.double_clicked() && entry.is_dir {
                                    open_dir = Some(entry.path.clone());
                                }
                                ui.label(if entry.is_dir { "目录" } else { "文件" });
                                ui.label(if entry.is_dir {
                                    "-".to_string()
                                } else {
                                    Self::format_file_size(entry.size)
                                });
                                ui.end_row();
                            }
                            if self.sftp_entries.is_empty() {
                                ui.label("（空目录）");
                                ui.end_row();
                            }
                            if let Some(path) = open_dir {
                                self.open_remote_dir(path);
                            }
                        });
                });
        });
    }

    fn save_terminal_log(&mut self) {
        if self.terminal_output.is_empty() {
            self.status("终端还没有可保存的输出", true);
            return;
        }
        let name = format!("ssh-terminal-{}.txt", Local::now().format("%Y%m%d-%H%M%S"));
        let Some(path) = rfd::FileDialog::new()
            .set_title("保存 SSH 终端输出")
            .set_file_name(name)
            .save_file()
        else {
            return;
        };
        match fs::write(&path, &self.terminal_output) {
            Ok(()) => self.status(format!("终端输出已保存：{}", path.display()), false),
            Err(e) => self.status(format!("保存失败：{e}"), true),
        }
    }

    fn quick(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("快捷指令");
            if ui.small_button("＋").clicked() {
                self.s.quick_commands.push(QuickCommand::default());
            }
        });
        ui.label(
            RichText::new("可直接编辑，自动保存")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
        ui.separator();
        let connected = self.connected();
        let mut remove = None;
        ScrollArea::vertical()
            .id_salt("quickscroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, q) in self.s.quick_commands.iter_mut().enumerate() {
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::same(7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut q.name)
                                        .desired_width(100.0)
                                        .hint_text("名称"),
                                );
                                if ui
                                    .add_enabled(
                                        connected,
                                        egui::Button::new("发送").min_size(Vec2::new(46.0, 22.0)),
                                    )
                                    .clicked()
                                {
                                    self.quick_send = Some(q.clone());
                                }
                                if ui.small_button("×").clicked() {
                                    remove = Some(i);
                                }
                            });
                            ui.add(
                                egui::TextEdit::singleline(&mut q.payload)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("内容"),
                            );
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut q.hex, "HEX");
                                ui.checkbox(&mut q.append_line_ending, "追加结尾");
                            });
                        });
                    ui.add_space(5.0);
                }
            });
        if let Some(q) = self.quick_send.take() {
            self.send_quick(&q);
        }
        if let Some(i) = remove
            && i < self.s.quick_commands.len()
        {
            self.s.quick_commands.remove(i);
        }
    }

    fn statusbar(&mut self, ui: &mut Ui) {
        let (c, mark) = if self.connected() {
            (Color32::from_rgb(73, 190, 126), "●")
        } else if self.error {
            (Color32::from_rgb(224, 105, 105), "▲")
        } else {
            (Color32::from_rgb(135, 145, 155), "○")
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(mark).color(c));
            ui.add(
                egui::Label::new(RichText::new(&self.status).color(if self.error {
                    Color32::from_rgb(235, 135, 135)
                } else {
                    ui.visuals().text_color()
                }))
                .selectable(true)
                .wrap(),
            );
        });
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("复制状态").clicked() {
                    ui.ctx().copy_text(self.status.clone());
                }
                if ui.small_button("清零计数").clicked() {
                    self.rx = 0;
                    self.tx = 0;
                }
                ui.label(format!("TX: {} 字节", self.tx));
                ui.separator();
                ui.label(format!("RX: {} 字节", self.rx));
                ui.separator();
                if ui.small_button("保存配置").clicked() {
                    self.save_cfg(true);
                }
                if ui.small_button("帮助").clicked() {
                    self.help = true;
                }
            });
        });
    }

    fn help(&mut self, ctx: &Context) {
        let mut open = self.help;
        egui::Window::new("使用帮助")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label("SSH：192.168.0.100:22，用户 root，初始密码 root（仅内存，不保存）。");
                ui.label("首次连接请勾选“信任新主机”；旧设备协商失败时勾选“旧设备兼容算法”。");
                ui.label("TCP 超时是网络/服务问题；密码被拒或仅允许 publickey 属于认证问题。");
                ui.label("登录成功后，在下方输入 Linux 命令，Ctrl+Enter 或“发送”执行。");
                ui.label("串口自动登录：识别 login/Password 提示并输入账号密码。");
                ui.label("HEX 输入支持 AA 55 01、AA,55、0xAA 0x55。");
                ui.label("主机密钥保存于 ~/.ssh/known_hosts；本程序密码不写入配置。");
                if let Some(p) = config::config_path() {
                    ui.label(format!("配置文件：{}", p.display()));
                }
            });
        self.help = open;
    }
}

impl eframe::App for SerialApp {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll_serial();
        self.poll_ssh();
        self.tick(ctx);
        if self.last_ports.elapsed() > Duration::from_secs(5) && !self.connected() {
            self.refresh_ports();
        }
        self.rebuild();
        self.autosave();
        if ctx.input(|i| i.viewport().close_requested()) {
            let _ = config::save_settings(&self.s);
        }

        TopBottomPanel::top("top").resizable(false).show(ctx, |ui| {
            ui.add_space(3.0);
            self.top(ui);
            ui.add_space(2.0);
        });
        if self.tab == MainTab::Serial {
            TopBottomPanel::bottom("send")
                .resizable(true)
                .default_height(150.0)
                .min_height(120.0)
                .show(ctx, |ui| {
                    ui.add_space(3.0);
                    self.send(ui);
                    ui.add_space(3.0);
                });
        }
        if self.tab == MainTab::Serial {
            SidePanel::right("quick")
                .resizable(true)
                .default_width(272.0)
                .width_range(230.0..=420.0)
                .show(ctx, |ui| {
                    ui.add_space(5.0);
                    self.quick(ui);
                });
        }
        TopBottomPanel::bottom("status")
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(2.0);
                self.statusbar(ui);
                ui.add_space(2.0);
            });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            MainTab::Serial => self.receive(ui),
            MainTab::Terminal => self.ssh_terminal(ui),
            MainTab::Files => self.ssh_files(ui),
        });
        if self.help {
            self.help(ctx);
        }
        ctx.request_repaint_after(if self.connected() {
            Duration::from_millis(30)
        } else {
            Duration::from_millis(500)
        });
    }
}
impl Drop for SerialApp {
    fn drop(&mut self) {
        if let Some(mut c) = self.serial.take() {
            c.close();
        }
        if let Some(mut c) = self.ssh.take() {
            c.close();
        }
        let _ = config::save_settings(&self.s);
    }
}

fn validate_serial(s: &SerialSettings) -> Result<(), String> {
    if s.port.trim().is_empty() {
        return Err("请选择或输入串口设备名".into());
    }
    if !(300..=3_000_000).contains(&s.baud_rate) {
        return Err("波特率范围 300～3,000,000".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_parent_paths() {
        assert_eq!(SerialApp::remote_parent("/tmp/upload"), "/tmp");
        assert_eq!(SerialApp::remote_parent("/tmp/"), "/");
        assert_eq!(SerialApp::remote_parent("/"), "/");
        assert_eq!(SerialApp::remote_parent("."), ".");
        assert_eq!(SerialApp::remote_parent("relative"), ".");
    }
}
