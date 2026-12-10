use crate::config::{self, Settings};
use crate::serial::{self, ParityMode, SerialCommand, SerialEvent, SerialHandle};
use crate::ssh::{
    self, RemoteEntry, SftpEvent, SftpRequest, SshCommand, SshConfig, SshEvent, SshHandle,
};
use eframe::egui;
use egui::{Align, Color32, FontId, Id, Key, Layout, Rect, RichText, Sense, pos2, vec2};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

const TERM_COLS: u16 = 120;
const TERM_ROWS: u16 = 36;
const TERM_SCROLLBACK: usize = 5000;
const TERM_FONT_SIZE: f32 = 13.0;
const TERM_BG: Color32 = Color32::from_rgb(12, 14, 18);
const TERM_FG: Color32 = Color32::from_rgb(214, 222, 232);
const TERM_EVENT_FILTER: egui::EventFilter = egui::EventFilter {
    tab: true,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Serial,
    Ssh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalKind {
    Ssh,
    Serial,
}

pub struct App {
    tab: Tab,
    settings: Settings,
    last_save: std::time::Instant,

    // 串口
    ports: Vec<String>,
    serial_handle: Option<SerialHandle>,
    serial_tx: Sender<SerialEvent>,
    serial_rx: Receiver<SerialEvent>,
    serial_status: String,
    rx_raw: Vec<u8>,
    rx_text: String,
    rx_hex: String,
    send_text: String,

    // SSH / 串口终端
    terminal_kind: TerminalKind,
    terminal_serial_handle: Option<SerialHandle>,
    terminal_serial_tx: Sender<SerialEvent>,
    terminal_serial_rx: Receiver<SerialEvent>,
    ssh_password: String,
    ssh_handle: Option<SshHandle>,
    ssh_tx: Sender<SshEvent>,
    ssh_rx: Receiver<SshEvent>,
    connection_status: String,
    terminal_connected: bool,
    term: vt100::Parser,
    terminal_focus: bool,
    focus_terminal: u8,
    last_term_size: (u16, u16),
    term_scrollback: usize,
    term_scroll_accum: f32,

    // SFTP
    sftp_path: String,
    sftp_entries: Vec<RemoteEntry>,
    sftp_busy: Option<u64>,
    sftp_error: Option<String>,
    sftp_selected: Option<usize>,
    sftp_filter: String,
    sftp_progress: Option<(u64, u64)>,
    sftp_message: String,
    upload_path: String,
    mkdir_name: String,
    overwrite: bool,
    local_dir: String,
    pending_delete: Option<RemoteEntry>,
    next_id: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());

        let settings = config::load();
        let (serial_tx, serial_rx) = channel();
        let (ssh_tx, ssh_rx) = channel();
        let (terminal_serial_tx, terminal_serial_rx) = channel();
        let local_dir = std::env::current_dir()
            .unwrap_or_else(|_| ".".into())
            .join("downloads")
            .to_string_lossy()
            .into_owned();
        Self {
            tab: Tab::Serial,
            settings,
            last_save: std::time::Instant::now(),
            ports: serial::list_ports(),
            serial_handle: None,
            serial_tx,
            serial_rx,
            serial_status: "未打开串口".into(),
            rx_raw: Vec::new(),
            rx_text: String::new(),
            rx_hex: String::new(),
            send_text: String::new(),
            terminal_kind: TerminalKind::Ssh,
            terminal_serial_handle: None,
            terminal_serial_tx,
            terminal_serial_rx,
            ssh_password: "root".into(),
            ssh_handle: None,
            ssh_tx,
            ssh_rx,
            connection_status: "未连接".into(),
            terminal_connected: false,
            term: vt100::Parser::new(TERM_ROWS, TERM_COLS, TERM_SCROLLBACK),
            terminal_focus: false,
            focus_terminal: 0,
            last_term_size: (0, 0),
            term_scrollback: 0,
            term_scroll_accum: 0.0,
            sftp_path: "/".into(),
            sftp_entries: Vec::new(),
            sftp_busy: None,
            sftp_error: None,
            sftp_selected: None,
            sftp_filter: String::new(),
            sftp_progress: None,
            sftp_message: String::new(),
            upload_path: String::new(),
            mkdir_name: String::new(),
            overwrite: false,
            local_dir,
            pending_delete: None,
            next_id: 1,
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    // ---------------- 事件轮询 ----------------

    fn poll_serial(&mut self) {
        while let Ok(event) = self.serial_rx.try_recv() {
            match event {
                SerialEvent::Data(data) => {
                    self.rx_raw.extend_from_slice(&data);
                    if self.rx_raw.len() > 2 * 1024 * 1024 {
                        let cut = self.rx_raw.len() - 1024 * 1024;
                        self.rx_raw.drain(..cut);
                    }
                    let stamp = if self.settings.serial.timestamps {
                        format!("[{}] ", chrono::Local::now().format("%H:%M:%S%.3f"))
                    } else {
                        String::new()
                    };
                    let text = String::from_utf8_lossy(&data);
                    if self.settings.serial.timestamps {
                        self.rx_text.push_str(&stamp);
                    }
                    self.rx_text.push_str(&text);
                    if self.rx_text.len() > 2 * 1024 * 1024 {
                        let cut = self.rx_text.len() - 1024 * 1024;
                        let cut = floor_char_boundary(&self.rx_text, cut);
                        self.rx_text.drain(..cut);
                    }
                    append_hex(&mut self.rx_hex, &data);
                    if self.rx_hex.len() > 4 * 1024 * 1024 {
                        let cut = self.rx_hex.len() - 2 * 1024 * 1024;
                        let cut = floor_char_boundary(&self.rx_hex, cut);
                        self.rx_hex.drain(..cut);
                    }
                }
                SerialEvent::Error(msg) => {
                    self.serial_status = msg;
                    self.serial_handle = None;
                }
                SerialEvent::Closed => {
                    self.serial_handle = None;
                    self.serial_status = "串口已关闭".into();
                }
            }
        }
    }

    fn poll_terminal_serial(&mut self) {
        if self.terminal_kind != TerminalKind::Serial {
            return;
        }
        while let Ok(event) = self.terminal_serial_rx.try_recv() {
            match event {
                SerialEvent::Data(bytes) => {
                    self.term.process(&bytes);
                    self.term_scrollback = self.term.screen().scrollback();
                }
                SerialEvent::Error(msg) => {
                    self.terminal_serial_handle = None;
                    self.terminal_connected = false;
                    self.connection_status = msg;
                }
                SerialEvent::Closed => {
                    self.terminal_serial_handle = None;
                    self.terminal_connected = false;
                    self.connection_status = "串口已断开".into();
                }
            }
        }
    }

    fn poll_ssh(&mut self) {
        if self.terminal_kind != TerminalKind::Ssh {
            return;
        }
        while let Ok(event) = self.ssh_rx.try_recv() {
            match event {
                SshEvent::Status(msg) => {
                    if msg == "已连接" {
                        self.terminal_connected = true;
                        self.focus_terminal = 3;
                        self.reset_terminal();
                        self.request_list(".".into());
                        self.send_terminal_resize(
                            self.last_term_size.0.max(TERM_COLS),
                            self.last_term_size.1.max(TERM_ROWS),
                        );
                    } else if msg == "已断开" || msg == "连接已关闭" || msg.starts_with("连接失败")
                    {
                        self.terminal_connected = false;
                        self.ssh_handle = None;
                        self.sftp_busy = None;
                        self.sftp_progress = None;
                        self.sftp_entries.clear();
                    }
                    self.connection_status = msg;
                }
                SshEvent::Output(bytes) => {
                    self.term.process(&bytes);
                    self.term_scrollback = self.term.screen().scrollback();
                }
                SshEvent::Sftp(event) => self.handle_sftp_event(event),
                SshEvent::Disconnected => {
                    self.terminal_connected = false;
                    self.ssh_handle = None;
                    self.sftp_busy = None;
                    self.sftp_progress = None;
                }
            }
        }
    }

    fn handle_sftp_event(&mut self, event: SftpEvent) {
        match event {
            SftpEvent::Listed { id, path, entries } => {
                if self.sftp_busy == Some(id) {
                    self.sftp_busy = None;
                    self.sftp_path = path.clone();
                    self.sftp_entries = entries.clone();
                    self.sftp_selected = None;
                    self.sftp_error = None;
                }
            }
            SftpEvent::Progress {
                id,
                transferred,
                total,
            } => {
                if self.sftp_busy == Some(id) || self.sftp_busy.is_none() {
                    self.sftp_progress = Some((transferred, total));
                }
            }
            SftpEvent::Finished {
                id,
                message,
                refresh,
            } => {
                if self.sftp_busy == Some(id) {
                    self.sftp_busy = None;
                }
                self.sftp_progress = None;
                self.sftp_message = message;
                if let Some(dir) = refresh
                    && dir == self.sftp_path
                {
                    self.request_list(dir);
                }
            }
            SftpEvent::Failed { id, error } => {
                if self.sftp_busy == Some(id) {
                    self.sftp_busy = None;
                }
                self.sftp_progress = None;
                self.sftp_error = Some(error);
            }
        }
    }

    // ---------------- 串口 ----------------

    fn toggle_serial(&mut self) {
        if self.serial_handle.is_some() {
            if let Some(handle) = &self.serial_handle {
                handle.send(SerialCommand::Close);
            }
            self.serial_handle = None;
            self.serial_status = "串口已关闭".into();
            return;
        }
        self.ports = serial::list_ports();
        let port = if self.settings.serial.port.is_empty() {
            self.ports.first().cloned().unwrap_or_default()
        } else {
            self.settings.serial.port.clone()
        };
        if port.is_empty() {
            self.serial_status = "没有可用串口".into();
            return;
        }
        let parity = ParityMode::from_label(&self.settings.serial.parity);
        match serial::open(
            &port,
            self.settings.serial.baud,
            self.settings.serial.data_bits,
            parity,
            self.settings.serial.stop_bits,
            self.serial_tx.clone(),
        ) {
            Ok(handle) => {
                self.settings.serial.port = port.clone();
                self.serial_status = format!("已打开 {port}");
                self.serial_handle = Some(handle);
            }
            Err(e) => self.serial_status = e,
        }
    }

    fn send_serial(&mut self) {
        let Some(handle) = &self.serial_handle else {
            self.serial_status = "请先打开串口".into();
            return;
        };
        let data = if self.settings.serial.send_hex {
            match serial::parse_hex(&self.send_text) {
                Ok(data) => data,
                Err(e) => {
                    self.serial_status = e;
                    return;
                }
            }
        } else {
            self.send_text.as_bytes().to_vec()
        };
        if data.is_empty() {
            return;
        }
        let mut payload = data;
        if self.settings.serial.append_newline {
            payload.extend_from_slice(b"\r\n");
        }
        handle.send(SerialCommand::Write(payload));
        self.serial_status = format!("已发送 {} 字节", self.send_text.len());
    }

    fn serial_config_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.heading("串口设置");
        ui.separator();

        let open = self.serial_handle.is_some();
        ui.add_enabled_ui(!open, |ui| {
            ui.horizontal(|ui| {
                ui.label("串口");
                if ui.button("↻").on_hover_text("刷新串口列表").clicked() {
                    self.ports = serial::list_ports();
                }
            });
            egui::ComboBox::from_id_salt("serial_port")
                .selected_text(if self.settings.serial.port.is_empty() {
                    "选择串口".to_string()
                } else {
                    self.settings.serial.port.clone()
                })
                .width(190.0)
                .show_ui(ui, |ui| {
                    for port in self.ports.clone() {
                        ui.selectable_value(&mut self.settings.serial.port, port.clone(), port);
                    }
                });

            ui.horizontal(|ui| {
                ui.label("波特率");
                ui.add(
                    egui::DragValue::new(&mut self.settings.serial.baud)
                        .range(300..=4_000_000)
                        .speed(100.0),
                );
            });
            ui.horizontal(|ui| {
                ui.label("数据位");
                egui::ComboBox::from_id_salt("serial_bits")
                    .selected_text(self.settings.serial.data_bits.to_string())
                    .show_ui(ui, |ui| {
                        for bits in [5u8, 6, 7, 8] {
                            ui.selectable_value(
                                &mut self.settings.serial.data_bits,
                                bits,
                                bits.to_string(),
                            );
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("校验位");
                egui::ComboBox::from_id_salt("serial_parity")
                    .selected_text(self.settings.serial.parity.clone())
                    .show_ui(ui, |ui| {
                        for value in ["None", "Odd", "Even"] {
                            ui.selectable_value(
                                &mut self.settings.serial.parity,
                                value.to_string(),
                                value,
                            );
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("停止位");
                egui::ComboBox::from_id_salt("serial_stop")
                    .selected_text(self.settings.serial.stop_bits.to_string())
                    .show_ui(ui, |ui| {
                        for value in [1u8, 2] {
                            ui.selectable_value(
                                &mut self.settings.serial.stop_bits,
                                value,
                                value.to_string(),
                            );
                        }
                    });
            });
        });

        ui.add_space(6.0);
        let label = if open { "关闭串口" } else { "打开串口" };
        if ui
            .add_sized(
                [190.0, 30.0],
                egui::Button::new(RichText::new(label).strong()),
            )
            .clicked()
        {
            self.toggle_serial();
        }
        ui.checkbox(&mut self.settings.serial.timestamps, "接收时间戳");
        ui.checkbox(&mut self.settings.serial.display_hex, "十六进制显示");
        ui.checkbox(&mut self.settings.serial.send_hex, "十六进制发送");
        ui.checkbox(&mut self.settings.serial.append_newline, "发送自动追加换行");

        ui.add_space(8.0);
        ui.separator();
        ui.colored_label(Color32::from_rgb(140, 180, 220), &self.serial_status);
        ui.add_space(8.0);
        ui.label(RichText::new("快捷键").strong());
        ui.small("Enter：发送（单行输入框）");
        ui.small("清空按钮位于右上角");
    }

    fn serial_receive_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("接收区");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("清空接收").clicked() {
                    self.rx_raw.clear();
                    self.rx_text.clear();
                    self.rx_hex.clear();
                }
            });
        });
        let text = if self.settings.serial.display_hex {
            self.rx_hex.clone()
        } else {
            self.rx_text.clone()
        };
        egui::Frame::new()
            .fill(Color32::from_rgb(18, 20, 24))
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if text.is_empty() {
                            ui.colored_label(
                                Color32::from_gray(110),
                                "等待串口数据…（打开串口后，收到的数据会显示在这里）",
                            );
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&text)
                                        .monospace()
                                        .color(Color32::from_rgb(210, 220, 230)),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                    });
            });
    }

    fn serial_send_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading("发送区");
            ui.label(format!("{} 字节", self.send_text.len()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_sized([90.0, 28.0], egui::Button::new("发送"))
                    .clicked()
                {
                    self.send_serial();
                }
                if ui.button("清空").clicked() {
                    self.send_text.clear();
                }
            });
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.send_text)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .hint_text("输入要发送的内容；勾选“十六进制发送”后输入如 01 0A FF"),
        );
    }

    // ---------------- SSH / 串口终端 ----------------

    fn ssh_connect(&mut self) {
        if self.terminal_connected || self.ssh_handle.is_some() {
            return;
        }
        if self.settings.ssh.host.trim().is_empty() {
            self.connection_status = "请填写主机地址".into();
            return;
        }
        if self.settings.ssh.username.trim().is_empty() {
            self.connection_status = "请填写用户名".into();
            return;
        }
        self.reset_terminal();
        self.connection_status = "正在连接…".into();
        let config = SshConfig {
            host: self.settings.ssh.host.trim().to_string(),
            port: self.settings.ssh.port,
            username: self.settings.ssh.username.trim().to_string(),
            password: self.ssh_password.clone(),
        };
        let (tx, rx) = channel();
        self.ssh_tx = tx;
        self.ssh_rx = rx;
        self.ssh_handle = Some(ssh::spawn(config, self.ssh_tx.clone()));
    }

    fn terminal_serial_connect(&mut self) {
        if self.terminal_connected || self.terminal_serial_handle.is_some() {
            return;
        }
        let port = self.settings.serial.port.trim().to_string();
        if port.is_empty() {
            self.connection_status = "请选择串口".into();
            return;
        }
        self.ports = serial::list_ports();
        let (tx, rx) = channel();
        self.terminal_serial_tx = tx;
        self.terminal_serial_rx = rx;
        let parity = serial::ParityMode::from_label(&self.settings.serial.parity);
        match serial::open(
            &port,
            self.settings.serial.baud,
            self.settings.serial.data_bits,
            parity,
            self.settings.serial.stop_bits,
            self.terminal_serial_tx.clone(),
        ) {
            Ok(handle) => {
                self.terminal_serial_handle = Some(handle);
                self.terminal_connected = true;
                self.focus_terminal = 3;
                self.reset_terminal();
                self.connection_status = format!(
                    "{} @ {} {}{}{} 已打开",
                    port,
                    self.settings.serial.baud,
                    self.settings.serial.data_bits,
                    self.settings.serial.parity.chars().next().unwrap_or('N'),
                    self.settings.serial.stop_bits
                );
            }
            Err(error) => {
                self.terminal_connected = false;
                self.terminal_serial_handle = None;
                self.connection_status = error;
            }
        }
    }

    fn terminal_connect(&mut self) {
        match self.terminal_kind {
            TerminalKind::Ssh => self.ssh_connect(),
            TerminalKind::Serial => self.terminal_serial_connect(),
        }
    }

    fn terminal_disconnect(&mut self) {
        match self.terminal_kind {
            TerminalKind::Ssh => {
                if let Some(handle) = &self.ssh_handle {
                    handle.send(SshCommand::Disconnect);
                }
                self.ssh_handle = None;
                self.sftp_busy = None;
                self.sftp_progress = None;
            }
            TerminalKind::Serial => {
                if let Some(handle) = &self.terminal_serial_handle {
                    handle.send(SerialCommand::Close);
                }
                self.terminal_serial_handle = None;
            }
        }
        self.terminal_connected = false;
        self.connection_status = "已断开".into();
    }

    fn terminal_send_raw(&self, data: Vec<u8>) {
        match self.terminal_kind {
            TerminalKind::Ssh => {
                if let Some(handle) = &self.ssh_handle {
                    handle.send(SshCommand::Write(data));
                }
            }
            TerminalKind::Serial => {
                if let Some(handle) = &self.terminal_serial_handle {
                    handle.send(SerialCommand::Write(data));
                }
            }
        }
    }

    fn terminal_connection_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            let mode_locked = self.terminal_connected
                || self.ssh_handle.is_some()
                || self.terminal_serial_handle.is_some();
            ui.add_enabled_ui(!mode_locked, |ui| {
                ui.selectable_value(&mut self.terminal_kind, TerminalKind::Ssh, "SSH");
                ui.selectable_value(&mut self.terminal_kind, TerminalKind::Serial, "串口");
            });
            ui.separator();
            ui.add_enabled_ui(!self.terminal_connected, |ui| match self.terminal_kind {
                TerminalKind::Ssh => {
                    ui.label("主机");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.ssh.host)
                            .desired_width(120.0)
                            .hint_text("192.168.0.100"),
                    );
                    ui.label("端口");
                    ui.add(
                        egui::DragValue::new(&mut self.settings.ssh.port)
                            .range(1..=65535)
                            .speed(1.0),
                    );
                    ui.label("用户");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.ssh.username)
                            .desired_width(70.0),
                    );
                    ui.label("密码");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ssh_password)
                            .password(true)
                            .desired_width(70.0),
                    );
                }
                TerminalKind::Serial => {
                    ui.label("串口");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.serial.port)
                            .desired_width(130.0)
                            .hint_text("/dev/ttyUSB0"),
                    );
                    if ui.button("↻").on_hover_text("刷新串口列表").clicked() {
                        self.ports = serial::list_ports();
                    }
                    if !self.ports.is_empty() {
                        egui::ComboBox::from_id_salt("terminal_serial_port_pick")
                            .selected_text("选择")
                            .width(62.0)
                            .show_ui(ui, |ui| {
                                for port in self.ports.clone() {
                                    ui.selectable_value(
                                        &mut self.settings.serial.port,
                                        port.clone(),
                                        port,
                                    );
                                }
                            });
                    }
                    ui.label("波特率");
                    ui.add(
                        egui::DragValue::new(&mut self.settings.serial.baud)
                            .range(300..=4_000_000)
                            .speed(100.0),
                    );
                    ui.label("数据位");
                    egui::ComboBox::from_id_salt("terminal_serial_bits")
                        .selected_text(self.settings.serial.data_bits.to_string())
                        .show_ui(ui, |ui| {
                            for bits in [5u8, 6, 7, 8] {
                                ui.selectable_value(
                                    &mut self.settings.serial.data_bits,
                                    bits,
                                    bits.to_string(),
                                );
                            }
                        });
                    ui.label("校验");
                    egui::ComboBox::from_id_salt("terminal_serial_parity")
                        .selected_text(self.settings.serial.parity.clone())
                        .show_ui(ui, |ui| {
                            for value in ["None", "Odd", "Even"] {
                                ui.selectable_value(
                                    &mut self.settings.serial.parity,
                                    value.to_string(),
                                    value,
                                );
                            }
                        });
                    ui.label("停止位");
                    egui::ComboBox::from_id_salt("terminal_serial_stop")
                        .selected_text(self.settings.serial.stop_bits.to_string())
                        .show_ui(ui, |ui| {
                            for value in [1u8, 2] {
                                ui.selectable_value(
                                    &mut self.settings.serial.stop_bits,
                                    value,
                                    value.to_string(),
                                );
                            }
                        });
                }
            });
            if self.terminal_connected {
                if ui.button("断开").clicked() {
                    self.terminal_disconnect();
                }
            } else if ui
                .button(if self.terminal_kind == TerminalKind::Ssh {
                    "连接"
                } else {
                    "打开串口"
                })
                .clicked()
            {
                self.terminal_connect();
            }
            if self.terminal_kind == TerminalKind::Ssh {
                ui.separator();
                ui.checkbox(&mut self.settings.ssh.show_sftp, "文件管理器");
            }
            let color = if self.terminal_connected {
                Color32::from_rgb(120, 200, 120)
            } else if self.connection_status.contains("失败")
                || self.connection_status.contains("超时")
                || self.connection_status.contains("打开")
            {
                Color32::from_rgb(230, 120, 120)
            } else {
                Color32::from_gray(160)
            };
            ui.colored_label(color, &self.connection_status);
        });
        ui.add_space(3.0);
    }

    fn terminal_ui(&mut self, ui: &mut egui::Ui) {
        let term_id = Id::new("ssh_terminal_area");
        let mut area = ui.available_rect_before_wrap();
        area.min.y += 2.0;
        area.max.y -= 22.0;
        let response = ui.interact(area, term_id, Sense::click_and_drag());
        if response.clicked() || response.dragged() {
            ui.memory_mut(|m| m.request_focus(term_id));
            self.focus_terminal = 0;
        }
        if self.focus_terminal > 0 {
            ui.memory_mut(|m| m.request_focus(term_id));
            self.focus_terminal = self.focus_terminal.saturating_sub(1);
        }

        // While connected the terminal owns editing/navigation keys; egui
        // must not turn Tab, arrows or Escape into focus changes.
        let focus_filter = if self.terminal_connected {
            TERM_EVENT_FILTER
        } else {
            egui::EventFilter::default()
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(term_id, focus_filter));
        self.terminal_focus = ui.memory(|m| m.has_focus(term_id));

        let char_w = ui
            .painter()
            .layout_no_wrap(
                "M".to_string(),
                FontId::monospace(TERM_FONT_SIZE),
                Color32::WHITE,
            )
            .size()
            .x
            .max(6.0);
        let line_h = TERM_FONT_SIZE + 4.0;
        let cols = ((area.width() - 16.0) / char_w).floor().clamp(20.0, 400.0) as u16;
        let rows = ((area.height() - 12.0) / line_h).floor().clamp(5.0, 200.0) as u16;

        if self.terminal_focus {
            let (cursor_row, cursor_col) = self.term.screen().cursor_position();
            let cursor = pos2(
                area.left() + 8.0 + cursor_col as f32 * char_w,
                area.top() + 4.0 + cursor_row as f32 * line_h,
            );
            ui.ctx().output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    rect: Rect::from_min_size(cursor, vec2(char_w, line_h)),
                    cursor_rect: Rect::from_min_size(cursor, vec2(1.0, line_h)),
                });
            });
        }
        let size = (cols, rows);
        if size != self.last_term_size {
            self.last_term_size = size;
            self.term.set_size(rows, cols);
            self.term.set_scrollback(0);
            self.term_scrollback = 0;
            if self.terminal_connected && self.terminal_kind == TerminalKind::Ssh {
                self.send_terminal_resize(cols, rows);
            }
        }

        if response.hovered() {
            let scroll = ui.input(|i| i.raw_scroll_delta.y);
            if scroll.abs() >= 0.1 {
                self.term_scroll_accum += scroll;
                let lines = (self.term_scroll_accum.abs() / line_h) as usize;
                if lines > 0 {
                    let direction = self.term_scroll_accum.signum();
                    self.term_scroll_accum -= direction * lines as f32 * line_h;
                    self.scroll_terminal(lines, direction > 0.0);
                }
            }
        }

        self.draw_terminal_grid(ui, area, char_w, line_h, cols, rows);

        ui.horizontal(|ui| {
            ui.small(
                RichText::new("Tab/方向键/Ctrl 直达远端 · Ctrl+Shift+C/V 复制粘贴 · 滚轮回看")
                    .color(Color32::from_gray(110)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = if self.terminal_connected && self.terminal_kind == TerminalKind::Ssh {
                    format!("{cols}×{rows} · xterm-256color")
                } else if self.terminal_connected {
                    format!("{} baud · {cols}×{rows}", self.settings.serial.baud)
                } else {
                    "未连接".into()
                };
                let color = if self.terminal_connected {
                    Color32::from_rgb(120, 200, 120)
                } else {
                    Color32::from_gray(140)
                };
                ui.small(RichText::new(hint).color(color));
            });
        });
    }

    fn reset_terminal(&mut self) {
        let (cols, rows) = if self.last_term_size == (0, 0) {
            (TERM_COLS, TERM_ROWS)
        } else {
            self.last_term_size
        };
        self.term = vt100::Parser::new(rows, cols, TERM_SCROLLBACK);
        self.term_scrollback = 0;
        self.term_scroll_accum = 0.0;
    }

    fn send_terminal_resize(&self, cols: u16, rows: u16) {
        if let Some(handle) = &self.ssh_handle {
            handle.send(SshCommand::Resize {
                cols: u32::from(cols),
                rows: u32::from(rows),
            });
        }
    }

    fn draw_terminal_grid(
        &mut self,
        ui: &mut egui::Ui,
        grid_rect: Rect,
        char_w: f32,
        line_h: f32,
        cols: u16,
        rows: u16,
    ) {
        let (rect, _) = ui.allocate_exact_size(grid_rect.size(), Sense::hover());
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 0.0, TERM_BG);
        let origin = pos2(rect.left() + 8.0, rect.top() + 4.0);
        let font = FontId::monospace(TERM_FONT_SIZE);
        let screen = self.term.screen();
        let (cursor_row, cursor_col) = screen.cursor_position();
        let cursor_visible = self.terminal_connected
            && self.term_scrollback == 0
            && !screen.hide_cursor()
            && cursor_row < rows
            && cursor_col < cols;
        let cursor_blink = (ui.ctx().input(|i| i.time) * 2.0) as i64 % 2 == 0;

        for row in 0..rows {
            let y = origin.y + row as f32 * line_h;
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let x = origin.x + col as f32 * char_w;
                let width = if cell.is_wide() { 2.0 } else { 1.0 } * char_w;
                let fg = vt_color(cell.fgcolor(), TERM_FG);
                let bg = vt_color(cell.bgcolor(), TERM_BG);
                let (mut fg, mut bg) = if cell.inverse() { (bg, fg) } else { (fg, bg) };
                let is_cursor = cursor_visible && row == cursor_row && col == cursor_col;
                if is_cursor && self.terminal_focus && cursor_blink {
                    std::mem::swap(&mut fg, &mut bg);
                    if bg == TERM_BG {
                        bg = Color32::from_rgb(190, 215, 245);
                        fg = TERM_BG;
                    }
                } else if is_cursor && self.terminal_focus {
                    // Keep an outline during the off phase of the blink.
                    painter.rect_stroke(
                        Rect::from_min_size(pos2(x, y + 1.0), vec2(width, line_h - 2.0)),
                        0.0,
                        egui::Stroke::new(1.0, Color32::from_rgb(190, 215, 245)),
                        egui::StrokeKind::Inside,
                    );
                }
                if bg != TERM_BG {
                    painter.rect_filled(
                        Rect::from_min_size(pos2(x, y), vec2(width, line_h)),
                        0.0,
                        bg,
                    );
                }
                let ch = cell.contents();
                if !ch.is_empty() && ch != " " {
                    let color = if cell.bold() {
                        Color32::from_rgb(
                            fg.r().saturating_add(25),
                            fg.g().saturating_add(25),
                            fg.b().saturating_add(25),
                        )
                    } else {
                        fg
                    };
                    painter.text(
                        pos2(x, y + 1.0),
                        egui::Align2::LEFT_TOP,
                        ch,
                        font.clone(),
                        color,
                    );
                }
                if cell.underline() {
                    painter.line_segment(
                        [pos2(x, y + line_h - 2.0), pos2(x + width, y + line_h - 2.0)],
                        egui::Stroke::new(1.0, fg),
                    );
                }
            }
        }
    }

    fn capture_terminal_input(
        &mut self,
        ctx: &egui::Context,
        modifiers: egui::Modifiers,
        events: &mut Vec<egui::Event>,
    ) {
        if !self.terminal_connected {
            return;
        }
        let application_cursor = self.term.screen().application_cursor();
        let mut output = Vec::with_capacity(events.len());
        for event in events.drain(..) {
            match event {
                egui::Event::Text(text) => {
                    // Alt+letter is emitted both as text and as a key event. Let
                    // the key mapper produce the ESC prefix exactly once.
                    if !text.is_empty() && !modifiers.alt && !modifiers.ctrl && !modifiers.command {
                        self.terminal_send_raw(text.into_bytes());
                        self.reset_scrollback();
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    if !text.is_empty() {
                        self.terminal_send_raw(text.into_bytes());
                        self.reset_scrollback();
                    }
                }
                egui::Event::Ime(_) => {}
                egui::Event::Paste(text) => {
                    let native_paste = modifiers.shift || (modifiers.mac_cmd && !modifiers.ctrl);
                    if native_paste {
                        self.paste_remote(text);
                    } else {
                        // Ctrl+V must remain a terminal control key;
                        // Ctrl+Shift+V is the paste shortcut on Linux.
                        self.terminal_send_raw(vec![22]);
                    }
                }
                egui::Event::Copy => {
                    let native_copy = modifiers.shift || (modifiers.mac_cmd && !modifiers.ctrl);
                    if native_copy {
                        self.copy_screen(ctx);
                    } else {
                        self.terminal_send_raw(vec![3]);
                        self.reset_scrollback();
                    }
                }
                egui::Event::Cut => {
                    self.terminal_send_raw(vec![24]);
                    self.reset_scrollback();
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if modifiers.ctrl && modifiers.shift && key == Key::C {
                        self.copy_screen(ctx);
                    } else if modifiers.ctrl && modifiers.shift && key == Key::V {
                        // The backend emits Event::Paste when clipboard text is
                        // available. Never fall through to Ctrl+V here.
                    } else if modifiers.shift
                        && !modifiers.ctrl
                        && !modifiers.alt
                        && matches!(key, Key::PageUp | Key::PageDown)
                    {
                        let rows = self.last_term_size.1.max(1) as usize / 2;
                        self.scroll_terminal(rows, key == Key::PageUp);
                    } else if let Some(bytes) = key_sequence(key, modifiers, application_cursor) {
                        self.terminal_send_raw(bytes);
                        self.reset_scrollback();
                    }
                }
                egui::Event::Key { .. } => {}
                _ => output.push(event),
            }
        }
        *events = output;
    }

    fn scroll_terminal(&mut self, lines: usize, up: bool) {
        if lines == 0 || self.term.screen().alternate_screen() {
            return;
        }
        let next = if up {
            self.term_scrollback.saturating_add(lines)
        } else {
            self.term_scrollback.saturating_sub(lines)
        };
        // `vt100` clamps this to the number of rows actually retained in its
        // scrollback buffer, including when the current offset is zero.
        self.term.set_scrollback(next);
        self.term_scrollback = self.term.screen().scrollback();
    }

    fn reset_scrollback(&mut self) {
        if self.term_scrollback != 0 {
            self.term_scrollback = 0;
            self.term.set_scrollback(0);
        }
    }

    fn paste_remote(&self, text: String) {
        if text.is_empty() {
            return;
        }
        // Clipboard managers commonly include a final newline. Pasting it into
        // a shell would immediately execute the command; users expect to review
        // the pasted command first and press Enter themselves.
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            return;
        }
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.term.screen().bracketed_paste() {
            let mut bytes = b"\x1b[200~".to_vec();
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            self.terminal_send_raw(bytes);
        } else {
            self.terminal_send_raw(text.into_bytes());
        }
    }

    fn copy_screen(&self, ctx: &egui::Context) {
        let screen = self.term.screen();
        let (rows, cols) = screen.size();
        let mut text = String::new();
        for row in 0..rows {
            let mut line = String::new();
            for col in 0..cols {
                if let Some(cell) = screen.cell(row, col) {
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let contents = cell.contents();
                    if contents.is_empty() {
                        line.push(' ');
                    } else {
                        line.push_str(&contents);
                    }
                }
            }
            let trimmed = line.trim_end();
            if !trimmed.is_empty() || row + 1 < rows {
                text.push_str(trimmed);
                text.push('\n');
            }
        }
        if !text.trim().is_empty() {
            ctx.copy_text(text);
        }
    }

    // ---------------- SFTP ----------------

    fn sftp_send(&mut self, request: SftpRequest) {
        if let Some(handle) = &self.ssh_handle {
            handle.send(SshCommand::Sftp(request));
        } else {
            self.sftp_error = Some("请先连接 SSH".into());
        }
    }

    fn request_list(&mut self, path: String) {
        if !self.terminal_connected {
            self.sftp_error = Some("请先连接 SSH".into());
            return;
        }
        let id = self.next_id();
        self.sftp_busy = Some(id);
        self.sftp_error = None;
        self.sftp_send(SftpRequest::List {
            id,
            path: path.clone(),
        });
    }

    fn files_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading("文件");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("⟳").on_hover_text("刷新").clicked() {
                    self.request_list(self.sftp_path.clone());
                }
                if ui.button("⬆").on_hover_text("上级目录").clicked()
                    && let Some(parent) = ssh::parent_of(&self.sftp_path)
                {
                    self.request_list(parent);
                }
            });
        });

        let mut go = false;
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.sftp_path)
                    .desired_width(f32::INFINITY)
                    .hint_text("/root"),
            );
            if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                go = true;
            }
        });
        if go {
            self.request_list(self.sftp_path.clone());
        }

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.sftp_filter)
                    .desired_width(120.0)
                    .hint_text("筛选名称"),
            );
            let overwrite = ui.checkbox(&mut self.overwrite, "覆盖");
            overwrite.on_hover_text("勾选后允许覆盖已存在的文件");
        });

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.upload_path)
                    .desired_width(140.0)
                    .hint_text("本地文件路径"),
            );
            if ui.button("上传").clicked() {
                self.upload_file();
            }
        });
        ui.small(
            RichText::new(format!("下载目录: {}", self.local_dir)).color(Color32::from_gray(110)),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.mkdir_name)
                    .desired_width(140.0)
                    .hint_text("新目录名"),
            );
            if ui.button("新建目录").clicked() {
                self.create_dir();
            }
        });

        if let Some(error) = &self.sftp_error {
            ui.colored_label(Color32::from_rgb(235, 120, 120), error);
        }
        if let Some((transferred, total)) = self.sftp_progress {
            let ratio = if total > 0 {
                transferred as f32 / total as f32
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(ratio).text(format!(
                "{} / {}",
                format_size(transferred),
                format_size(total)
            )));
        } else if !self.sftp_message.is_empty() {
            ui.small(RichText::new(&self.sftp_message).color(Color32::from_gray(150)));
        }
        if self.sftp_busy.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small("正在加载…");
            });
        }
        ui.separator();

        let filter = self.sftp_filter.trim().to_lowercase();
        let entries: Vec<RemoteEntry> = self
            .sftp_entries
            .iter()
            .filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter))
            .cloned()
            .collect();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if entries.is_empty() && self.sftp_busy.is_none() {
                    ui.colored_label(Color32::from_gray(120), "目录为空");
                }
                for (index, entry) in entries.iter().enumerate() {
                    let selected = self.sftp_selected == Some(index);
                    let icon = if entry.is_dir { "📁" } else { "📄" };
                    let label = format!(
                        "{icon} {:<18} {:>7}  {}",
                        truncate_chars(&entry.name, 18),
                        if entry.is_dir {
                            "<DIR>".to_string()
                        } else {
                            format_size(entry.size)
                        },
                        format_time(entry.modified)
                    );
                    let response = ui.add_sized(
                        [ui.available_width(), 20.0],
                        egui::Button::new(RichText::new(label).monospace().size(11.5).color(
                            if entry.is_dir {
                                Color32::from_rgb(150, 200, 255)
                            } else {
                                Color32::from_rgb(210, 218, 228)
                            },
                        ))
                        .selected(selected),
                    );
                    if response.clicked() {
                        self.sftp_selected = Some(index);
                    }
                    if response.double_clicked() {
                        if entry.is_dir {
                            self.request_list(entry.path.clone());
                        } else {
                            self.download_file(entry);
                        }
                    }
                    response.context_menu(|ui| {
                        if entry.is_dir {
                            if ui.button("进入目录").clicked() {
                                self.request_list(entry.path.clone());
                                ui.close();
                            }
                        } else if ui.button("下载").clicked() {
                            self.download_file(entry);
                            ui.close();
                        }
                        if ui.button("删除").clicked() {
                            self.pending_delete = Some(entry.clone());
                            ui.close();
                        }
                    });
                }
            });
    }

    fn upload_file(&mut self) {
        let local = self.upload_path.trim().to_string();
        if local.is_empty() {
            self.sftp_error = Some("请填写本地文件路径".into());
            return;
        }
        let name = local
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("upload.bin")
            .to_string();
        if !self.overwrite && self.sftp_entries.iter().any(|entry| entry.name == name) {
            self.sftp_error = Some(format!("远端已存在 {name}，请勾选“覆盖”后再上传"));
            return;
        }
        let remote = ssh::join_remote(&self.sftp_path, &name);
        let id = self.next_id();
        self.sftp_busy = Some(id);
        self.sftp_error = None;
        self.sftp_message = format!("正在上传 {name} …");
        self.sftp_send(SftpRequest::Upload { id, local, remote });
    }

    fn download_file(&mut self, entry: &RemoteEntry) {
        let local = std::path::Path::new(&self.local_dir).join(&entry.name);
        if !self.overwrite && local.exists() {
            self.sftp_error = Some(format!(
                "本地已存在 {}，请勾选“覆盖”后再下载",
                local.display()
            ));
            return;
        }
        let id = self.next_id();
        self.sftp_busy = Some(id);
        self.sftp_error = None;
        self.sftp_message = format!("正在下载 {} …", entry.name);
        self.sftp_send(SftpRequest::Download {
            id,
            remote: entry.path.clone(),
            local: local.to_string_lossy().into_owned(),
        });
    }

    fn create_dir(&mut self) {
        let name = self.mkdir_name.trim().to_string();
        if name.is_empty() {
            self.sftp_error = Some("请填写目录名".into());
            return;
        }
        let path = ssh::join_remote(&self.sftp_path, &name);
        let id = self.next_id();
        self.sftp_busy = Some(id);
        self.sftp_error = None;
        self.sftp_send(SftpRequest::Mkdir { id, path });
        self.mkdir_name.clear();
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(entry) = self.pending_delete.clone() else {
            return;
        };
        let mut open = true;
        egui::Window::new("确认删除")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!("确定删除 {} 吗？", entry.path));
                if entry.is_dir {
                    ui.colored_label(Color32::from_rgb(230, 160, 120), "目录必须为空才能删除。");
                }
                ui.horizontal(|ui| {
                    if ui.button("删除").clicked() {
                        let id = self.next_id();
                        self.sftp_busy = Some(id);
                        self.sftp_send(SftpRequest::Delete {
                            id,
                            path: entry.path.clone(),
                            is_dir: entry.is_dir,
                        });
                        self.pending_delete = None;
                    }
                    if ui.button("取消").clicked() {
                        self.pending_delete = None;
                    }
                });
            });
        if !open {
            self.pending_delete = None;
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let terminal_focused = ctx.memory(|m| m.has_focus(Id::new("ssh_terminal_area")));
        if self.tab == Tab::Ssh && terminal_focused && self.terminal_connected {
            self.capture_terminal_input(ctx, raw_input.modifiers, &mut raw_input.events);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_serial();
        self.poll_terminal_serial();
        self.poll_ssh();

        if self.last_save.elapsed() > Duration::from_secs(5) {
            self.last_save = std::time::Instant::now();
            config::save(&self.settings);
        }

        egui::TopBottomPanel::top("tab_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("SSCOM-RS");
                ui.separator();
                if ui
                    .selectable_label(self.tab == Tab::Serial, "串口助手")
                    .clicked()
                {
                    self.tab = Tab::Serial;
                }
                if ui
                    .selectable_label(self.tab == Tab::Ssh, "SSH/串口")
                    .clicked()
                {
                    self.tab = Tab::Ssh;
                    self.focus_terminal = 3;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.small(format!("v{}", env!("CARGO_PKG_VERSION")));
                });
            });
        });

        match self.tab {
            Tab::Serial => {
                egui::SidePanel::left("serial_config")
                    .resizable(true)
                    .default_width(250.0)
                    .show(ctx, |ui| self.serial_config_ui(ui));
                egui::TopBottomPanel::bottom("serial_send")
                    .resizable(true)
                    .default_height(150.0)
                    .show(ctx, |ui| self.serial_send_ui(ui));
                egui::CentralPanel::default().show(ctx, |ui| self.serial_receive_ui(ui));
            }
            Tab::Ssh => {
                egui::TopBottomPanel::top("ssh_connection")
                    .show(ctx, |ui| self.terminal_connection_bar(ui));
                if self.terminal_kind == TerminalKind::Ssh && self.settings.ssh.show_sftp {
                    egui::SidePanel::right("ssh_files")
                        .resizable(true)
                        .default_width(self.settings.ssh.sftp_width)
                        .width_range(300.0..=620.0)
                        .show(ctx, |ui| self.files_panel(ui));
                }
                egui::CentralPanel::default().show(ctx, |ui| self.terminal_ui(ui));
            }
        }

        self.delete_dialog(ctx);
        ctx.request_repaint_after(Duration::from_millis(120));
    }
}

