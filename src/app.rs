use std::collections::VecDeque;
use std::fs;
use std::time::{Duration, Instant};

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
use sscom_rs::ssh::{SshConnection, SshEvent};
use sscom_rs::terminal::AnsiFilter;

const MAX_LOG_BYTES: usize = 2_000_000;
const REPAINT_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Rx,
    Tx,
}

struct LogEntry {
    time: DateTime<Local>,
    direction: Direction,
    bytes: Vec<u8>,
    ssh_terminal: bool,
}

pub struct SerialApp {
    settings: AppSettings,
    ports: Vec<PortInfo>,
    connection: Option<SerialConnection>,
    ssh_connection: Option<SshConnection>,
    ssh_password: String,
    console_password: String,
    trust_unknown_host: bool,
    connecting: bool,
    last_ssh_attempt: Instant,
    receive_input: String,
    log_entries: Vec<LogEntry>,
    log_bytes: usize,
    display_text: String,
    log_dirty: bool,
    rx_count: u64,
    tx_count: u64,
    pending_tx: VecDeque<Vec<u8>>,
    status: String,
    status_is_error: bool,
    timed_running: bool,
    next_tick: Instant,
    show_help: bool,
    pending_quick_send: Option<QuickCommand>,
    last_port_refresh: Instant,
    saved_config_json: String,
    last_autosave: Instant,
}

impl SerialApp {
    pub fn new(settings: AppSettings) -> Self {
        let saved_config_json = serde_json::to_string(&settings).unwrap_or_default();
        let initial_ssh_mode = settings.connection_mode == ConnectionMode::Ssh;
        let mut app = Self {
            settings,
            ports: Vec::new(),
            connection: None,
            ssh_connection: None,
            ssh_password: String::new(),
            console_password: String::new(),
            trust_unknown_host: false,
            connecting: false,
            last_ssh_attempt: Instant::now(),
            receive_input: String::new(),
            log_entries: Vec::new(),
            log_bytes: 0,
            display_text: String::new(),
            log_dirty: false,
            rx_count: 0,
            tx_count: 0,
            pending_tx: VecDeque::new(),
            status: if initial_ssh_mode {
                "就绪：填写 SSH 主机和密码后连接".to_owned()
            } else {
                "就绪：选择串口后打开".to_owned()
            },
            status_is_error: false,
            timed_running: false,
            next_tick: Instant::now(),
            show_help: false,
            pending_quick_send: None,
            last_port_refresh: Instant::now(),
            saved_config_json,
            last_autosave: Instant::now(),
        };
        app.refresh_ports();
        if app.settings.serial.port.is_empty()
            && let Some(first) = app.ports.first()
        {
            app.settings.serial.port = first.name.clone();
        }
        app.apply_style();
        app
    }

    fn apply_style(&self) {
        // Fonts are installed by main; spacing and text sizes keep dense controls readable.
    }

    fn connected(&self) -> bool {
        self.connection.is_some() || self.ssh_connection.is_some()
    }

    fn is_ssh(&self) -> bool {
        self.settings.connection_mode == ConnectionMode::Ssh
    }

    fn refresh_ports(&mut self) {
        self.ports = list_ports();
        self.last_port_refresh = Instant::now();
        if self.settings.serial.port.is_empty()
            && let Some(first) = self.ports.first()
        {
            self.settings.serial.port = first.name.clone();
        }
    }

    fn set_status(&mut self, message: impl Into<String>, is_error: bool) {
        self.status = message.into();
        self.status_is_error = is_error;
    }

