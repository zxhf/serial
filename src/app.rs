use crate::config::Settings;
use crate::serial::{self, PortInfo, SerialConnection};
use crate::ssh::{
    RemoteEntry, SftpEvent, SftpRequest, SshCommand, SshEvent, SshHandle, remote_join,
};
use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_DISPLAY: usize = 400_000;
const MAX_TERMINAL: usize = 800_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Serial,
    Terminal,
    Files,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SftpOp {
    List,
    Upload,
    Download,
}

pub struct App {
    settings: Settings,
    tab: MainTab,

    ports: Vec<PortInfo>,
    connection: Option<SerialConnection>,
    serial_error: String,
    serial_status: String,
    rx_text: String,
    rx_hex: String,
    hex_column: usize,
    hex_offset: u64,
    rx_line_start: bool,
    show_hex: bool,
    show_timestamp: bool,
    send_text: String,
    send_hex: bool,
    send_newline: usize,
    quick: [String; 4],
    rx_count: u64,
    tx_count: u64,

    ssh: Option<SshHandle>,
    ssh_connecting: bool,
    ssh_status: String,
    ssh_error: String,
    password: String,
    terminal_output: String,
    terminal_pending: Vec<u8>,
    terminal_filter: bool,
    term_input: String,
    history: Vec<String>,
    hist_index: Option<usize>,
    hist_draft: String,

    sftp_path: String,
    sftp_entries: Vec<RemoteEntry>,
    sftp_selected: Option<usize>,
    sftp_busy: bool,
    sftp_message: String,
    sftp_error: String,
    overwrite: bool,
    upload_path: String,
    transfer: Option<(String, u64, u64)>,
    next_id: u64,
    ops: HashMap<u64, SftpOp>,
    sftp_loaded: bool,