impl Drop for App {
    fn drop(&mut self) {
        config::save(&self.settings);
    }
}

// ---------------- 工具函数 ----------------

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/opentype/noto-cjk-otf/NotoSansCJKsc-Regular.otf",
        "/usr/share/fonts/opentype/noto-cjk-otf/NotoSansCJKjp-Regular.otf",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk".to_string(), egui::FontData::from_owned(bytes).into());
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("cjk".to_string());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn floor_char_boundary(s: &str, mut index: usize) -> usize {
    if index >= s.len() {
        return s.len();
    }
    while !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn append_hex(output: &mut String, data: &[u8]) {
    for (index, byte) in data.iter().enumerate() {
        if index % 16 == 0 && !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&format!("{byte:02X} "));
    }
    if !data.is_empty() {
        output.push('\n');
    }
}

fn vt_color(color: vt100::Color, default: Color32) -> Color32 {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Idx(index) => ansi256_color(index),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn ansi256_color(index: u8) -> Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 0, 0),
        (0, 205, 0),
        (205, 205, 0),
        (0, 0, 238),
        (205, 0, 205),
        (0, 205, 205),
        (229, 229, 229),
        (127, 127, 127),
        (255, 0, 0),
        (0, 255, 0),
        (255, 255, 0),
        (92, 92, 255),
        (255, 0, 255),
        (0, 255, 255),
        (255, 255, 255),
    ];
    if let Some((r, g, b)) = BASE.get(index as usize) {
        return Color32::from_rgb(*r, *g, *b);
    }
    if (16..=231).contains(&index) {
        let n = index - 16;
        let levels = [0u8, 95, 135, 175, 215, 255];
        let r = levels[(n / 36) as usize];
        let g = levels[((n / 6) % 6) as usize];
        let b = levels[(n % 6) as usize];
        return Color32::from_rgb(r, g, b);
    }
    let gray = 8 + (index.saturating_sub(232)) * 10;
    Color32::from_rgb(gray, gray, gray)
}

