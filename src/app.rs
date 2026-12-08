use std::path::PathBuf;

use eframe::egui;

use crate::config::Settings;
use crate::serial::{self, SerialCommand, SerialEvent, SerialHandle};
use crate::ssh::{RemoteEntry, SftpEvent, SftpRequest, SshCommand, SshEvent, SshHandle};

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainTab {
    Serial,
    Terminal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SftpKind {
    List,
    Upload,
    Download,
    Delete,
    Mkdir,
}

pub struct App {
    settings: Settings,
    tab: MainTab,
    ports: Vec<String>,

    serial: Option<SerialHandle>,
    serial_status: String,
    serial_error: Option<String>,
    serial_display: String,
    serial_rx: u64,
    serial_tx: u64,
    serial_hex_view: bool,
    serial_timestamp: bool,
    send_text: String,
    send_hex: bool,
    send_terminator: usize,
    quick: [String; 4],

    ssh: Option<SshHandle>,
    ssh_connected: bool,
    ssh_status: String,
    ssh_error: Option<String>,
    ssh_password: String,
    ssh_output: String,
    ssh_filter_ansi: bool,
    ssh_input: String,
    cursor_pos: usize,
    terminal_focus: bool,
    completion_index: Option<usize>,
    completion_prefix: String,
    focus_terminal: u8,
    ssh_history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
    terminal_pending: Vec<u8>,
    terminal_cr_pending: bool,

    sftp_width: f32,
    sftp_path: String,
    sftp_filter: String,
    sftp_entries: Vec<RemoteEntry>,
    completion_list_id: Option<u64>,
    completion_dir: String,
    completion_entries: Vec<RemoteEntry>,
    sftp_selected: Option<usize>,
    sftp_busy: Option<(u64, SftpKind)>,
    sftp_next_id: u64,
    sftp_message: String,
    sftp_error: Option<String>,
    sftp_transfer: Option<(String, u64, u64)>,
    sftp_overwrite: bool,
    upload_path: String,
    download_dir: String,
    mkdir_open: bool,
    mkdir_name: String,
    delete_confirm: Option<(String, bool)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        Self {
            settings: Settings::load(),
            tab: MainTab::Serial,
            ports: serial::list_ports(),
            serial: None,
            serial_status: "未连接".into(),
            serial_error: None,
            serial_display: String::new(),
            serial_rx: 0,
            serial_tx: 0,
            serial_hex_view: false,
            serial_timestamp: false,
            send_text: String::new(),
            send_hex: false,
            send_terminator: 0,
            quick: Default::default(),
            ssh: None,
            ssh_connected: false,
            ssh_status: "未连接".into(),
            ssh_error: None,
            ssh_password: "root".into(),
            ssh_output: String::new(),
            ssh_filter_ansi: true,
            ssh_input: String::new(),
            cursor_pos: 0,
            terminal_focus: false,
            completion_index: None,
            completion_prefix: String::new(),
            focus_terminal: 0,
            ssh_history: Vec::new(),
            history_index: None,
            history_draft: String::new(),
            terminal_pending: Vec::new(),
            terminal_cr_pending: false,
            sftp_width: 390.0,
            sftp_path: ".".into(),
            sftp_filter: String::new(),
            sftp_entries: Vec::new(),
            completion_list_id: None,
            completion_dir: String::new(),
            completion_entries: Vec::new(),
            sftp_selected: None,
            sftp_busy: None,
            sftp_next_id: 1,
            sftp_message: String::new(),
            sftp_error: None,
            sftp_transfer: None,
            sftp_overwrite: false,
            upload_path: String::new(),
            download_dir: "downloads".into(),
            mkdir_open: false,
            mkdir_name: String::new(),
            delete_confirm: None,
        }
    }

    fn poll_serial(&mut self) {
        let mut events = Vec::new();
        if let Some(handle) = &self.serial {
            while let Ok(event) = handle.events.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                SerialEvent::Opened(name) => {
                    self.serial_status = format!("已打开 {name}");
                    self.serial_error = None;
                }
                SerialEvent::Data(data) => self.append_serial(&data),
                SerialEvent::Error(message) => self.serial_error = Some(message),
                SerialEvent::Closed => {
                    self.serial = None;
                    self.serial_status = "未连接".into();
                    break;
                }
            }
        }
    }

    fn append_serial(&mut self, data: &[u8]) {
        self.serial_rx += data.len() as u64;
        let prefix = if self.serial_timestamp {
            format!("[{}] ", chrono::Local::now().format("%H:%M:%S%.3f"))
        } else {
            String::new()
        };
        if self.serial_hex_view {
            self.serial_display.push_str(&prefix);
            for (i, byte) in data.iter().enumerate() {
                if i > 0 {
                    self.serial_display.push(' ');
                }
                self.serial_display.push_str(&format!("{byte:02X}"));
            }
            self.serial_display.push('\n');
        } else {
            self.serial_display.push_str(&prefix);
            self.serial_display.push_str(&String::from_utf8_lossy(data));
        }
        truncate_chars(&mut self.serial_display, 400_000);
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
                    self.ssh_connected = true;
                    self.ssh_status = format!(
                        "已连接 {}@{}:{}",
                        self.settings.ssh.username, self.settings.ssh.host, self.settings.ssh.port
                    );
                    self.ssh_error = None;
                    self.focus_terminal = 3;
                    self.request_list();
                }
                SshEvent::Received(data) => self.append_ssh_output(&data),
                SshEvent::Sftp(event) => self.handle_sftp(event),
                SshEvent::Closed(message) => {
                    self.ssh_connected = false;
                    self.ssh = None;
                    self.ssh_status = "未连接".into();
                    self.sftp_busy = None;
                    self.sftp_transfer = None;
                    if self.ssh_error.is_none() {
                        self.ssh_error = Some(message);
                    }
                    break;
                }
            }
        }
    }

    fn handle_sftp(&mut self, event: SftpEvent) {
        match event {
            SftpEvent::Listed { id, path, entries } => {
                if self.completion_list_id == Some(id) {
                    self.completion_list_id = None;
                    self.completion_entries = entries.clone();
                }
                if self.busy_id() == Some(id) {
                    self.sftp_busy = None;
                    self.sftp_path = path.clone();
                    self.sftp_entries = entries.clone();
                    self.completion_dir = path;
                    self.completion_entries = entries;
                    self.sftp_selected = None;
                    self.sftp_error = None;
                }
            }
            SftpEvent::Progress {
                id,
                transferred,
                total,
            } => {
                if self.busy_id() == Some(id) {
                    let label = match self.sftp_busy.map(|(_, kind)| kind) {
                        Some(SftpKind::Upload) => "上传中",
                        Some(SftpKind::Download) => "下载中",
                        _ => "处理中",
                    };
                    self.sftp_transfer = Some((label.into(), transferred, total));
                }
            }
            SftpEvent::Finished {
                id,
                message,
                refresh,
            } => {
                if self.busy_id() == Some(id) {
                    self.sftp_busy = None;
                    self.sftp_transfer = None;
                    self.sftp_message = message;
                    self.sftp_error = None;
                    self.delete_confirm = None;
                    self.mkdir_open = false;
                    self.mkdir_name.clear();
                    if refresh {
                        self.request_list();
                    }
                }
            }
            SftpEvent::Failed { id, message } => {
                if self.busy_id() == Some(id) {
                    self.sftp_busy = None;
                    self.sftp_transfer = None;
                    self.sftp_error = Some(message);
                }
            }
        }
    }

    fn busy_id(&self) -> Option<u64> {
        self.sftp_busy.map(|(id, _)| id)
    }

    fn append_ssh_output(&mut self, data: &[u8]) {
        self.terminal_pending.extend_from_slice(data);
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.terminal_pending) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.terminal_pending.clear();
                    break;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        if let Ok(part) = std::str::from_utf8(&self.terminal_pending[..valid]) {
                            text.push_str(part);
                        }
                        self.terminal_pending.drain(..valid);
                        continue;
                    }
                    if self.terminal_pending.len() >= 4 {
                        let decoded = encoding_rs::GBK
                            .decode(&self.terminal_pending)
                            .0
                            .into_owned();
                        self.terminal_pending.clear();
                        text.push_str(&decoded);
                    }
                    break;
                }
            }
        }
        if text.is_empty() {
            return;
        }
        if self.ssh_filter_ansi {
            text = strip_ansi(&text);
        }
        if text.is_empty() {
            return;
        }
        apply_terminal_text(&mut self.ssh_output, &mut self.terminal_cr_pending, &text);
        truncate_chars(&mut self.ssh_output, 200_000);
    }

    fn start_ssh(&mut self) {
        if self.settings.ssh.host.trim().is_empty() {
            self.ssh_error = Some("请填写主机地址".into());
            return;
        }
        if self.settings.ssh.username.trim().is_empty() {
            self.ssh_error = Some("请填写用户名".into());
            return;
        }
        if self.ssh_password.is_empty() {
            self.ssh_error = Some("请填写密码".into());
            return;
        }
        self.ssh_error = None;
        self.ssh_output.clear();
        self.terminal_pending.clear();
        self.sftp_entries.clear();
        self.sftp_path = ".".into();
        self.ssh_status = format!(
            "正在连接 {}:{}…",
            self.settings.ssh.host, self.settings.ssh.port
        );
        self.ssh = Some(SshHandle::spawn(
            self.settings.ssh.clone(),
            self.ssh_password.clone(),
        ));
        self.settings.save();
    }

    fn stop_ssh(&mut self) {
        self.ssh = None;
        self.ssh_connected = false;
        self.ssh_status = "未连接".into();
        self.sftp_busy = None;
        self.sftp_transfer = None;
    }

    fn send_ssh_line(&mut self) {
        let Some(handle) = &self.ssh else {
            return;
        };
        let line = self.ssh_input.trim_end_matches('\n').to_string();
        self.ssh_input.clear();
        self.cursor_pos = 0;
        self.completion_index = None;
        self.history_index = None;
        if !line.is_empty() {
            self.ssh_history.push(line.clone());
        }
        handle.send(SshCommand::Write(format!("{line}\r").into_bytes()));
    }

    fn ssh_control(&mut self, byte: u8) {
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Write(vec![byte]));
        }
    }

    fn history_previous(&mut self) {
        if self.ssh_history.is_empty() {
            return;
        }
        let index = match self.history_index {
            None => {
                self.history_draft = self.ssh_input.clone();
                self.ssh_history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_index = Some(index);
        self.ssh_input = self.ssh_history[index].clone();
        self.cursor_pos = self.ssh_input.len();
        self.completion_index = None;
    }

    fn history_next(&mut self) {
        match self.history_index {
            Some(i) if i + 1 < self.ssh_history.len() => {
                self.history_index = Some(i + 1);
                self.ssh_input = self.ssh_history[i + 1].clone();
                self.cursor_pos = self.ssh_input.len();
            }
            Some(_) => {
                self.history_index = None;
                self.ssh_input = std::mem::take(&mut self.history_draft);
                self.cursor_pos = self.ssh_input.len();
            }
            None => {}
        }
    }

    fn sftp_send(&mut self, kind: SftpKind, build: impl FnOnce(u64) -> SftpRequest) {
        if self.ssh.is_none() || self.sftp_busy.is_some() {
            return;
        }
        let id = self.sftp_next_id;
        self.sftp_next_id += 1;
        self.sftp_busy = Some((id, kind));
        self.sftp_error = None;
        self.sftp_message.clear();
        if let Some(handle) = &self.ssh {
            handle.send(SshCommand::Sftp(build(id)));
        }
    }

    fn request_list(&mut self) {
        if self.ssh.is_none() || self.sftp_busy.is_some() {
            return;
        }
        let path = self.sftp_path.clone();
        self.sftp_send(SftpKind::List, |id| SftpRequest::List { id, path });
    }

    fn request_upload(&mut self) {
        let path = self.upload_path.trim();
        if path.is_empty() {
            self.sftp_error = Some("请填写本机文件的完整路径".into());
            return;
        }
        let local = PathBuf::from(path);
        let remote_dir = self.sftp_path.clone();
        let overwrite = self.sftp_overwrite;
        self.sftp_send(SftpKind::Upload, move |id| SftpRequest::Upload {
            id,
            local,
            remote_dir,
            overwrite,
        });
    }

    fn download_entry(&mut self, entry: RemoteEntry) {
        if entry.is_dir || self.download_dir.trim().is_empty() {
            return;
        }
        let local = PathBuf::from(self.download_dir.trim()).join(&entry.name);
        let remote = entry.path.clone();
        let overwrite = self.sftp_overwrite;
        self.sftp_send(SftpKind::Download, move |id| SftpRequest::Download {
            id,
            remote,
            local,
            overwrite,
        });
    }

    fn request_download_selected(&mut self) {
        let Some(index) = self.sftp_selected else {
            self.sftp_error = Some("请先选中一个文件".into());
            return;
        };
        let Some(entry) = self.sftp_entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.sftp_error = Some("选中的是目录；双击目录可进入".into());
            return;
        }
        self.download_entry(entry);
    }

    fn request_delete(&mut self, remote: String, is_dir: bool) {
        self.sftp_send(SftpKind::Delete, move |id| SftpRequest::Delete {
            id,
            remote,
            is_dir,
        });
    }

    fn request_mkdir(&mut self) {
        let name = self.mkdir_name.trim();
        if name.is_empty() {
            return;
        }
        let remote_dir = self.sftp_path.clone();
        let name = name.to_string();
        self.sftp_send(SftpKind::Mkdir, move |id| SftpRequest::Mkdir {
            id,
            remote_dir,
            name,
        });
    }

    fn select_tab(&mut self, tab: MainTab) {
        if tab == self.tab {
            return;
        }
        if tab == MainTab::Terminal && self.serial.is_some() {
            return;
        }
        if tab == MainTab::Serial && self.ssh.is_some() {
            return;
        }
        self.tab = tab;
        if tab == MainTab::Terminal {
            self.focus_terminal = 3;
        }
    }

    fn send_serial(&mut self) {
        let Some(handle) = &self.serial else {
            return;
        };
        let mut payload = if self.send_hex {
            match serial::parse_hex(&self.send_text) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.serial_error = Some(err);
                    return;
                }
            }
        } else {
            self.send_text.clone().into_bytes()
        };
        match self.send_terminator {
            1 => payload.extend_from_slice(b"\r\n"),
            2 => payload.push(b'\n'),
            3 => payload.push(b'\r'),
            _ => {}
        }
        if payload.is_empty() {
            return;
        }
        handle.send(SerialCommand::Write(payload.clone()));
        self.serial_tx += payload.len() as u64;
    }

    fn send_quick(&mut self, index: usize) {
        let Some(handle) = &self.serial else {
            return;
        };
        let text = self.quick[index].clone();
        if text.is_empty() {
            return;
        }
        let bytes = text.into_bytes();
        handle.send(SerialCommand::Write(bytes.clone()));
        self.serial_tx += bytes.len() as u64;
    }

    fn save_log(&mut self, content: &str, prefix: &str) {
        if content.is_empty() {
            return;
        }
        let name = format!(
            "{prefix}-{}.txt",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let message = match std::fs::write(&name, content) {
            Ok(()) => format!("已保存到 {name}"),
            Err(e) => format!("保存失败：{e}"),
        };
        if prefix == "ssh" {
            self.sftp_message = message;
        } else {
            self.serial_error = Some(message);
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.heading("SSCOM-RS");
                ui.separator();
                ui.add_enabled(
                    self.ssh.is_none(),
                    egui::Button::selectable(self.tab == MainTab::Serial, "串口"),
                )
                .clicked()
                .then(|| self.select_tab(MainTab::Serial));
                ui.add_enabled(
                    self.serial.is_none(),
                    egui::Button::selectable(self.tab == MainTab::Terminal, "SSH 终端"),
                )
                .clicked()
                .then(|| self.select_tab(MainTab::Terminal));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new("v0.4.0").weak());
                });
            });
            ui.add_space(2.0);
        });
    }

    fn serial_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("serial_params")
            .default_width(250.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.heading("串口参数");
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("串口");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.serial.port)
                            .desired_width(120.0)
                            .hint_text("/dev/ttyUSB0"),
                    );
                    if ui.button("刷新").clicked() {
                        self.ports = serial::list_ports();
                    }
                });
                egui::ComboBox::from_id_salt("port_select")
                    .selected_text(if self.settings.serial.port.is_empty() {
                        "选择串口".into()
                    } else {
                        self.settings.serial.port.clone()
                    })
                    .show_ui(ui, |ui| {
                        for port in &self.ports {
                            ui.selectable_value(&mut self.settings.serial.port, port.clone(), port);
                        }
                    });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("波特率");
                    egui::ComboBox::from_id_salt("baud")
                        .selected_text(self.settings.serial.baud.to_string())
                        .show_ui(ui, |ui| {
                            for baud in [9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600]
                            {
                                ui.selectable_value(
                                    &mut self.settings.serial.baud,
                                    baud,
                                    baud.to_string(),
                                );
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("数据位");
                    egui::ComboBox::from_id_salt("data_bits")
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
                    egui::ComboBox::from_id_salt("stop_bits")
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
                for (label, field, values, id) in [
                    (
                        "校验位",
                        &mut self.settings.serial.parity,
                        &["无", "奇", "偶"][..],
                        "parity",
                    ),
                    (
                        "流控",
                        &mut self.settings.serial.flow,
                        &["无", "软件", "硬件"][..],
                        "flow",
                    ),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        egui::ComboBox::from_id_salt(id)
                            .selected_text(field.clone())
                            .show_ui(ui, |ui| {
                                for value in values {
                                    ui.selectable_value(field, (*value).to_string(), *value);
                                }
                            });
                    });
                }
                ui.add_space(8.0);
                let label = if self.serial.is_some() {
                    "关闭串口"
                } else {
                    "打开串口"
                };
                if ui
                    .add_sized([140.0, 30.0], egui::Button::new(label))
                    .clicked()
                {
                    if self.serial.is_some() {
                        self.serial = None;
                        self.serial_status = "未连接".into();
                    } else {
                        match serial::open(&self.settings.serial) {
                            Ok(handle) => {
                                self.serial = Some(handle);
                                self.serial_status = "正在打开…".into();
                                self.serial_error = None;
                                self.settings.save();
                            }
                            Err(err) => self.serial_error = Some(err),
                        }
                    }
                }
                ui.add_space(6.0);
                ui.label(format!("状态：{}", self.serial_status));
                if let Some(error) = &self.serial_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                    if ui.button("复制错误").clicked() {
                        ctx.copy_text(error.clone());
                    }
                }
                ui.separator();
                ui.label(
                    egui::RichText::new("提示：串口与 SSH 不能同时使用。")
                        .weak()
                        .small(),
                );
            });
    }

    fn serial_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.serial_hex_view, "HEX 显示");
            ui.checkbox(&mut self.serial_timestamp, "时间戳");
            if ui.button("清空").clicked() {
                self.serial_display.clear();
                self.serial_rx = 0;
                self.serial_tx = 0;
            }
            if ui.button("保存日志").clicked() {
                let content = self.serial_display.clone();
                self.save_log(&content, "serial");
            }
            ui.separator();
            ui.label(format!("接收 {} 字节", self.serial_rx));
            ui.label(format!("发送 {} 字节", self.serial_tx));
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.serial_display)
                            .monospace()
                            .size(13.0),
                    )
                    .wrap(),
                );
            });
    }

    fn serial_send_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("serial_send").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.serial.is_some(), egui::Button::new("发送"))
                    .clicked()
                {
                    self.send_serial();
                }
                ui.checkbox(&mut self.send_hex, "HEX 发送");
                ui.label("结束符");
                egui::ComboBox::from_id_salt("terminator")
                    .selected_text(["无", "\\r\\n", "\\n", "\\r"][self.send_terminator])
                    .show_ui(ui, |ui| {
                        for (index, label) in ["无", "\\r\\n", "\\n", "\\r"].iter().enumerate() {
                            ui.selectable_value(&mut self.send_terminator, index, *label);
                        }
                    });
                let width = (ui.available_width() - 80.0).max(160.0);
                ui.add_sized(
                    [width, 24.0],
                    egui::TextEdit::singleline(&mut self.send_text).hint_text("输入要发送的内容"),
                );
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label("快捷发送");
                for index in 0..4 {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.quick[index])
                            .desired_width(150.0)
                            .hint_text(format!("快捷{}", index + 1)),
                    );
                    if ui.button("发").clicked() {
                        self.send_quick(index);
                    }
                }
            });
            ui.add_space(3.0);
        });
    }

    fn ssh_connection_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("主机");
            ui.add(egui::TextEdit::singleline(&mut self.settings.ssh.host).desired_width(120.0));
            ui.label("端口");
            ui.add(
                egui::DragValue::new(&mut self.settings.ssh.port)
                    .range(1..=65535)
                    .speed(1.0),
            );
            ui.label("用户");
            ui.add(egui::TextEdit::singleline(&mut self.settings.ssh.username).desired_width(70.0));
            ui.label("密码");
            ui.add(
                egui::TextEdit::singleline(&mut self.ssh_password)
                    .desired_width(90.0)
                    .password(true),
            );
            ui.checkbox(&mut self.settings.ssh.legacy_algorithms, "兼容旧设备");
            let label = if self.ssh.is_some() {
                "断开"
            } else {
                "连接"
            };
            if ui.button(label).clicked() {
                if self.ssh.is_some() {
                    self.stop_ssh();
                } else {
                    self.start_ssh();
                    self.focus_terminal = 3;
                }
            }
            ui.label(format!("状态：{}", self.ssh_status));
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.ssh_filter_ansi, "过滤 ANSI");
            if ui.button("清空").clicked() {
                self.ssh_output.clear();
                self.terminal_pending.clear();
            }
            if ui.button("保存日志").clicked() {
                let content = self.ssh_output.clone();
                self.save_log(&content, "ssh");
            }
            ui.label(
                egui::RichText::new("回车发送 · ↑/↓ 历史 · Ctrl+C/D/L")
                    .weak()
                    .small(),
            );
        });
        if let Some(message) = &self.ssh_error {
            ui.horizontal(|ui| {
                ui.colored_label(egui::Color32::LIGHT_RED, message);
                if ui.button("复制").clicked() {
                    ui.ctx().copy_text(message.clone());
                }
            });
        }
        ui.separator();
    }

    fn terminal_body(&mut self, ui: &mut egui::Ui) {
        let total_height = ui.available_height();
        let scroll_height = (total_height - 38.0).max(80.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), scroll_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("terminal_scroll")
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&self.ssh_output).monospace().size(13.0),
                            )
                            .wrap(),
                        );
                    });
            },
        );
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("$").monospace());
            let width = (ui.available_width() - 76.0).max(120.0);
            let response = ui.add_sized(
                [width, 24.0],
                egui::TextEdit::singleline(&mut self.ssh_input)
                    .hint_text("输入命令，回车发送")
                    .font(egui::TextStyle::Monospace),
            );
            if self.focus_terminal > 0 {
                response.request_focus();
                self.focus_terminal -= 1;
            }
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_enabled(self.ssh.is_some(), egui::Button::new("发送"))
                .clicked();
            if enter || clicked {
                self.send_ssh_line();
                ui.memory_mut(|mem| mem.request_focus(response.id));
            } else if response.has_focus() || self.focus_terminal > 0 {
                let ctrl = ui.input(|i| i.modifiers.ctrl);
                if ctrl {
                    if ui.input(|i| i.key_pressed(egui::Key::C)) {
                        self.ssh_control(3);
                    } else if ui.input(|i| i.key_pressed(egui::Key::D)) {
                        self.ssh_control(4);
                    } else if ui.input(|i| i.key_pressed(egui::Key::L)) {
                        self.ssh_control(12);
                    } else if ui.input(|i| i.key_pressed(egui::Key::U)) {
                        self.ssh_input.clear();
                    }
                }
                if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    self.history_previous();
                } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    self.history_next();
                }
            }
        });
    }

    fn files_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("远程文件");
        if !self.ssh_connected {
            ui.colored_label(
                egui::Color32::LIGHT_YELLOW,
                "连接 SSH 后可浏览、上传和下载文件。",
            );
            return;
        }
        ui.horizontal(|ui| {
            if ui.button("上级").clicked() {
                self.sftp_path = remote_parent(&self.sftp_path);
                self.request_list();
            }
            if ui
                .add_enabled(self.sftp_busy.is_none(), egui::Button::new("刷新"))
                .clicked()
            {
                self.request_list();
            }
            if ui.button("新建文件夹").clicked() {
                self.mkdir_open = !self.mkdir_open;
            }
        });
        ui.horizontal(|ui| {
            ui.label("路径");
            let width = (ui.available_width() - 52.0).max(120.0);
            let response = ui.add_sized(
                [width, 22.0],
                egui::TextEdit::singleline(&mut self.sftp_path).font(egui::TextStyle::Monospace),
            );
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if enter || ui.button("转到").clicked() {
                self.request_list();
            }
        });
        if self.mkdir_open {
            ui.horizontal(|ui| {
                ui.label("名称");
                ui.add(
                    egui::TextEdit::singleline(&mut self.mkdir_name)
                        .desired_width(180.0)
                        .hint_text("新目录名"),
                );
                if ui
                    .add_enabled(self.sftp_busy.is_none(), egui::Button::new("创建"))
                    .clicked()
                {
                    self.request_mkdir();
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label("筛选");
            ui.add(
                egui::TextEdit::singleline(&mut self.sftp_filter)
                    .desired_width(200.0)
                    .hint_text("输入文件名过滤"),
            );
            if self.sftp_busy.is_some() {
                ui.spinner();
            }
        });
        ui.separator();

        let filter = self.sftp_filter.trim().to_lowercase();
        let mut open_dir = None;
        let mut download_file = None;
        let mut selected = None;
        let mut delete = None;
        let visible: Vec<(usize, RemoteEntry)> = self
            .sftp_entries
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, entry)| filter.is_empty() || entry.name.to_lowercase().contains(&filter))
            .collect();

        let list_height = (ui.available_height() - 255.0).max(90.0);
        egui::ScrollArea::vertical()
            .id_salt("remote_file_list")
            .max_height(list_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("名称").strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new("修改时间").strong());
                        ui.label(egui::RichText::new("大小").strong());
                    });
                });
                ui.separator();
                if visible.is_empty() {
                    ui.label(
                        egui::RichText::new(if self.sftp_entries.is_empty() {
                            "目录为空"
                        } else {
                            "没有匹配的文件"
                        })
                        .weak(),
                    );
                }
                for (index, entry) in &visible {
                    let selected_now = self.sftp_selected == Some(*index);
                    let icon = if entry.is_dir { "[D]" } else { "[F]" };
                    let text = format!("{icon} {}", entry.name);
                    ui.horizontal(|ui| {
                        let response = ui.selectable_label(selected_now, text);
                        if response.clicked() {
                            selected = Some(*index);
                        }
                        if response.double_clicked() {
                            if entry.is_dir {
                                open_dir = Some(entry.path.clone());
                            } else {
                                download_file = Some(entry.clone());
                            }
                        }
                        response.context_menu(|ui| {
                            if entry.is_dir {
                                if ui.button("进入目录").clicked() {
                                    open_dir = Some(entry.path.clone());
                                    ui.close();
                                }
                            } else if ui.button("下载").clicked() {
                                download_file = Some(entry.clone());
                                ui.close();
                            }
                            if ui.button("删除").clicked() {
                                delete = Some((entry.path.clone(), entry.is_dir));
                                ui.close();
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(time) = entry.modified {
                                ui.label(egui::RichText::new(format_time(time)).small().weak());
                            }
                            ui.label(egui::RichText::new(format_size(entry.size)).small().weak());
                        });
                    });
                }
            });
        if let Some(index) = selected {
            self.sftp_selected = Some(index);
        }
        if let Some(entry) = download_file {
            self.download_entry(entry);
        }
        if let Some(path) = open_dir {
            self.sftp_path = path;
            self.request_list();
        }
        if let Some((path, is_dir)) = delete {
            self.delete_confirm = Some((path, is_dir));
        }

        ui.separator();
        let delete_target = self.delete_confirm.clone();
        if let Some((path, is_dir)) = delete_target {
            ui.colored_label(
                egui::Color32::LIGHT_RED,
                format!(
                    "确认删除 {path}？{}",
                    if is_dir {
                        "（目录必须为空）"
                    } else {
                        ""
                    }
                ),
            );
            ui.horizontal(|ui| {
                if ui.button("确认删除").clicked() {
                    self.request_delete(path.clone(), is_dir);
                }
                if ui.button("取消").clicked() {
                    self.delete_confirm = None;
                }
            });
        }
        if let Some((label, done, total)) = &self.sftp_transfer {
            let fraction = if *total > 0 {
                (*done as f32 / *total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(fraction).text(format!("{label} {done} / {total} B")));
        }
        if !self.sftp_message.is_empty() {
            ui.colored_label(egui::Color32::LIGHT_GREEN, &self.sftp_message);
        }
        if let Some(error) = &self.sftp_error {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        }

        ui.horizontal(|ui| {
            ui.checkbox(&mut self.sftp_overwrite, "覆盖同名文件");
            if ui.button("删除选中").clicked()
                && let Some(index) = self.sftp_selected
                && let Some(entry) = self.sftp_entries.get(index)
            {
                self.delete_confirm = Some((entry.path.clone(), entry.is_dir));
            }
        });
        ui.label("上传本机文件");
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 64.0).max(120.0);
            ui.add_sized(
                [width, 22.0],
                egui::TextEdit::singleline(&mut self.upload_path).hint_text("/home/user/a.bin"),
            );
            if ui
                .add_enabled(self.sftp_busy.is_none(), egui::Button::new("上传"))
                .clicked()
            {
                self.request_upload();
            }
        });
        ui.label("下载到本机目录");
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 64.0).max(120.0);
            ui.add_sized(
                [width, 22.0],
                egui::TextEdit::singleline(&mut self.download_dir).hint_text("downloads"),
            );
            if ui
                .add_enabled(self.sftp_busy.is_none(), egui::Button::new("下载"))
                .clicked()
            {
                self.request_download_selected();
            }
        });
        ui.label(
            egui::RichText::new("双击目录进入；双击文件直接下载；右键可删除。")
                .small()
                .weak(),
        );
    }

    fn terminal_split(&mut self, ui: &mut egui::Ui) {
        let height = ui.available_height();
        let min_left = 360.0;
        let min_right = 300.0;
        let available = ui.available_width();
        self.sftp_width = self
            .sftp_width
            .clamp(min_right, (available - min_left).max(min_right));
        let left_width = (available - self.sftp_width - 8.0).max(min_left);

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(left_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    self.terminal_body(ui);
                },
            );

            let separator = ui
                .allocate_exact_size(egui::vec2(8.0, height), egui::Sense::drag())
                .1;
            if separator.dragged() {
                self.sftp_width -= separator.drag_delta().x;
            }
            if separator.hovered() || separator.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }

            ui.allocate_ui_with_layout(
                egui::vec2(self.sftp_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::same(4))
                        .show(ui, |ui| {
                            self.files_panel(ui);
                        });
                },
            );
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_serial();
        self.poll_ssh();
        self.top_bar(ctx);
        if self.tab == MainTab::Serial {
            self.serial_panel(ctx);
            self.serial_send_panel(ctx);
        }
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            MainTab::Serial => self.serial_page(ui),
            MainTab::Terminal => {
                self.ssh_connection_bar(ui);
                self.terminal_split(ui);
            }
        });
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.settings.save();
    }
}

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Medium.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-DemiLight.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk".into(), egui::FontData::from_owned(bytes).into());
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, "cjk".into());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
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
        Some(i) => trimmed[..i].to_string(),
        None => ".".into(),
    }
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_time(timestamp: u32) -> String {
    chrono::DateTime::from_timestamp(timestamp as i64, 0)
        .map(|time| time.format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn truncate_chars(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    let mut cut = text.len() - limit / 2;
    while cut < text.len() && !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

fn clear_last_terminal_line(text: &mut String) {
    if text.ends_with('\n') {
        return;
    }
    if let Some(position) = text.rfind('\n') {
        text.truncate(position + 1);
    } else {
        text.clear();
    }
}

fn apply_terminal_text(output: &mut String, cr_pending: &mut bool, text: &str) {
    for ch in text.chars() {
        match ch {
            '\r' => *cr_pending = true,
            '\n' => {
                output.push('\n');
                *cr_pending = false;
            }
            '\u{8}' if !output.ends_with('\n') => {
                let _ = output.pop();
            }
            '\u{8}' => {}
            _ => {
                if *cr_pending {
                    clear_last_terminal_line(output);
                    *cr_pending = false;
                }
                output.push(ch);
            }
        }
    }
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for code in chars.by_ref() {
                        if ('@'..='~').contains(&code) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    for code in chars.by_ref() {
                        if code == '\u{7}' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            output.push(ch);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parent_paths() {
        assert_eq!(remote_parent("/tmp/upload"), "/tmp");
        assert_eq!(remote_parent("/tmp/"), "/");
        assert_eq!(remote_parent("/"), "/");
        assert_eq!(remote_parent("."), ".");
        assert_eq!(remote_parent("relative"), ".");
    }
    #[test]
    fn terminal_backspace_and_cr() {
        let mut out = String::new();
        let mut cr = false;
        apply_terminal_text(&mut out, &mut cr, "p");
        apply_terminal_text(&mut out, &mut cr, "\u{8}pwd");
        assert_eq!(out, "pwd");
        apply_terminal_text(&mut out, &mut cr, "\rnew");
        assert_eq!(out, "new");
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m"), "red");
    }
}