    last_save: Instant,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        let settings = Settings::load();
        let ports = serial::list_ports();
        let mut selected_port = settings.serial.port.clone();
        if selected_port.is_empty()
            && let Some(first) = ports.first()
        {
            selected_port = first.name.clone();
        }
        let mut app = Self {
            settings,
            tab: MainTab::Serial,
            ports,
            connection: None,
            serial_error: String::new(),
            serial_status: "未连接".into(),
            rx_text: String::new(),
            rx_hex: String::new(),
            hex_column: 0,
            hex_offset: 0,
            rx_line_start: true,
            show_hex: false,
            show_timestamp: false,
            send_text: String::new(),
            send_hex: false,
            send_newline: 0,
            quick: Default::default(),
            rx_count: 0,
            tx_count: 0,
            ssh: None,
            ssh_connecting: false,
            ssh_status: "未连接".into(),
            ssh_error: String::new(),
            password: "root".into(),
            terminal_output: String::new(),
            terminal_pending: Vec::new(),
            terminal_filter: true,
            term_input: String::new(),
            history: Vec::new(),
            hist_index: None,
            hist_draft: String::new(),
            sftp_path: ".".into(),
            sftp_entries: Vec::new(),
            sftp_selected: None,
            sftp_busy: false,
            sftp_message: String::new(),
            sftp_error: String::new(),
            overwrite: false,
            upload_path: String::new(),
            transfer: None,
            next_id: 0,
            ops: HashMap::new(),
            sftp_loaded: false,
            last_save: Instant::now(),
        };
        app.settings.serial.port = selected_port;
        app.settings.download_dir = if app.settings.download_dir.trim().is_empty() {
            "downloads".into()
        } else {
            app.settings.download_dir.clone()
        };
        app
    }

    fn save_settings(&mut self) {
        self.settings.save();
        self.last_save = Instant::now();
    }

    fn poll_serial(&mut self) {
        let mut received: Vec<u8> = Vec::new();
        let mut failure = None;
        if let Some(connection) = self.connection.as_mut() {
            match connection.read_available(&mut received) {
                Ok(()) => {}
                Err(err) => failure = Some(format!("读取串口失败：{err}")),
            }
        }
        if let Some(message) = failure {
            self.serial_error = message;
            self.connection = None;
            self.serial_status = "未连接（串口已断开）".into();
        }
        if !received.is_empty() {
            self.push_receive(&received);
        }
    }

    fn push_receive(&mut self, data: &[u8]) {
        self.rx_count += data.len() as u64;

        if self.show_timestamp && self.rx_line_start {
            let prefix = format!("[{}] ", now_hms());
            self.rx_text.push_str(&prefix);
        }

        self.rx_text.push_str(&decode_bytes(data));
        if let Some(last) = data.last() {
            self.rx_line_start = *last == b'\n';
        }
        trim_front(&mut self.rx_text, MAX_DISPLAY, false);

        for byte in data {
            if self.hex_column == 0 {
                self.rx_hex.push_str(&format!("{:08X}  ", self.hex_offset));
            }
            self.rx_hex.push_str(&format!("{byte:02X} "));
            self.hex_column += 1;
            self.hex_offset += 1;
            if self.hex_column == 16 {
                self.rx_hex.push('\n');
                self.hex_column = 0;
            }
        }
        trim_front(&mut self.rx_hex, MAX_DISPLAY, true);
    }

    fn open_serial(&mut self) {
        match SerialConnection::open(&self.settings.serial) {
            Ok(connection) => {
                self.connection = Some(connection);
                self.serial_error.clear();
                self.serial_status = format!(
                    "已连接 {} @ {}",
                    self.settings.serial.port, self.settings.serial.baud
                );
                self.save_settings();
            }
            Err(err) => {
                self.serial_error = format!("{err:#}");
                self.serial_status = "未连接".into();
            }
        }
    }

    fn close_serial(&mut self) {
        self.connection = None;
        self.serial_status = "未连接".into();
    }

    fn send_serial(&mut self, text: &str) {
        let mut bytes = if self.send_hex {
            match parse_hex(text) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.serial_error = err;
                    return;
                }
            }
        } else {
            text.as_bytes().to_vec()
        };
        match self.send_newline {
            1 => bytes.push(b'\n'),
            2 => bytes.extend_from_slice(b"\r\n"),
            3 => bytes.push(b'\r'),
            _ => {}
        }
        if bytes.is_empty() {
            return;
        }
        let result = match self.connection.as_mut() {
            Some(connection) => connection.write_all(&bytes),
            None => Err(anyhow::anyhow!("串口未打开")),
        };
        match result {
            Ok(()) => {
                self.tx_count += bytes.len() as u64;
                self.serial_error.clear();
            }
            Err(err) => self.serial_error = format!("发送失败：{err:#}"),
        }
    }

    fn poll_ssh(&mut self) {
        let mut events = Vec::new();
        if let Some(handle) = &self.ssh {
            while let Ok(event) = handle.events.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                SshEvent::Connected => {
                    self.ssh_connecting = false;
                    self.ssh_error.clear();
                    self.ssh_status = format!(
                        "已连接 {}@{}:{}",
                        self.settings.ssh.username,
                        self.settings.ssh.host,
                        self.settings.ssh.port
                    );
                    self.sftp_loaded = false;
                    self.sftp_entries.clear();
                    self.sftp_selected = None;
                }
                SshEvent::Received(data) => self.append_terminal(&data),
                SshEvent::Sftp(event) => self.handle_sftp_event(event),
                SshEvent::Closed(message) => {
                    let failed = self.ssh_connecting;
                    self.ssh = None;
                    self.ssh_connecting = false;
                    self.sftp_busy = false;
                    self.transfer = None;
                    self.ssh_status = "未连接".into();
                    self.sftp_entries.clear();
                    self.sftp_selected = None;
                    self.sftp_loaded = false;
                    if failed {
                        self.ssh_error = message;
                    } else {
                        self.terminal_output
                            .push_str(&format!("\n[连接已关闭] {message}\n"));
                    }
                }
            }
        }
    }

    fn append_terminal(&mut self, data: &[u8]) {
        self.terminal_pending.extend_from_slice(data);
        let decoded = match std::str::from_utf8(&self.terminal_pending) {
            Ok(text) => {
                let text = text.to_string();
                self.terminal_pending.clear();
                text
            }
            Err(err) if err.error_len().is_none() => {
                let valid = err.valid_up_to();
                let text = String::from_utf8_lossy(&self.terminal_pending[..valid]).into_owned();
                self.terminal_pending.drain(..valid);
                text
            }
            Err(_) => {
                let (text, _, _) = encoding_rs::GBK.decode(&self.terminal_pending);
                self.terminal_pending.clear();
                text.into_owned()
            }
        };

        let mut text = if self.terminal_filter {
            strip_ansi(&decoded)
        } else {
            decoded
        };
        text = text.replace("\r\n", "\n").replace('\r', "");
        self.terminal_output.push_str(&text);
        trim_front(&mut self.terminal_output, MAX_TERMINAL, false);
    }

    fn send_ssh_bytes(&mut self, bytes: Vec<u8>) {
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Write(bytes));
        }
    }

    fn send_terminal_line(&mut self) {
        let line = std::mem::take(&mut self.term_input);
        if !line.trim().is_empty()
            && self.history.last().map(|last| last != &line).unwrap_or(true)
        {
            self.history.push(line.clone());
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
        self.hist_index = None;
        self.hist_draft.clear();
        let mut bytes = line.into_bytes();
        bytes.push(b'\r');
        self.send_ssh_bytes(bytes);
    }

    fn history_prev(&mut self) {
        if self.history.is_empty() {
            return;
        }
        self.hist_index = match self.hist_index {
            None => {
                self.hist_draft = self.term_input.clone();
                Some(self.history.len() - 1)
            }
            Some(0) => Some(0),
            Some(index) => Some(index - 1),
        };
        if let Some(index) = self.hist_index {
            self.term_input = self.history[index].clone();
        }
    }

    fn history_next(&mut self) {
        match self.hist_index {
            Some(index) if index + 1 < self.history.len() => {
                self.hist_index = Some(index + 1);
                self.term_input = self.history[index + 1].clone();
            }
            Some(_) => {
                self.hist_index = None;
                self.term_input = self.hist_draft.clone();
            }
            None => {}
        }
    }

    fn connect_ssh(&mut self) {
        if self.password.is_empty() {
            self.ssh_error = "请填写密码".into();
            return;
        }
        self.ssh_error.clear();
        self.ssh_connecting = true;
        self.ssh_status = "连接中…".into();
        self.sftp_loaded = false;
        self.sftp_entries.clear();
        self.sftp_selected = None;
        self.terminal_output.clear();
        self.terminal_pending.clear();
        self.settings.save();
        self.ssh = Some(SshHandle::spawn(
            self.settings.ssh.clone(),
            self.password.clone(),
        ));
    }

    fn disconnect_ssh(&mut self) {
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Disconnect);
            self.ssh_status = "正在断开…".into();
        }
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    fn request_list(&mut self, path: String) {
        if self.ssh.is_none() {
            self.sftp_error = "请先连接 SSH".into();
            return;
        }
        let id = self.alloc_id();
        self.ops.insert(id, SftpOp::List);
        self.sftp_busy = true;
        self.sftp_error.clear();
        self.sftp_message.clear();
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Sftp(SftpRequest::List { id, path }));
        }
    }

    fn request_upload(&mut self) {
        let local = PathBuf::from(self.upload_path.trim());
        if self.upload_path.trim().is_empty() {
            self.sftp_error = "请填写本机要上传的文件路径".into();
            return;
        }
        if self.ssh.is_none() {
            self.sftp_error = "请先连接 SSH".into();
            return;
        }
        let id = self.alloc_id();
        self.ops.insert(id, SftpOp::Upload);
        self.sftp_busy = true;
        self.sftp_error.clear();
        self.sftp_message.clear();
        self.transfer = Some(("上传".into(), 0, 0));
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Sftp(SftpRequest::Upload {
                id,
                local,
                remote_dir: self.sftp_path.clone(),
                overwrite: self.overwrite,
            }));
        }
    }

    fn request_download(&mut self) {
        let Some(index) = self.sftp_selected else {
            self.sftp_error = "请先在列表中选择要下载的文件".into();
            return;
        };
        let Some(entry) = self.sftp_entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.sftp_error = "不能下载目录".into();
            return;
        }
        if self.ssh.is_none() {
            self.sftp_error = "请先连接 SSH".into();
            return;
        }
        let local = PathBuf::from(self.settings.download_dir.trim()).join(&entry.name);
        let id = self.alloc_id();
        self.ops.insert(id, SftpOp::Download);
        self.sftp_busy = true;
        self.sftp_error.clear();
        self.sftp_message.clear();
        self.transfer = Some(("下载".into(), 0, entry.size));
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Sftp(SftpRequest::Download {
                id,
                remote: entry.path,
                local,
                overwrite: self.overwrite,
            }));
        }
    }

    fn handle_sftp_event(&mut self, event: SftpEvent) {
        match event {
            SftpEvent::Listed { id, path, entries } => {
                if self.ops.remove(&id) == Some(SftpOp::List) {
                    self.sftp_busy = false;
                    self.sftp_path = path;
                    self.sftp_entries = entries;
                    self.sftp_selected = None;
                    self.sftp_loaded = true;
                    self.sftp_error.clear();
                }
            }
            SftpEvent::Progress {
                id,
                transferred,
                total,
            } => {
                if let Some(kind) = self.ops.get(&id) {
                    let label = match kind {
                        SftpOp::Upload => "上传",
                        SftpOp::Download => "下载",
                        SftpOp::List => "读取",
                    };
                    self.transfer = Some((label.to_string(), transferred, total));
                }
            }
            SftpEvent::Finished {
                id,
                message,
                uploaded,
            } => {
                self.ops.remove(&id);
                self.sftp_busy = false;
                self.transfer = None;
                self.sftp_message = message;
                if uploaded {
                    let path = self.sftp_path.clone();
                    self.request_list(path);
                }
            }
            SftpEvent::Failed { id, message } => {
                self.ops.remove(&id);
                self.sftp_busy = false;
                self.transfer = None;
                self.sftp_error = message;
            }
        }
    }

    fn save_log(&mut self, text: &str, kind: &str) {
        let path = PathBuf::from(format!("sscom-{kind}-{}.txt", now_stamp()));
        match std::fs::write(&path, text) {
            Ok(()) => self.serial_error = format!("日志已保存到 {}", path.display()),
            Err(err) => self.serial_error = format!("保存日志失败：{err}"),
        }
    }

    fn top(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("SSCOM-RS");
                ui.label(egui::RichText::new("串口 / SSH 终端 / SFTP").weak());
                ui.separator();
                ui.selectable_value(&mut self.tab, MainTab::Serial, "串口");
                ui.selectable_value(&mut self.tab, MainTab::Terminal, "SSH 终端");
                ui.selectable_value(&mut self.tab, MainTab::Files, "文件传输");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("v0.3.0").weak());
                });
            });
        });
    }

    fn serial_side(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("serial-side")
            .resizable(false)
            .default_width(268.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.strong("串口参数");
                ui.separator();

                ui.horizontal(|ui| {
                    ui.label("串口");
                    if ui.small_button("刷新").clicked() {
                        self.ports = serial::list_ports();
                    }
                });
                egui::ComboBox::from_id_salt("port-picker")
                    .selected_text(if self.settings.serial.port.is_empty() {
                        "请选择串口".to_string()
                    } else {
                        self.settings.serial.port.clone()
                    })
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for port in &self.ports {
                            ui.selectable_value(
                                &mut self.settings.serial.port,
                                port.name.clone(),
                                port.label.clone(),
                            );
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.serial.port)
                        .hint_text("也可以手动输入，如 COM3 或 /dev/ttyUSB0")
                        .desired_width(240.0),
                );

                ui.add_space(4.0);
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
                    egui::ComboBox::from_id_salt("data-bits")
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
                    ui.label("停止位");
                    egui::ComboBox::from_id_salt("stop-bits")
                        .selected_text(self.settings.serial.stop_bits.to_string())
                        .show_ui(ui, |ui| {
                            for bits in [1u8, 2] {
                                ui.selectable_value(
                                    &mut self.settings.serial.stop_bits,
                                    bits,
                                    bits.to_string(),
                                );
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("校验位");
                    egui::ComboBox::from_id_salt("parity")
                        .selected_text(parity_label(&self.settings.serial.parity))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.settings.serial.parity,
                                "none".to_string(),
                                "无",
                            );
                            ui.selectable_value(
                                &mut self.settings.serial.parity,
                                "odd".to_string(),
                                "奇校验",
                            );
                            ui.selectable_value(
                                &mut self.settings.serial.parity,
                                "even".to_string(),
                                "偶校验",
                            );
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("流控");
                    egui::ComboBox::from_id_salt("flow")
                        .selected_text(flow_label(&self.settings.serial.flow))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.settings.serial.flow,
                                "none".to_string(),
                                "无",
                            );
                            ui.selectable_value(
                                &mut self.settings.serial.flow,
                                "software".to_string(),
                                "软件 (XON/XOFF)",
                            );
                            ui.selectable_value(
                                &mut self.settings.serial.flow,
                                "hardware".to_string(),
                                "硬件 (RTS/CTS)",
                            );
                        });
                });

                ui.add_space(8.0);
                let connected = self.connection.is_some();
                let button = if connected {
                    egui::Button::new("关闭串口")
                } else {
                    egui::Button::new("打开串口")
                };
                if ui.add_sized([240.0, 30.0], button).clicked() {
                    if connected {
                        self.close_serial();
                    } else {
                        self.open_serial();
                    }
                }
                let color = if connected {
                    egui::Color32::from_rgb(0, 140, 60)
                } else {
                    egui::Color32::GRAY
                };
                ui.colored_label(color, &self.serial_status);
                if !self.serial_error.is_empty() {
                    ui.add_space(4.0);
                    ui.colored_label(egui::Color32::from_rgb(190, 40, 40), &self.serial_error);
                }

                ui.separator();
                ui.label(
                    egui::RichText::new("提示：串口与 SSH 不能同时打开；需要 SSH 时先关闭串口。")
                        .weak()
                        .small(),
                );
            });
    }

    fn serial_send_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("serial-send")
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.send_hex, "HEX 发送");
                    ui.label("结束符");
                    egui::ComboBox::from_id_salt("newline")
                        .selected_text(newline_label(self.send_newline))
                        .show_ui(ui, |ui| {
                            for (index, label) in ["无", "LF (\\n)", "CRLF (\\r\\n)", "CR (\\r)"]
                                .iter()
                                .enumerate()
                            {
                                ui.selectable_value(&mut self.send_newline, index, *label);
                            }
                        });
                    let send = ui.add_sized(
                        [200.0, 26.0],
                        egui::TextEdit::singleline(&mut self.send_text)
                            .hint_text(if self.send_hex {
                                "HEX，如 01 03 00 00"
                            } else {
                                "输入要发送的内容"
                            }),
                    );
                    let enter =
                        send.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if enter {
                        let text = std::mem::take(&mut self.send_text);
                        self.send_serial(&text);
                        send.request_focus();
                    }
                    if ui.button("发送").clicked() {
                        let text = std::mem::take(&mut self.send_text);
                        self.send_serial(&text);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("快捷发送");
                    for index in 0..self.quick.len() {
                        let mut send = false;
                        ui.add(
                            egui::TextEdit::singleline(&mut self.quick[index])
                                .hint_text(format!("快捷{}", index + 1))
                                .desired_width(110.0),
                        );
                        if ui.small_button("发").clicked() {
                            send = true;
                        }
                        if send {
                            let text = self.quick[index].clone();
                            self.send_serial(&text);
                        }
                    }
                });
                ui.add_space(2.0);
            });
    }

    fn serial_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.show_hex, "HEX 显示");
            ui.checkbox(&mut self.show_timestamp, "时间戳");
            if ui.button("清空").clicked() {
                self.rx_text.clear();
                self.rx_hex.clear();
                self.hex_column = 0;
                self.hex_offset = 0;
                self.rx_line_start = true;
                self.rx_count = 0;
            }
            if ui.button("保存日志").clicked() {
                let text = if self.show_hex {
                    self.rx_hex.clone()
                } else {
                    self.rx_text.clone()
                };
                self.save_log(&text, "serial");
            }
            ui.separator();
            ui.label(format!("接收 {} 字节", self.rx_count));
            ui.label(format!("发送 {} 字节", self.tx_count));
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                let text = if self.show_hex {
                    &self.rx_hex
                } else {
                    &self.rx_text
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(text.as_str()).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            });
    }

    fn terminal_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("主机");
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.ssh.host)
                    .desired_width(140.0)
                    .hint_text("192.168.0.100"),
            );
            ui.label("端口");
            ui.add(egui::DragValue::new(&mut self.settings.ssh.port).range(1..=65535));
            ui.label("用户");
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.ssh.username).desired_width(110.0),
            );
            ui.label("密码");
            ui.add(
                egui::TextEdit::singleline(&mut self.password)
                    .password(true)
                    .desired_width(110.0),
            );
            ui.checkbox(&mut self.settings.ssh.legacy_algorithms, "兼容旧设备");

            if self.ssh_connecting {
                ui.spinner();
                ui.label("连接中…");
            } else if self.ssh.is_some() {
                if ui.button("断开").clicked() {
                    self.disconnect_ssh();
                }
            } else if ui.button("连接").clicked() {
                self.connect_ssh();
            }

            let color = if self.ssh.is_some() && !self.ssh_connecting {
                egui::Color32::from_rgb(0, 140, 60)
            } else if self.ssh_connecting {
                egui::Color32::from_rgb(180, 120, 0)
            } else {
                egui::Color32::GRAY
            };
            ui.colored_label(color, &self.ssh_status);
        });

        if !self.ssh_error.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(egui::Color32::from_rgb(190, 40, 40), &self.ssh_error);
                if ui.small_button("复制错误").clicked() {
                    ui.ctx().copy_text(self.ssh_error.clone());
                }
            });
        }
    }

    fn terminal_view(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.terminal_filter, "过滤 ANSI 控制符");
            if ui.button("清空").clicked() {
                self.terminal_output.clear();
                self.terminal_pending.clear();
            }
            if ui.button("保存日志").clicked() {
                let text = self.terminal_output.clone();
                self.save_log(&text, "terminal");
            }
            ui.separator();
            ui.label(
                egui::RichText::new("回车发送；Ctrl+C / Ctrl+D / Ctrl+L 直接发送控制字符；↑/↓ 调历史")
                    .weak()
                    .small(),
            );
        });
        ui.separator();
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(self.terminal_output.as_str()).monospace(),
                    )
                    .wrap_mode(egui::TextWrapMode::Extend),
                );
            });
    }

    fn terminal_input_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("terminal-input")
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("$").monospace().strong());
                    let width = (ui.available_width() - 70.0).max(200.0);
                    let response = ui.add_sized(
                        [width, 26.0],
                        egui::TextEdit::singleline(&mut self.term_input)
                            .hint_text("输入命令，回车发送")
                            .font(egui::TextStyle::Monospace),
                    );
                    let enter = response.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if enter {
                        self.send_terminal_line();
                        response.request_focus();
                    } else if response.has_focus() {
                        let (up, down, ctrl_c, ctrl_d, ctrl_l) = ui.input(|i| {
                            (
                                i.key_pressed(egui::Key::ArrowUp),
                                i.key_pressed(egui::Key::ArrowDown),
                                i.modifiers.ctrl && i.key_pressed(egui::Key::C),
                                i.modifiers.ctrl && i.key_pressed(egui::Key::D),
                                i.modifiers.ctrl && i.key_pressed(egui::Key::L),
                            )
                        });
                        if up {
                            self.history_prev();
                        }
                        if down {
                            self.history_next();
                        }
                        if ctrl_c {
                            self.send_ssh_bytes(vec![0x03]);
                        }
                        if ctrl_d {
                            self.send_ssh_bytes(vec![0x04]);
                        }
                        if ctrl_l {
                            self.send_ssh_bytes(vec![0x0c]);
                        }
                    }
                    if ui.button("发送").clicked() {
                        self.send_terminal_line();
                    }
                });
                ui.add_space(2.0);
            });
    }

    fn files_view(&mut self, ui: &mut egui::Ui) {
        if self.ssh.is_none() {
            ui.add_space(12.0);
            ui.label("请先在“SSH 终端”页连接服务器，再使用文件传输。");
            return;
        }

        ui.horizontal(|ui| {
            ui.label("远程目录");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.sftp_path).desired_width(280.0),
            );
            let enter =
                response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter {
                let path = self.sftp_path.clone();
                self.request_list(path);
            }
            if ui
                .add_enabled(!self.sftp_busy, egui::Button::new("上级"))
                .clicked()
            {
                let path = remote_parent(&self.sftp_path);
                self.sftp_path = path.clone();
                self.request_list(path);
            }
            if ui
                .add_enabled(!self.sftp_busy, egui::Button::new("刷新"))
                .clicked()
            {
                let path = self.sftp_path.clone();
                self.request_list(path);
            }
        });

        ui.horizontal(|ui| {
            ui.label("上传文件");
            ui.add(
                egui::TextEdit::singleline(&mut self.upload_path)
                    .hint_text("本机文件完整路径，例如 C:\\tmp\\a.bin")
                    .desired_width(320.0),
            );
            if ui
                .add_enabled(!self.sftp_busy, egui::Button::new("上传"))
                .clicked()
            {
                self.request_upload();
            }
            ui.separator();
            ui.label("保存到");
            ui.add(
                egui::TextEdit::singleline(&mut self.settings.download_dir)
                    .desired_width(160.0),
            );
            ui.checkbox(&mut self.overwrite, "允许覆盖");
            if ui
                .add_enabled(
                    !self.sftp_busy && self.sftp_selected.is_some(),
                    egui::Button::new("下载选中"),
                )
                .clicked()
            {
                self.request_download();
            }
        });

        if let Some((label, done, total)) = &self.transfer {
            let fraction = if *total > 0 {
                (*done as f32 / *total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let text = if *total > 0 {
                format!("{label} {} / {}", format_size(*done), format_size(*total))
            } else {
                format!("{label} {} …", format_size(*done))
            };
            ui.add(egui::ProgressBar::new(fraction).text(text));
        } else if self.sftp_busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("正在读取远程目录…");
            });
        }

        if !self.sftp_error.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(egui::Color32::from_rgb(190, 40, 40), &self.sftp_error);
                if ui.small_button("复制错误").clicked() {
                    ui.ctx().copy_text(self.sftp_error.clone());
                }
            });
        }
        if !self.sftp_message.is_empty() {
            ui.colored_label(egui::Color32::from_rgb(0, 130, 60), &self.sftp_message);
        }

        ui.separator();
        let mut open: Option<String> = None;
        let mut select: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.sftp_entries.is_empty() {
                    if !self.sftp_busy {
                        ui.weak("目录为空，或尚未加载。点击“刷新”重新读取。");
                    }
                    return;
                }
                for (index, entry) in self.sftp_entries.iter().enumerate() {
                    let label = if entry.is_dir {
                        format!("[目录] {}/", entry.name)
                    } else {
                        format!("[文件] {}  ({})", entry.name, format_size(entry.size))
                    };
                    let selected = self.sftp_selected == Some(index);
                    let response = ui.selectable_label(selected, label);
                    if response.clicked() {
                        select = Some(index);
                    }
                    if response.double_clicked() && entry.is_dir {
                        open = Some(entry.path.clone());
                    }
                }
            });

        if let Some(index) = select {
            self.sftp_selected = Some(index);
        }
        if let Some(path) = open {
            self.sftp_path = path.clone();
            self.request_list(path);
        }
    }

    fn request_initial_listing(&mut self) {
        if self.tab == MainTab::Files
            && self.ssh.is_some()
            && !self.sftp_loaded
            && !self.sftp_busy
        {
            let path = if self.sftp_path.trim().is_empty() {
                ".".to_string()
            } else {
                self.sftp_path.clone()
            };
            self.request_list(path);
        }
    }
}