fn key_sequence(key: Key, modifiers: egui::Modifiers, application_cursor: bool) -> Option<Vec<u8>> {
    let alt = modifiers.alt;
    let ctrl = modifiers.ctrl;
    let shift = modifiers.shift;

    // Ctrl+letter is the classic C0 control byte. Ctrl+Shift+letter is mostly
    // the same byte in a terminal; reserved clipboard chords are handled first.
    if ctrl {
        let code = match key {
            Key::A => Some(1),
            Key::B => Some(2),
            Key::C => Some(3),
            Key::D => Some(4),
            Key::E => Some(5),
            Key::F => Some(6),
            Key::G => Some(7),
            Key::H => Some(8),
            Key::I | Key::Tab => Some(9),
            Key::J => Some(10),
            Key::K => Some(11),
            Key::L => Some(12),
            Key::M | Key::Enter => Some(13),
            Key::N => Some(14),
            Key::O => Some(15),
            Key::P => Some(16),
            Key::Q => Some(17),
            Key::R => Some(18),
            Key::S => Some(19),
            Key::T => Some(20),
            Key::U => Some(21),
            Key::V => Some(22),
            Key::W => Some(23),
            Key::X => Some(24),
            Key::Y => Some(25),
            Key::Z => Some(26),
            Key::Space => Some(0),
            Key::OpenBracket => Some(27),
            Key::Backslash => Some(28),
            Key::CloseBracket => Some(29),
            _ => None,
        };
        if let Some(code) = code {
            // Ctrl+Alt+letter is commonly ESC then the control byte.
            return Some(if alt { vec![0x1b, code] } else { vec![code] });
        }
    }

    // Alt+printable key: prefix the UTF-8 character with ESC. egui's Text event
    // is suppressed whenever Alt is held, so this is the only sender.
    if alt
        && !ctrl
        && let Some(ch) = key_char(key, shift)
    {
        let mut bytes = vec![0x1b];
        bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
        return Some(bytes);
    }

    let modifier = 1 + usize::from(shift) + 2 * usize::from(alt) + 4 * usize::from(ctrl);
    let modify = |base: &str| -> Vec<u8> {
        if modifier == 1 {
            base.as_bytes().to_vec()
        } else if let Some((prefix, final_byte)) = base.strip_prefix("\x1b[").and_then(|rest| {
            rest.chars()
                .last()
                .map(|c| (&rest[..rest.len() - c.len_utf8()], c))
        }) {
            let prefix = if prefix.is_empty() { "1" } else { prefix };
            format!("\x1b[{prefix};{modifier}{final_byte}").into_bytes()
        } else {
            // SS3 sequences (F1-F4, application cursor) use the same modifier
            // convention but with CSI instead of SS3.
            format!("\x1b[1;{modifier}{}", &base[base.len() - 1..]).into_bytes()
        }
    };

    let seq: Vec<u8> = match key {
        Key::Enter => b"\r".to_vec(),
        Key::Backspace => {
            if ctrl {
                vec![8]
            } else if alt {
                b"\x1b\x7f".to_vec()
            } else {
                b"\x7f".to_vec()
            }
        }
        Key::Tab if shift && !ctrl && !alt => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Escape => b"\x1b".to_vec(),
        Key::ArrowUp => {
            if ctrl || alt || shift {
                modify("\x1b[A")
            } else if application_cursor {
                b"\x1bOA".to_vec()
            } else {
                b"\x1b[A".to_vec()
            }
        }
        Key::ArrowDown => {
            if ctrl || alt || shift {
                modify("\x1b[B")
            } else if application_cursor {
                b"\x1bOB".to_vec()
            } else {
                b"\x1b[B".to_vec()
            }
        }
        Key::ArrowRight => {
            if ctrl || alt || shift {
                modify("\x1b[C")
            } else if application_cursor {
                b"\x1bOC".to_vec()
            } else {
                b"\x1b[C".to_vec()
            }
        }
        Key::ArrowLeft => {
            if ctrl || alt || shift {
                modify("\x1b[D")
            } else if application_cursor {
                b"\x1bOD".to_vec()
            } else {
                b"\x1b[D".to_vec()
            }
        }
        Key::Home => {
            if ctrl || alt || shift {
                modify("\x1b[H")
            } else {
                b"\x1b[H".to_vec()
            }
        }
        Key::End => {
            if ctrl || alt || shift {
                modify("\x1b[F")
            } else {
                b"\x1b[F".to_vec()
            }
        }
        Key::Delete => modify("\x1b[3~"),
        Key::Insert => modify("\x1b[2~"),
        Key::PageUp => modify("\x1b[5~"),
        Key::PageDown => modify("\x1b[6~"),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => modify("\x1b[15~"),
        Key::F6 => modify("\x1b[17~"),
        Key::F7 => modify("\x1b[18~"),
        Key::F8 => modify("\x1b[19~"),
        Key::F9 => modify("\x1b[20~"),
        Key::F10 => modify("\x1b[21~"),
        Key::F11 => modify("\x1b[23~"),
        Key::F12 => modify("\x1b[24~"),
        _ => return None,
    };
    Some(seq)
}