    fn toggle_connection(&mut self) {
        if self.connected() || self.connecting {
            self.close_port("连接已关闭", false);
            return;
        }

        self.timed_running = false;
        self.pending_tx.clear();
        if self.is_ssh() {
            if self.ssh_password.is_empty() {
                self.set_status("请输入 SSH 密码", true);
                return;
            }
            match SshConnection::connect(
                &self.settings.ssh,
                self.ssh_password.clone(),
                self.trust_unknown_host,
            ) {
                Ok(connection) => {
                    self.ssh_connection = Some(connection);
                    self.connecting = true;
                    self.last_ssh_attempt = Instant::now();
                    self.set_status("正在连接 SSH 并验证账号密码…", false);
                }
                Err(error) => self.set_status(format!("{error:#}"), true),
            }
            return;
        }

        if let Err(error) = validate_serial(&self.settings.serial) {
            self.set_status(error, true);
            return;
        }
        let login = if self.settings.console_login.enabled {
            if self.console_password.is_empty() {
                self.set_status("已启用控制台自动登录，请输入登录密码", true);
                return;
            }
            Some(ConsoleLogin::with_timeout(
                self.settings.console_login.username.clone(),
                self.console_password.clone(),
                Duration::from_secs(self.settings.console_login.prompt_timeout_secs.max(3)),
            ))
        } else {
            None
        };

        match SerialConnection::open_with_login(
            &self.settings.serial,
            self.settings.dtr,
            self.settings.rts,
            login,
        ) {
            Ok(connection) => {
                self.connection = Some(connection);
                self.set_status(
                    format!(
                        "已打开 {} @ {} bps{}",
                        self.settings.serial.port,
                        self.settings.serial.baud_rate,
                        if self.settings.console_login.enabled {
                            "，等待登录提示…"
                        } else {
                            ""
                        }
                    ),
                    false,
                );
            }
            Err(error) => self.set_status(format!("{error:#}"), true),
        }
    }

    fn close_port(&mut self, message: &str, is_error: bool) {
        if let Some(mut connection) = self.connection.take() {
            connection.close();
        }
        if let Some(mut connection) = self.ssh_connection.take() {
            connection.close();
        }
        self.connecting = false;
        self.timed_running = false;
        self.pending_tx.clear();
        self.set_status(message, is_error);
    }

    fn poll_serial(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = None;

        if let Some(connection) = self.connection.as_ref() {
            for _ in 0..512 {
                match connection.try_recv() {
                    Ok(event) => events.push(event),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = Some(Some("串口工作线程意外退出".to_owned()));
                        break;
                    }
                }
            }
        }

        for event in events {
            match event {
                SerialEvent::Received(bytes) => {
                    self.rx_count = self.rx_count.saturating_add(bytes.len() as u64);
                    self.append_log(Direction::Rx, bytes, false);
                }
                SerialEvent::Sent(count) => {
                    self.tx_count = self.tx_count.saturating_add(count as u64);
                    let bytes = self.pending_tx.pop_front().unwrap_or_default();
                    if self.settings.show_sent && !bytes.is_empty() {
                        self.append_log(Direction::Tx, bytes, false);
                    }
                }
                SerialEvent::Closed(error) => {
                    disconnected = Some(error);
                    break;
                }
            }
        }