fn parity_label(value: &str) -> &'static str {
    match value {
        "odd" => "奇校验",
        "even" => "偶校验",
        _ => "无",
    }
}

fn flow_label(value: &str) -> &'static str {
    match value {
        "software" => "软件 (XON/XOFF)",
        "hardware" => "硬件 (RTS/CTS)",
        _ => "无",
    }
}

fn newline_label(index: usize) -> &'static str {
    match index {
        1 => "LF (\\n)",
        2 => "CRLF (\\r\\n)",
        3 => "CR (\\r)",
        _ => "无",
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_serial();
        self.poll_ssh();

        if self.connection.is_some() || self.ssh.is_some() || self.ssh_connecting {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.last_save.elapsed() > Duration::from_secs(3) {
            self.save_settings();
        }

        let previous_tab = self.tab;
        self.top(ctx);
        if previous_tab != self.tab {
            self.sftp_error.clear();
            self.sftp_message.clear();
        }

        if self.tab == MainTab::Serial {
            self.serial_side(ctx);
            self.serial_send_panel(ctx);
        } else if self.tab == MainTab::Terminal {
            self.terminal_input_panel(ctx);
        }

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            MainTab::Serial => self.serial_view(ui),
            MainTab::Terminal => {
                self.terminal_controls(ui);
                ui.separator();
                self.terminal_view(ui);
            }
            MainTab::Files => self.files_view(ui),
        });

        if self.tab == MainTab::Files {
            self.request_initial_listing();
        }
    }
}

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/simsun.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk".to_string(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("cjk".to_string());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_string());
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn decode_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let (text, _, _) = encoding_rs::GBK.decode(bytes);
            text.into_owned()
        }
    }
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            output.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{7}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some('(') | Some(')') => {
                chars.next();
                chars.next();
            }
            _ => {}
        }
    }
    output
}

fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = input
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != ',' && *ch != '-')
        .collect();
    let cleaned = cleaned.replace("0x", "").replace("0X", "");
    if cleaned.len() % 2 != 0 {
        return Err("HEX 内容必须为偶数个字符（每个字节两个字符）".into());
    }
    let chars: Vec<char> = cleaned.chars().collect();
    let mut bytes = Vec::with_capacity(chars.len() / 2);
    for pair in chars.chunks(2) {
        let text: String = pair.iter().collect();
        let byte = u8::from_str_radix(&text, 16)
            .map_err(|_| format!("无效的 HEX 内容：{text}"))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

fn format_size(size: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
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

fn trim_front(text: &mut String, max: usize, align_newline: bool) {
    if text.len() <= max {
        return;
    }
    let mut cut = text.len() - max;
    if align_newline
        && let Some(position) = text[cut..].find('\n')
    {
        cut += position + 1;
    }
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

pub fn remote_parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.starts_with('/') {
            "/".to_string()
        } else {
            ".".to_string()
        };
    }
    if trimmed == "." {
        return ".".to_string();
    }
    match trimmed.rfind('/') {
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(index) => trimmed[..index].to_string(),
    }
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
        + 8 * 3600
}

fn now_hms() -> String {
    let seconds = now_seconds();
    format!(
        "{:02}:{:02}:{:02}",
        (seconds / 3600) % 24,
        (seconds / 60) % 60,
        seconds % 60
    )
}

fn now_stamp() -> String {
    let seconds = now_seconds();
    let days = seconds / 86400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        (seconds / 3600) % 24,
        (seconds / 60) % 60,
        seconds % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_parent_paths() {
        assert_eq!(remote_parent("/tmp/upload"), "/tmp");
        assert_eq!(remote_parent("/tmp/"), "/");
        assert_eq!(remote_parent("/"), "/");
        assert_eq!(remote_parent("."), ".");
        assert_eq!(remote_parent("relative"), ".");
    }

    #[test]
    fn parses_hex_with_separators() {
        assert_eq!(parse_hex("01 03 0A").unwrap(), vec![0x01, 0x03, 0x0A]);
        assert_eq!(parse_hex("0x01,0x02").unwrap(), vec![0x01, 0x02]);
        assert!(parse_hex("012").is_err());
        assert!(parse_hex("zz").is_err());
    }

    #[test]
    fn strips_ansi_sequences() {
        assert_eq!(strip_ansi("\u{1b}[31m红色\u{1b}[0m"), "红色");
        assert_eq!(strip_ansi("a\u{1b}]0;title\u{7}b"), "ab");
    }
}