fn key_char(key: Key, shift: bool) -> Option<char> {
    let ch = match key {
        Key::A => 'a',
        Key::B => 'b',
        Key::C => 'c',
        Key::D => 'd',
        Key::E => 'e',
        Key::F => 'f',
        Key::G => 'g',
        Key::H => 'h',
        Key::I => 'i',
        Key::J => 'j',
        Key::K => 'k',
        Key::L => 'l',
        Key::M => 'm',
        Key::N => 'n',
        Key::O => 'o',
        Key::P => 'p',
        Key::Q => 'q',
        Key::R => 'r',
        Key::S => 's',
        Key::T => 't',
        Key::U => 'u',
        Key::V => 'v',
        Key::W => 'w',
        Key::X => 'x',
        Key::Y => 'y',
        Key::Z => 'z',
        Key::Num0 => '0',
        Key::Num1 => '1',
        Key::Num2 => '2',
        Key::Num3 => '3',
        Key::Num4 => '4',
        Key::Num5 => '5',
        Key::Num6 => '6',
        Key::Num7 => '7',
        Key::Num8 => '8',
        Key::Num9 => '9',
        Key::Space => ' ',
        Key::Minus => '-',
        Key::Equals => '=',
        Key::OpenBracket => '[',
        Key::CloseBracket => ']',
        Key::Backslash => '\\',
        Key::Semicolon => ';',
        Key::Quote => '\'',
        Key::Backtick => '`',
        Key::Comma => ',',
        Key::Period => '.',
        Key::Slash => '/',
        _ => return None,
    };
    Some(if shift { ch.to_ascii_uppercase() } else { ch })
}