        if let Some(error) = disconnected {
            match error {
                Some(error) => self.close_port(&error, true),
                None => self.close_port("串口已断开", false),
            }
        }
    }

    fn poll_ssh(&mut self) {
        let mut events = Vec::new();
        if let Some(connection) = self.ssh_connection.as_mut() {
            for _ in 0..512 {
                match connection.try_recv() {
                    Some(event) => events.push(event),
                    None => break,
                }
            }
        }

        let mut closed = None;
        for event in events {
            match event {
                SshEvent::Connected => {
                    self.connecting = false;
                    self.set_status(
                        format!(
                            "SSH 已登录 {}@{}:{}",
                            self.settings.ssh.username,
                            self.settings.ssh.host,
                            self.settings.ssh.port
                        ),
                        false,
                    );
                }
                SshEvent::Received(bytes) => {
                    self.rx_count = self.rx_count.saturating_add(bytes.len() as u64);
                    self.append_log(Direction::Rx, bytes, true);
                }
                SshEvent::Sent(count) => {
                    self.tx_count = self.tx_count.saturating_add(count as u64);
                    let bytes = self.pending_tx.pop_front().unwrap_or_default();
                    if self.settings.show_sent && !bytes.is_empty() {
                        self.append_log(Direction::Tx, bytes, false);
                    }
                }
                SshEvent::Closed(error) => {
                    closed = Some(error);
                    break;
                }
            }
        }

        if let Some(error) = closed {
            match error {
                Some(error) => {
                    let message = if error.to_ascii_lowercase().contains("unknown server key")
                        || error.to_ascii_lowercase().contains("key changed")
                    {
                        format!(
                            "{error}。若是首次连接，请勾选“信任新主机”后重试；若主机密钥已变更，请先核对服务器。"
                        )
                    } else {
                        error
                    };
                    self.close_port(&message, true);
                }
                None => self.close_port("SSH 连接已断开", false),
            }
        } else if self.ssh_connection.is_some()
            && self.connecting
            && self.last_ssh_attempt.elapsed() > Duration::from_secs(45)
        {
            self.close_port("SSH 登录超时，请检查账号密码或服务器认证方式", true);
        }
    }

    fn append_log(&mut self, direction: Direction, bytes: Vec<u8>, ssh_terminal: bool) {
        if bytes.is_empty() {
            return;
        }
        self.log_bytes = self.log_bytes.saturating_add(bytes.len());
        self.log_entries.push(LogEntry {
            time: Local::now(),
            direction,
            bytes,
            ssh_terminal,
        });

        while self.log_bytes > MAX_LOG_BYTES && self.log_entries.len() > 1 {
            let removed = self.log_entries.remove(0);
            self.log_bytes = self.log_bytes.saturating_sub(removed.bytes.len());
        }
        self.log_dirty = true;
    }

    fn rebuild_display(&mut self) {
        if !self.log_dirty {
            return;
        }
        self.log_dirty = false;
        let mut output = String::new();
        let encoding = match self.settings.receive_encoding {
            TextEncoding::Utf8 => encoding_rs::UTF_8,
            TextEncoding::Gbk => encoding_rs::GBK,
        };
        let mut rx_decoder = encoding.new_decoder();
        let mut tx_decoder = encoding.new_decoder();
        let mut ssh_filter = AnsiFilter::default();
        let mut needs_prefix = true;
        let mut previous_direction = None;

        for entry in &self.log_entries {
            if entry.direction == Direction::Tx && !self.settings.show_sent {
                continue;
            }
            if previous_direction.is_some_and(|direction| direction != entry.direction)
                && !needs_prefix
            {
                output.push('\n');
                needs_prefix = true;
            }

            if needs_prefix {
                if self.settings.receive_timestamp {
                    let time = entry.time.format("%H:%M:%S%.3f");
                    match entry.direction {
                        Direction::Rx => output.push_str(&format!("[{time}] RX  ")),
                        Direction::Tx => output.push_str(&format!("[{time}] TX  ")),
                    }
                } else if entry.direction == Direction::Tx {
                    output.push_str("TX  ");
                }
                needs_prefix = false;
            }

            if self.settings.receive_hex {
                output.push_str(&protocol::format_hex(&entry.bytes));
                output.push('\n');
                needs_prefix = true;
            } else {
                let decoder = match entry.direction {
                    Direction::Rx => &mut rx_decoder,
                    Direction::Tx => &mut tx_decoder,
                };
                let filtered;
                let source = if entry.ssh_terminal {
                    filtered = ssh_filter.feed(&entry.bytes);
                    &filtered
                } else {
                    &entry.bytes
                };
                let mut decoded = String::new();
                // Worst case: every malformed input byte becomes a 3-byte U+FFFD.
                decoded.reserve(source.len() * 3 + 16);
                let (result, _, _) = decoder.decode_to_string(source, &mut decoded, false);
                debug_assert_ne!(result, encoding_rs::CoderResult::OutputFull);
                output.push_str(&decoded);
                if decoded.ends_with('\n') {
                    needs_prefix = true;
                }
            }
            previous_direction = Some(entry.direction);
        }

        self.display_text = output;
    }

    fn compose_payload(
        text: &str,
        hex: bool,
        encoding: TextEncoding,
        line_ending: LineEnding,
    ) -> Result<Vec<u8>, String> {
        if hex {
            protocol::parse_hex(text)
        } else {
            let mut bytes = protocol::encode_text(text, encoding);
            bytes.extend_from_slice(line_ending.bytes());
            Ok(bytes)
        }
    }

    fn send_main_input(&mut self) -> bool {
        let line_ending = self.settings.send_line_ending;
        let payload = match Self::compose_payload(
            &self.receive_input,
            self.settings.send_hex,
            self.settings.send_encoding,
            line_ending,
        ) {
            Ok(payload) => payload,
            Err(error) => {
                self.set_status(error, true);
                return false;
            }
        };
        self.send_bytes(payload)
    }

    fn send_quick_command(&mut self, command: &QuickCommand) {
        let ending = if command.append_line_ending {
            self.settings.send_line_ending
        } else {
            LineEnding::None
        };
        match Self::compose_payload(
            &command.payload,
            command.hex,
            self.settings.send_encoding,
            ending,
        ) {
            Ok(payload) => {
                self.send_bytes(payload);
            }
            Err(error) => self.set_status(format!("快捷指令“{}”：{error}", command.name), true),
        }
    }

    fn send_bytes(&mut self, bytes: Vec<u8>) -> bool {
        if bytes.is_empty() {
            self.set_status("发送内容为空（HEX 模式请输入字节）", true);
            return false;
        }
        let result = if let Some(connection) = self.connection.as_ref() {
            connection.send(bytes.clone())
        } else if let Some(connection) = self.ssh_connection.as_ref() {
            if self.connecting {
                self.set_status("SSH 正在登录，请稍候再发送", true);
                return false;
            }
            connection.send(bytes.clone())
        } else {
            self.set_status(
                if self.is_ssh() {
                    "请先连接 SSH"
                } else {
                    "请先打开串口"
                },
                true,
            );
            self.timed_running = false;
            return false;
        };

        match result {
            Ok(()) => {
                self.pending_tx.push_back(bytes);
                self.set_status("数据已写入发送队列", false);
                true
            }
            Err(error) => {
                self.set_status(format!("发送失败：{error}"), true);
                false
            }
        }
    }

    fn update_timed_send(&mut self, ctx: &Context) {
        if !self.timed_running {
            return;
        }
        if !self.connected() {
            self.timed_running = false;
            return;
        }
        let now = Instant::now();
        if now >= self.next_tick {
            if !self.send_main_input() {
                self.timed_running = false;
                return;
            }
            let interval = Duration::from_millis(self.settings.timed_interval_ms.max(10));
            self.next_tick = now + interval;
        }
        ctx.request_repaint_after(Duration::from_millis(20));
    }

    fn save_log(&mut self) {
        self.rebuild_display();
        if self.display_text.is_empty() {
            self.set_status("当前没有可保存的日志", true);
            return;
        }
        let filename = format!("sscom-{}.txt", Local::now().format("%Y%m%d-%H%M%S"));
        let Some(path) = rfd::FileDialog::new()
            .set_title("保存接收日志")
            .set_file_name(filename)
            .add_filter("文本文件", &["txt", "log"])
            .save_file()
        else {
            return;
        };
        match fs::write(&path, &self.display_text) {
            Ok(()) => self.set_status(format!("日志已保存：{}", path.display()), false),
            Err(error) => self.set_status(format!("保存日志失败：{error}"), true),
        }
    }

    fn clear_log(&mut self) {
        self.log_entries.clear();
        self.log_bytes = 0;
        self.display_text.clear();
        self.log_dirty = false;
        self.set_status("显示区已清空（字节计数保留）", false);
    }

    fn save_config(&mut self, show_status: bool) {
        match config::save_settings(&self.settings) {
            Ok(()) => {
                self.saved_config_json = serde_json::to_string(&self.settings).unwrap_or_default();
                self.last_autosave = Instant::now();
                if show_status {
                    self.set_status("配置已保存", false);
                }
            }
            Err(error) => self.set_status(format!("配置保存失败：{error:#}"), true),
        }
    }

    fn autosave_config(&mut self) {
        if self.last_autosave.elapsed() < Duration::from_secs(2) {
            return;
        }
        let current = serde_json::to_string(&self.settings).unwrap_or_default();
        if current != self.saved_config_json {
            self.save_config(false);
        }
    }

    fn top_panel(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("连接方式").strong());
            ui.add_enabled_ui(!self.connected() && !self.connecting, |ui| {
                ComboBox::from_id_salt("connection_mode")
                    .selected_text(self.settings.connection_mode.label())
                    .width(142.0)
                    .show_ui(ui, |ui| {
                        for mode in [ConnectionMode::Serial, ConnectionMode::Ssh] {
                            if ui
                                .selectable_value(
                                    &mut self.settings.connection_mode,
                                    mode,
                                    mode.label(),
                                )
                                .clicked()
                                && mode == ConnectionMode::Ssh
                            {
                                self.settings.send_line_ending = LineEnding::Cr;
                            }
                        }
                    });
            });
            ui.separator();

            if self.is_ssh() {
                self.ssh_settings_panel(ui);
            } else {
                self.serial_settings_panel(ui);
            }

            let button_text = if self.connected() || self.connecting {
                if self.is_ssh() {
                    "断开 SSH"
                } else {
                    "关闭串口"
                }
            } else if self.is_ssh() {
                "连接并登录"
            } else {
                "打开串口"
            };
            let button_color = if self.connected() || self.connecting {
                Color32::from_rgb(178, 74, 74)
            } else {
                Color32::from_rgb(35, 132, 91)
            };
            let response = ui.add(
                egui::Button::new(RichText::new(button_text).color(Color32::WHITE).strong())
                    .fill(button_color)
                    .min_size(Vec2::new(104.0, 28.0)),
            );
            if response.clicked() {
                self.toggle_connection();
            }
        });

        if !self.is_ssh() {
            self.console_login_panel(ui);
        }

        if !self.is_ssh() && self.ports.is_empty() {
            ui.label(
                RichText::new(
                    "提示：未列出设备时，可在端口下拉框顶部手动输入 COM3 或 /dev/ttyUSB0。",
                )
                .small()
                .color(ui.visuals().weak_text_color()),
            );
        }
    }

    fn ssh_settings_panel(&mut self, ui: &mut Ui) {
        let enabled = !self.connected() && !self.connecting;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.label("主机");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.ssh.host)
                        .desired_width(150.0)
                        .hint_text("192.168.1.10"),
                );
                ui.label("端口");
                ui.add(
                    egui::DragValue::new(&mut self.settings.ssh.port)
                        .range(1..=65535)
                        .speed(0.0)
                        .suffix(""),
                );
                ui.label("用户名");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.ssh.username)
                        .desired_width(90.0)
                        .hint_text("root"),
                );
            });
            ui.label("密码");
            ui.add(
                egui::TextEdit::singleline(&mut self.ssh_password)
                    .password(true)
                    .desired_width(120.0)
                    .hint_text("不保存"),
            );
            ui.checkbox(&mut self.trust_unknown_host, "信任新主机").on_hover_text(
            "首次连接未知主机时，将公钥记录到 ~/.ssh/known_hosts；已记录的主机密钥变更始终拒绝。",
        );
        });
    }

    fn serial_settings_panel(&mut self, ui: &mut Ui) {
        let port_enabled = !self.connected();
        ui.label("端口");
        ui.add_enabled_ui(port_enabled, |ui| {
            let port_text = if self.settings.serial.port.is_empty() {
                "选择端口".to_owned()
            } else {
                self.settings.serial.port.clone()
            };
            ComboBox::from_id_salt("port_combo")
                .selected_text(port_text)
                .width(142.0)
                .show_ui(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.serial.port)
                            .hint_text("可手动输入端口名")
                            .desired_width(170.0),
                    );
                    ui.separator();
                    if self.ports.is_empty() {
                        ui.label("未发现串口设备");
                    }
                    for port in &self.ports {
                        let selected = self.settings.serial.port == port.name;
                        if ui.selectable_label(selected, port.label()).clicked() {
                            self.settings.serial.port = port.name.clone();
                        }
                    }
                });
        });
        if ui.small_button("刷新").clicked() {
            self.refresh_ports();
        }

        ui.label("波特率");
        ui.add_enabled_ui(port_enabled, |ui| {
            ComboBox::from_id_salt("baud_rate")
                .selected_text(format!("{} bps", self.settings.serial.baud_rate))
                .width(112.0)
                .show_ui(ui, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.settings.serial.baud_rate)
                            .range(300..=3_000_000)
                            .speed(0.0)
                            .suffix(" bps"),
                    );
                    ui.separator();
                    for rate in [
                        1_200_u32, 2_400, 4_800, 9_600, 19_200, 38_400, 57_600, 115_200, 230_400,
                        460_800, 921_600,
                    ] {
                        ui.selectable_value(
                            &mut self.settings.serial.baud_rate,
                            rate,
                            format!("{rate}"),
                        );
                    }
                });
        });

        ui.label("数据位");
        ui.add_enabled_ui(port_enabled, |ui| {
            ComboBox::from_id_salt("data_bits")
                .selected_text(self.settings.serial.data_bits.to_string())
                .width(58.0)
                .show_ui(ui, |ui| {
                    for bits in [5_u8, 6, 7, 8] {
                        ui.selectable_value(
                            &mut self.settings.serial.data_bits,
                            bits,
                            bits.to_string(),
                        );
                    }
                });
        });

        ui.label("停止位");
        ui.add_enabled_ui(port_enabled, |ui| {
            ComboBox::from_id_salt("stop_bits")
                .selected_text(self.settings.serial.stop_bits.to_string())
                .width(52.0)
                .show_ui(ui, |ui| {
                    for bits in [1_u8, 2] {
                        ui.selectable_value(
                            &mut self.settings.serial.stop_bits,
                            bits,
                            bits.to_string(),
                        );
                    }
                });
        });

        ui.label("校验");
        ui.add_enabled_ui(port_enabled, |ui| {
            ComboBox::from_id_salt("parity")
                .selected_text(self.settings.serial.parity.label())
                .width(88.0)
                .show_ui(ui, |ui| {
                    for parity in ParitySetting::ALL {
                        ui.selectable_value(
                            &mut self.settings.serial.parity,
                            parity,
                            parity.label(),
                        );
                    }
                });
        });

        ui.label("流控");
        ui.add_enabled_ui(port_enabled, |ui| {
            ComboBox::from_id_salt("flow_control")
                .selected_text(self.settings.serial.flow_control.label())
                .width(100.0)
                .show_ui(ui, |ui| {
                    for flow in FlowControlSetting::ALL {
                        ui.selectable_value(
                            &mut self.settings.serial.flow_control,
                            flow,
                            flow.label(),
                        );
                    }
                });
        });
    }

    fn console_login_panel(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let dtr_changed = ui.checkbox(&mut self.settings.dtr, "DTR").changed();
            let rts_changed = ui.checkbox(&mut self.settings.rts, "RTS").changed();
            if dtr_changed && let Some(connection) = &self.connection {
                connection.set_dtr(self.settings.dtr);
            }
            if rts_changed && let Some(connection) = &self.connection {
                connection.set_rts(self.settings.rts);
            }
            ui.separator();
            ui.checkbox(
                &mut self.settings.console_login.enabled,
                "串口控制台自动登录 Linux",
            )
            .on_hover_text("打开串口后等待 login/Password 提示，自动输入一次账号和密码。");
            ui.add_enabled_ui(self.settings.console_login.enabled, |ui| {
                ui.label("账号");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.console_login.username)
                        .desired_width(90.0)
                        .hint_text("root"),
                );
                ui.label("密码");
                ui.add(
                    egui::TextEdit::singleline(&mut self.console_password)
                        .password(true)
                        .desired_width(120.0)
                        .hint_text("仅本次运行有效"),
                );
                ui.label("提示超时");
                ui.add(
                    egui::DragValue::new(&mut self.settings.console_login.prompt_timeout_secs)
                        .range(3..=300)
                        .suffix(" 秒"),
                );
            });
        });
    }

    fn receive_panel(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("数据接收");
            ui.separator();
            if ui
                .checkbox(&mut self.settings.receive_hex, "HEX 显示")
                .changed()
            {
                self.log_dirty = true;
            }
            if ui
                .checkbox(&mut self.settings.receive_timestamp, "时间戳")
                .changed()
            {
                self.log_dirty = true;
            }
            if ui
                .checkbox(&mut self.settings.show_sent, "显示已发送")
                .changed()
            {
                self.log_dirty = true;
            }
            ui.checkbox(&mut self.settings.auto_scroll, "自动滚动");

            ui.label("解码");
            let previous_encoding = self.settings.receive_encoding;
            ComboBox::from_id_salt("receive_encoding")
                .selected_text(self.settings.receive_encoding.label())
                .width(84.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.settings.receive_encoding,
                        TextEncoding::Utf8,
                        "UTF-8",
                    );
                    ui.selectable_value(
                        &mut self.settings.receive_encoding,
                        TextEncoding::Gbk,
                        "GBK",
                    );
                });
            if previous_encoding != self.settings.receive_encoding {
                self.log_dirty = true;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("保存日志").clicked() {
                    self.save_log();
                }
                if ui.button("清空显示").clicked() {
                    self.clear_log();
                }
            });
        });

        egui::Frame::group(ui.style())
            .fill(Color32::from_rgb(16, 20, 24))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                let available = ui.available_size();
                ScrollArea::vertical()
                    .id_salt("receive_scroll")
                    .stick_to_bottom(self.settings.auto_scroll)
                    .auto_shrink([false, false])
                    .max_height(available.y)
                    .show(ui, |ui| {
                        if self.display_text.is_empty() {
                            ui.label(
                                RichText::new("等待接收数据…")
                                    .color(Color32::from_rgb(104, 116, 126))
                                    .size(14.0),
                            );
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.display_text)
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

    fn send_panel(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("数据发送");
            ui.separator();
            if ui
                .checkbox(&mut self.settings.send_hex, "HEX 发送")
                .changed()
            {
                self.receive_input = self.receive_input.trim().to_owned();
            }
            ui.label("编码");
            ComboBox::from_id_salt("send_encoding")
                .selected_text(self.settings.send_encoding.label())
                .width(82.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.settings.send_encoding,
                        TextEncoding::Utf8,
                        "UTF-8",
                    );
                    ui.selectable_value(&mut self.settings.send_encoding, TextEncoding::Gbk, "GBK");
                });
            ui.label("文本结尾");
            ComboBox::from_id_salt("line_ending")
                .selected_text(self.settings.send_line_ending.label())
                .width(116.0)
                .show_ui(ui, |ui| {
                    for ending in [LineEnding::None, LineEnding::Lf, LineEnding::CrLf] {
                        ui.selectable_value(
                            &mut self.settings.send_line_ending,
                            ending,
                            ending.label(),
                        );
                    }
                });
            if self.settings.send_hex {
                ui.label(RichText::new("HEX 模式忽略文本结尾，例：AA 55 01").small());
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let send_text = if self.timed_running {
                    "停止定时"
                } else {
                    "定时发送"
                };
                let timed_button = ui.add_enabled(
                    self.connected(),
                    egui::Button::new(send_text).min_size(Vec2::new(78.0, 26.0)),
                );
                if timed_button.clicked() {
                    if self.timed_running {
                        self.timed_running = false;
                    } else {
                        self.timed_running = true;
                        self.next_tick = Instant::now()
                            + Duration::from_millis(self.settings.timed_interval_ms.max(10));
                    }
                }
                ui.label("周期");
                ui.add(
                    egui::DragValue::new(&mut self.settings.timed_interval_ms)
                        .range(10..=3_600_000)
                        .speed(10.0)
                        .suffix(" ms"),
                );
                let send_button = ui.add_enabled(
                    self.connected(),
                    egui::Button::new(RichText::new("发送  ▶").strong().color(Color32::WHITE))
                        .fill(Color32::from_rgb(35, 112, 160))
                        .min_size(Vec2::new(90.0, 28.0)),
                );
                if send_button.clicked() {
                    self.send_main_input();
                }
            });
        });

        let response = ui.add(
            egui::TextEdit::multiline(&mut self.receive_input)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .font(FontId::new(14.0, egui::FontFamily::Monospace))
                .hint_text(if self.settings.send_hex {
                    "输入十六进制字节，例如：AA 55 01 FF（支持逗号或 0x 前缀）"
                } else {
                    "输入要发送的文本；Ctrl + Enter 发送"
                }),
        );
        if response.has_focus()
            && ui.input(|input| input.modifiers.ctrl && input.key_pressed(egui::Key::Enter))
        {
            self.send_main_input();
        }
    }

    fn quick_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("快捷指令");
            if ui.small_button("＋").on_hover_text("添加指令").clicked() {
                self.settings.quick_commands.push(QuickCommand::default());
            }
        });
        ui.label(
            RichText::new("名称和内容可直接编辑，配置自动保存。")
                .small()
                .color(ui.visuals().weak_text_color()),
        );
        ui.separator();

        let mut remove_index = None;
        let connected = self.connected();
        ScrollArea::vertical()
            .id_salt("quick_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, command) in self.settings.quick_commands.iter_mut().enumerate() {
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::same(7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut command.name)
                                        .desired_width(104.0)
                                        .hint_text("指令名称"),
                                );
                                let send = ui.add_enabled(
                                    connected,
                                    egui::Button::new("发送").min_size(Vec2::new(48.0, 22.0)),
                                );
                                if send.clicked() {
                                    self.pending_quick_send = Some(command.clone());
                                }
                                if ui.small_button("×").on_hover_text("删除此指令").clicked()
                                {
                                    remove_index = Some(index);
                                }
                            });
                            ui.add(
                                egui::TextEdit::singleline(&mut command.payload)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("指令内容"),
                            );
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut command.hex, "HEX");
                                ui.checkbox(&mut command.append_line_ending, "追加文本结尾");
                            });
                        });
                    ui.add_space(5.0);
                }
            });

        if let Some(command) = self.pending_quick_send.take() {
            self.send_quick_command(&command);
        }
        if let Some(index) = remove_index
            && index < self.settings.quick_commands.len()
        {
            self.settings.quick_commands.remove(index);
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let (color, marker) = if self.connected() {
                (Color32::from_rgb(73, 190, 126), "●")
            } else if self.status_is_error {
                (Color32::from_rgb(224, 105, 105), "▲")
            } else {
                (Color32::from_rgb(135, 145, 155), "○")
            };
            ui.label(RichText::new(marker).color(color));
            ui.label(RichText::new(&self.status).color(if self.status_is_error {
                Color32::from_rgb(235, 135, 135)
            } else {
                ui.visuals().text_color()
            }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("清零计数").clicked() {
                    self.rx_count = 0;
                    self.tx_count = 0;
                }
                ui.label(format!("TX: {} 字节", self.tx_count));
                ui.separator();
                ui.label(format!("RX: {} 字节", self.rx_count));
                ui.separator();
                if ui.small_button("保存配置").clicked() {
                    self.save_config(true);
                }
                if ui.small_button("使用帮助").clicked() {
                    self.show_help = true;
                }
            });
        });
    }

    fn help_window(&mut self, ctx: &Context) {
        let mut open = self.show_help;
        egui::Window::new("SSCOM-RS 使用帮助")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label("串口：选择端口和波特率，点击“打开串口”。");
                ui.label("串口自动登录：勾选后输入账号密码，打开串口并等待 login/Password 提示。");
                ui.label("SSH：选择“SSH 网络登录”，填写主机、端口、用户名和密码后点击连接。");
                ui.label("首次连接新主机可勾选“信任新主机”；主机密钥变更时始终拒绝连接。");
                ui.label("接收区支持 HEX、时间戳、GBK 解码、ANSI 过滤和文本日志保存。");
                ui.label("发送区支持 UTF-8/GBK、HEX、LF/CRLF 结尾及 10ms 起的循环发送。");
                ui.label("右侧快捷指令可独立设置 HEX 和文本结尾；Ctrl+Enter 发送主输入框。");
                ui.label("密码仅保留在本次运行内存中，不会写入配置或自动登录日志。");
                ui.label("Linux 访问串口通常需要 dialout 用户组权限。");
                ui.separator();
                if let Some(path) = config::config_path() {
                    ui.label(format!("配置文件：{}", path.display()));
                }
                ui.label("提示：USB 转串口设备拔插后，点击“刷新”重新枚举。");
            });
        self.show_help = open;
    }
}