fn format_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_time(seconds: i64) -> String {
    if seconds <= 0 {
        return "-".into();
    }
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "-".into())
}

fn truncate_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut result: String = text.chars().take(max.saturating_sub(1)).collect();
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_control_keys_match_xterm() {
        assert_eq!(
            key_sequence(Key::C, egui::Modifiers::CTRL, false),
            Some(vec![3])
        );
        assert_eq!(
            key_sequence(Key::D, egui::Modifiers::CTRL, false),
            Some(vec![4])
        );
        assert_eq!(
            key_sequence(Key::Tab, egui::Modifiers::NONE, false),
            Some(vec![9])
        );
        assert_eq!(
            key_sequence(Key::Tab, egui::Modifiers::SHIFT, false),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            key_sequence(Key::ArrowUp, egui::Modifiers::NONE, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_sequence(Key::ArrowUp, egui::Modifiers::NONE, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_sequence(Key::ArrowRight, egui::Modifiers::CTRL, false),
            Some(b"\x1b[1;5C".to_vec())
        );
        assert_eq!(
            key_sequence(Key::A, egui::Modifiers::ALT, false),
            Some(b"\x1ba".to_vec())
        );
    }

    #[test]
    fn vt100_handles_output_in_fragments() {
        let mut parser = vt100::Parser::new(24, 80, 100);
        parser.process(b"\x1b[31mhello ");
        parser.process(b"world\x1b[0m\r\nsecond line");
        assert!(parser.screen().contents().contains("hello world"));
        assert!(parser.screen().contents().contains("second line"));
    }
}