impl eframe::App for SerialApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_serial();
        self.poll_ssh();
        self.update_timed_send(ctx);
        if self.last_port_refresh.elapsed() > Duration::from_secs(5) && !self.connected() {
            self.refresh_ports();
        }
        self.rebuild_display();
        self.autosave_config();

        if ctx.input(|input| input.viewport().close_requested()) {
            let _ = config::save_settings(&self.settings);
        }

        TopBottomPanel::top("port_settings")
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(3.0);
                self.top_panel(ui);
                ui.add_space(2.0);
            });

        TopBottomPanel::bottom("send_area")
            .resizable(true)
            .default_height(150.0)
            .min_height(120.0)
            .show(ctx, |ui| {
                ui.add_space(3.0);
                self.send_panel(ui);
                ui.add_space(3.0);
            });

        SidePanel::right("quick_commands")
            .resizable(true)
            .default_width(272.0)
            .width_range(230.0..=420.0)
            .show(ctx, |ui| {
                ui.add_space(5.0);
                self.quick_panel(ui);
            });

        TopBottomPanel::bottom("status_bar")
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(2.0);
                self.status_bar(ui);
                ui.add_space(2.0);
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            self.receive_panel(ui);
        });

        if self.show_help {
            self.help_window(ctx);
        }

        ctx.request_repaint_after(if self.connected() {
            REPAINT_INTERVAL
        } else {
            Duration::from_millis(500)
        });
    }
}

impl Drop for SerialApp {
    fn drop(&mut self) {
        if let Some(mut connection) = self.connection.take() {
            connection.close();
        }
        if let Some(mut connection) = self.ssh_connection.take() {
            connection.close();
        }
        let _ = config::save_settings(&self.settings);
    }
}

fn validate_serial(settings: &SerialSettings) -> Result<(), String> {
    if settings.port.trim().is_empty() {
        return Err("请选择或输入串口设备名".to_owned());
    }
    if !(300..=3_000_000).contains(&settings.baud_rate) {
        return Err("波特率应在 300～3,000,000 之间".to_owned());
    }
    Ok(())
}
