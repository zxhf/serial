use crate::config::{self, Settings};
use crate::serial::{self, ParityMode, SerialCommand, SerialEvent, SerialHandle};
use crate::ssh::{
    self, RemoteEntry, SftpEvent, SftpRequest, SshCommand, SshConfig, SshEvent, SshHandle,
};
use eframe::egui;
use egui::{Align, Color32, FontId, Id, Key, Layout, RichText, Sense, pos2, vec2};
use std::collections::HashSet;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

const COMMANDS: &[&str] = &[
    "ls",
    "cd",
    "pwd",
    "cat",
    "cp",
    "mv",
    "rm",
    "mkdir",
    "rmdir",
    "touch",
    "echo",
    "grep",
    "find",
    "chmod",
    "chown",
    "tar",
    "unzip",
    "zip",
    "gzip",
    "ps",
    "top",
    "htop",
    "kill",
    "killall",
    "df",
    "du",
    "free",
    "uname",
    "whoami",
    "id",
    "hostname",
    "hostnamectl",
    "date",
    "uptime",
    "systemctl",
    "journalctl",
    "service",
    "apt",
    "apt-get",
    "yum",
    "dnf",
    "docker",
    "docker-compose",
    "git",
    "vim",
    "vi",
    "nano",
    "less",
    "more",
    "head",
    "tail",
    "wc",
    "sort",
    "uniq",
    "awk",
    "sed",
    "wget",
    "curl",
    "ping",
    "ifconfig",
    "ip",
    "netstat",
    "ss",
    "route",
    "reboot",
    "shutdown",
    "poweroff",
    "exit",
    "logout",
    "clear",
    "history",
    "env",
    "export",
    "source",
    "ssh",
    "scp",
    "rsync",
    "python3",
    "python",
    "node",
    "java",
    "make",
    "cargo",
    "mount",
    "umount",
    "lsblk",
    "fdisk",
    "useradd",
    "passwd",
    "crontab",
    "nload",
    "iftop",
];

const PATH_COMMANDS: &[&str] = &[
    "cd", "ls", "cat", "cp", "mv", "rm", "mkdir", "rmdir", "touch", "chmod", "chown", "tar",
    "unzip", "zip", "vim", "vi", "nano", "less", "more", "head", "tail", "find", "scp", "rsync",
    "du", "stat", "file", "grep", "source", "python3", "python",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Serial,
    Ssh,
}

#[derive(Clone)]
struct Completion {
    display: String,
    insert: String,
    is_dir: bool,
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

    // SSH
    ssh_password: String,
    ssh_handle: Option<SshHandle>,
    ssh_tx: Sender<SshEvent>,
    ssh_rx: Receiver<SshEvent>,
    ssh_status: String,
    ssh_connected: bool,
    ssh_output: String,
    ssh_input: String,
    cursor_pos: usize,
    terminal_focus: bool,
    focus_terminal: u8,
    cr_pending: bool,
    history: Vec<String>,
    history_index: Option<usize>,

    // 联想（仅在按下 Tab 后显示，直接绘制在输入内容后面）
    completions: Vec<Completion>,
    completion_index: Option<usize>,
    completion_visible: bool,
    completion_pending: bool,
    completion_list_id: Option<u64>,
    completion_dir: String,
    completion_entries: Vec<RemoteEntry>,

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
            ssh_password: "root".into(),
            ssh_handle: None,
            ssh_tx,
            ssh_rx,
            ssh_status: "未连接".into(),
            ssh_connected: false,
            ssh_output: String::new(),
            ssh_input: String::new(),
            cursor_pos: 0,
            terminal_focus: false,
            focus_terminal: 0,
            cr_pending: false,
            history: Vec::new(),
            history_index: None,
            completions: Vec::new(),
            completion_index: None,
            completion_visible: false,
            completion_pending: false,
            completion_list_id: None,
            completion_dir: String::new(),
            completion_entries: Vec::new(),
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

    fn poll_ssh(&mut self) {
        while let Ok(event) = self.ssh_rx.try_recv() {
            match event {
                SshEvent::Status(msg) => {
                    if msg == "已连接" {
                        self.ssh_connected = true;
                        self.focus_terminal = 3;
                        self.ssh_output.clear();
                        self.cr_pending = false;
                        self.request_list(".".into());
                    } else if msg == "已断开" || msg == "连接已关闭" || msg.starts_with("连接失败")
                    {
                        self.ssh_connected = false;
                        self.ssh_handle = None;
                        self.sftp_busy = None;
                        self.sftp_progress = None;
                        self.sftp_entries.clear();
                        self.completions.clear();
                        self.completion_index = None;
                        self.completion_visible = false;
                    }
                    self.ssh_status = msg;
                }
                SshEvent::Output(text) => {
                    self.consume_output(&text);
                }
                SshEvent::Sftp(event) => self.handle_sftp_event(event),
                SshEvent::Disconnected => {
                    self.ssh_connected = false;
                    self.ssh_handle = None;
                    self.sftp_busy = None;
                    self.sftp_progress = None;
                }
            }
        }
    }

    fn consume_output(&mut self, text: &str) {
        if text.contains("\x1b[2J") || text.contains("\x1b[H\x1b[2J") {
            self.ssh_output.clear();
            self.cr_pending = false;
        }
        let clean = strip_ansi(text);
        apply_terminal_text(&mut self.ssh_output, &mut self.cr_pending, &clean);
        if self.ssh_output.len() > 400_000 {
            let mut cut = self.ssh_output.len() - 200_000;
            cut = floor_char_boundary(&self.ssh_output, cut);
            self.ssh_output.drain(..cut);
        }
    }

    fn handle_sftp_event(&mut self, event: SftpEvent) {
        match event {
            SftpEvent::Listed { id, path, entries } => {
                if self.completion_list_id == Some(id) {
                    self.completion_list_id = None;
                    self.completion_entries = entries.clone();
                }
                if self.sftp_busy == Some(id) {
                    self.sftp_busy = None;
                    self.sftp_path = path.clone();
                    self.sftp_entries = entries.clone();
                    self.sftp_selected = None;
                    self.sftp_error = None;
                    if self.completion_dir == path {
                        self.completion_entries = entries;
                    }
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
                if self.completion_list_id == Some(id) {
                    self.completion_list_id = None;
                    self.completion_entries.clear();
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

    // ---------------- SSH ----------------

    fn ssh_connect(&mut self) {
        if self.ssh_connected || self.ssh_handle.is_some() {
            return;
        }
        if self.settings.ssh.host.trim().is_empty() {
            self.ssh_status = "请填写主机地址".into();
            return;
        }
        if self.settings.ssh.username.trim().is_empty() {
            self.ssh_status = "请填写用户名".into();
            return;
        }
        self.ssh_output.clear();
        self.ssh_input.clear();
        self.cursor_pos = 0;
        self.cr_pending = false;
        self.completions.clear();
        self.completion_index = None;
        self.completion_visible = false;
        self.ssh_status = "正在连接…".into();
        let config = SshConfig {
            host: self.settings.ssh.host.trim().to_string(),
            port: self.settings.ssh.port,
            username: self.settings.ssh.username.trim().to_string(),
            password: self.ssh_password.clone(),
        };
        self.ssh_handle = Some(ssh::spawn(config, self.ssh_tx.clone()));
    }

    fn ssh_disconnect(&mut self) {
        if let Some(handle) = &self.ssh_handle {
            handle.send(SshCommand::Disconnect);
        }
        self.ssh_handle = None;
        self.ssh_connected = false;
        self.ssh_status = "已断开".into();
    }

    fn ssh_send_raw(&self, data: Vec<u8>) {
        if let Some(handle) = &self.ssh_handle {
            handle.send(SshCommand::Write(data));
        }
    }

    fn ssh_connection_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("主机");
            ui.add_enabled_ui(!self.ssh_connected, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.ssh.host)
                        .desired_width(130.0)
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
                    egui::TextEdit::singleline(&mut self.settings.ssh.username).desired_width(80.0),
                );
                ui.label("密码");
                ui.add(
                    egui::TextEdit::singleline(&mut self.ssh_password)
                        .password(true)
                        .desired_width(80.0),
                );
            });
            if self.ssh_connected {
                if ui.button("断开").clicked() {
                    self.ssh_disconnect();
                }
            } else if ui.button("连接").clicked() {
                self.ssh_connect();
            }
            ui.separator();
            ui.checkbox(&mut self.settings.ssh.show_sftp, "文件管理器");
            let color = if self.ssh_connected {
                Color32::from_rgb(120, 200, 120)
            } else if self.ssh_status.contains("失败") || self.ssh_status.contains("超时") {
                Color32::from_rgb(230, 120, 120)
            } else {
                Color32::from_gray(160)
            };
            ui.colored_label(color, &self.ssh_status);
        });
        ui.add_space(3.0);
    }

    fn terminal_ui(&mut self, ui: &mut egui::Ui) {
        let term_id = Id::new("ssh_terminal_area");
        let area = ui.available_rect_before_wrap();
        let _ = ui.interact(area, term_id, Sense::click());
        let clicked = ui.ctx().input(|i| i.pointer.primary_clicked());
        if clicked
            && let Some(pos) = ui.ctx().input(|i| i.pointer.interact_pos())
            && area.contains(pos)
        {
            ui.memory_mut(|m| m.request_focus(term_id));
            self.terminal_focus = true;
            self.focus_terminal = 0;
        }
        if self.focus_terminal > 0 {
            ui.memory_mut(|m| m.request_focus(term_id));
            self.focus_terminal -= 1;
            self.terminal_focus = true;
        }
        let focused = ui.memory(|m| m.has_focus(term_id));
        if let Some(other) = ui.memory(|m| m.focused())
            && other != term_id
        {
            self.terminal_focus = false;
        }
        if focused {
            self.terminal_focus = true;
        }

        if self.terminal_focus {
            self.handle_terminal_input(ui);
            if self.completion_visible {
                self.update_completions();
            }
        }

        egui::Frame::new()
            .fill(Color32::from_rgb(16, 18, 22))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.ssh_output.is_empty() {
                            ui.colored_label(
                                Color32::from_gray(110),
                                "连接后即可在此直接输入命令。点击页面任意位置即可聚焦输入。",
                            );
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.ssh_output)
                                        .monospace()
                                        .size(13.0)
                                        .color(Color32::from_rgb(210, 220, 230)),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                        self.draw_prompt(ui);
                    });
            });

        // 底部提示
        ui.horizontal(|ui| {
            ui.small(
                RichText::new("Tab 显示/补全候选 · ↑↓ 切换候选或历史 · Enter 执行 · Esc 关闭候选 · Ctrl+C 中断")
                    .color(Color32::from_gray(110)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = if self.ssh_connected {
                    "已连接"
                } else {
                    "未连接"
                };
                let color = if self.ssh_connected {
                    Color32::from_rgb(120, 200, 120)
                } else {
                    Color32::from_gray(140)
                };
                ui.small(RichText::new(hint).color(color));
            });
        });
    }

    fn draw_prompt(&mut self, ui: &mut egui::Ui) {
        let font = FontId::monospace(13.0);
        let line_height = 20.0;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), line_height), Sense::click());
        if response.clicked() {
            self.terminal_focus = true;
            self.focus_terminal = 3;
            ui.memory_mut(|m| m.request_focus(Id::new("ssh_terminal_area")));
        }

        let painter = ui.painter().with_clip_rect(rect);
        let prompt_color = Color32::from_rgb(120, 210, 140);
        let input_color = Color32::from_rgb(225, 232, 240);

        let prefix = "$ ";
        let full = format!("{prefix}{}", self.ssh_input);
        let galley = ui
            .painter()
            .layout_no_wrap(full.clone(), font.clone(), input_color);
        let cursor_galley = ui.painter().layout_no_wrap(
            format!("{prefix}{}", &self.ssh_input[..self.cursor_pos]),
            font.clone(),
            input_color,
        );
        let cursor_x = cursor_galley.size().x;
        let max_width = (rect.width() - 8.0).max(10.0);
        let offset = (cursor_x + 2.0 - max_width).max(0.0);

        let text_pos = pos2(rect.left() - offset, rect.top() + 2.0);
        let input_width = galley.size().x;
        painter.galley(text_pos, galley, input_color);
        // 美元符号单独着色，覆盖在文字上
        let prompt_galley =
            ui.painter()
                .layout_no_wrap(prefix.to_string(), font.clone(), prompt_color);
        painter.galley(text_pos, prompt_galley, prompt_color);

        // Tab 候选：直接跟在已输入内容后面，不使用弹窗。
        let token_start = token_start(&self.ssh_input, self.cursor_pos);
        let token = &self.ssh_input[token_start..self.cursor_pos];
        let mut ghost = String::new();
        let mut ghost_color = Color32::from_gray(125);
        let mut ghost_note = String::new();
        if self.completion_visible && self.cursor_pos == self.ssh_input.len() {
            if let Some(index) = self.completion_index {
                if let Some(item) = self.completions.get(index) {
                    ghost = item
                        .insert
                        .strip_prefix(token)
                        .unwrap_or(&item.insert)
                        .to_string();
                    ghost_color = Color32::from_rgb(140, 200, 255);
                    ghost_note = format!("  [{}/{}]", index + 1, self.completions.len());
                }
            } else if !self.completions.is_empty() {
                let inserts: Vec<String> =
                    self.completions.iter().map(|c| c.insert.clone()).collect();
                let common = common_prefix(&inserts);
                if common.len() > token.len() {
                    ghost = common[token.len()..].to_string();
                    if self.completions.len() > 1 {
                        ghost_note = format!("  ({} 个候选)", self.completions.len());
                    }
                } else if self.completions.len() > 1 {
                    ghost_note = format!(
                        "  {} 个候选：{}（Tab 切换，↑↓ 选择）",
                        self.completions.len(),
                        self.completions
                            .iter()
                            .take(4)
                            .map(|c| c.display.as_str())
                            .collect::<Vec<_>>()
                            .join("  ·  ")
                    );
                } else if let Some(item) = self.completions.first() {
                    ghost = item
                        .insert
                        .strip_prefix(token)
                        .unwrap_or(&item.insert)
                        .to_string();
                    ghost_color = Color32::from_rgb(140, 200, 255);
                }
            } else if self.completion_pending {
                ghost_note = "  正在读取远端目录…".to_string();
            } else {
                ghost_note = "  （无匹配候选）".to_string();
            }
        }

        let input_end_x = text_pos.x + input_width;
        let ghost_x = input_end_x + if self.terminal_focus { 8.0 } else { 2.0 };
        if !ghost.is_empty() {
            let ghost_galley =
                ui.painter()
                    .layout_no_wrap(ghost.clone(), font.clone(), ghost_color);
            painter.galley(pos2(ghost_x, text_pos.y), ghost_galley, ghost_color);
        }
        if !ghost_note.is_empty() {
            let note_color = Color32::from_gray(105);
            let note_galley = ui
                .painter()
                .layout_no_wrap(ghost_note, font.clone(), note_color);
            let note_x = ghost_x
                + if ghost.is_empty() {
                    0.0
                } else {
                    ui.painter()
                        .layout_no_wrap(ghost, font.clone(), ghost_color)
                        .size()
                        .x
                };
            painter.galley(pos2(note_x, text_pos.y), note_galley, note_color);
        }

        if self.ssh_input.is_empty() && !self.completion_visible {
            let hint_galley = ui.painter().layout_no_wrap(
                "输入命令…".to_string(),
                FontId::monospace(13.0),
                Color32::from_gray(95),
            );
            painter.galley(
                pos2(text_pos.x + cursor_x, text_pos.y),
                hint_galley,
                Color32::from_gray(95),
            );
        }

        let blink = (ui.ctx().input(|i| i.time) * 2.0) as i64 % 2 == 0;
        if self.terminal_focus && blink {
            let cursor_pos = pos2(rect.left() + cursor_x - offset, rect.top() + 2.0);
            let cursor = egui::Rect::from_min_size(cursor_pos, vec2(7.5, 16.0));
            painter.rect_filled(cursor, 0.0, Color32::from_rgb(200, 220, 255));
            if self.cursor_pos < self.ssh_input.len() {
                let ch = self.ssh_input[self.cursor_pos..]
                    .chars()
                    .next()
                    .unwrap_or(' ')
                    .to_string();
                let ch_galley = ui.painter().layout_no_wrap(
                    ch,
                    FontId::monospace(13.0),
                    Color32::from_rgb(20, 24, 30),
                );
                painter.galley(pos2(cursor_pos.x, cursor_pos.y), ch_galley, Color32::BLACK);
            }
        }
    }

    // ---------------- 终端输入 ----------------

    fn handle_terminal_input(&mut self, ui: &egui::Ui) {
        let events = ui.ctx().input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Text(text) => {
                    let filtered: String = text
                        .chars()
                        .filter(|c| !c.is_control() || *c == '\t')
                        .collect();
                    if !filtered.is_empty() {
                        self.insert_text(&filtered);
                        self.completion_index = None;
                        self.completion_visible = false;
                    }
                }
                egui::Event::Paste(text) => {
                    let filtered: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !filtered.is_empty() {
                        self.insert_text(&filtered);
                        self.completion_index = None;
                        self.completion_visible = false;
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let handled = self.handle_key(key, modifiers);
                    if handled {
                        // 已处理
                    }
                }
                _ => {}
            }
        }
    }

    fn handle_key(&mut self, key: Key, modifiers: egui::Modifiers) -> bool {
        match key {
            Key::Enter => {
                if let Some(index) = self.completion_index {
                    self.accept_completion(index);
                } else {
                    self.submit_line();
                }
                true
            }
            Key::Tab => {
                if self.completion_visible && !self.completions.is_empty() {
                    if let Some(index) = self.completion_index {
                        self.accept_completion(index);
                    } else if self.completions.len() == 1 {
                        self.accept_completion(0);
                    } else {
                        let inserts: Vec<String> =
                            self.completions.iter().map(|c| c.insert.clone()).collect();
                        let prefix = common_prefix(&inserts);
                        let start = token_start(&self.ssh_input, self.cursor_pos);
                        let current = &self.ssh_input[start..self.cursor_pos];
                        if prefix.len() > current.len() {
                            self.replace_token(&prefix);
                            self.completion_visible = true;
                            self.update_completions();
                        } else {
                            self.completion_index = Some(0);
                        }
                    }
                } else {
                    self.completion_visible = true;
                    self.completion_index = None;
                    self.completion_pending = true;
                    self.update_completions();
                    if self.completions.len() == 1 {
                        self.accept_completion(0);
                    }
                }
                // egui 默认会把 Tab 用于切换控件焦点，这里确保焦点留在终端。
                self.focus_terminal = 2;
                true
            }
            Key::ArrowUp => {
                if self.completion_visible && !self.completions.is_empty() {
                    let len = self.completions.len().min(9);
                    let next = match self.completion_index {
                        None => len - 1,
                        Some(0) => len - 1,
                        Some(i) => i - 1,
                    };
                    self.completion_index = Some(next);
                } else {
                    self.history_previous();
                }
                true
            }
            Key::ArrowDown => {
                if self.completion_visible && !self.completions.is_empty() {
                    let len = self.completions.len().min(9);
                    let next = match self.completion_index {
                        Some(i) if i + 1 >= len => 0,
                        Some(i) => i + 1,
                        None => 0,
                    };
                    self.completion_index = Some(next);
                } else {
                    self.history_next();
                }
                true
            }
            Key::ArrowLeft => {
                if !modifiers.ctrl {
                    self.cursor_pos = prev_boundary(&self.ssh_input, self.cursor_pos);
                    self.completion_index = None;
                    self.completion_visible = false;
                } else {
                    self.cursor_pos = word_left(&self.ssh_input, self.cursor_pos);
                    self.completion_index = None;
                    self.completion_visible = false;
                }
                true
            }
            Key::ArrowRight => {
                if !modifiers.ctrl {
                    self.cursor_pos = next_boundary(&self.ssh_input, self.cursor_pos);
                    self.completion_index = None;
                    self.completion_visible = false;
                } else {
                    self.cursor_pos = word_right(&self.ssh_input, self.cursor_pos);
                    self.completion_index = None;
                    self.completion_visible = false;
                }
                true
            }
            Key::Home => {
                self.cursor_pos = 0;
                self.completion_index = None;
                self.completion_visible = false;
                true
            }
            Key::End => {
                self.cursor_pos = self.ssh_input.len();
                self.completion_index = None;
                self.completion_visible = false;
                true
            }
            Key::Backspace => {
                if modifiers.ctrl {
                    let start = word_left(&self.ssh_input, self.cursor_pos);
                    self.ssh_input.replace_range(start..self.cursor_pos, "");
                    self.cursor_pos = start;
                } else if self.cursor_pos > 0 {
                    let prev = prev_boundary(&self.ssh_input, self.cursor_pos);
                    self.ssh_input.replace_range(prev..self.cursor_pos, "");
                    self.cursor_pos = prev;
                }
                self.completion_index = None;
                self.completion_visible = false;
                true
            }
            Key::Delete => {
                if self.cursor_pos < self.ssh_input.len() {
                    let next = next_boundary(&self.ssh_input, self.cursor_pos);
                    self.ssh_input.replace_range(self.cursor_pos..next, "");
                }
                self.completion_index = None;
                self.completion_visible = false;
                true
            }
            Key::Escape => {
                self.completion_index = None;
                self.completion_visible = false;
                self.completions.clear();
                true
            }
            Key::C if modifiers.ctrl => {
                self.ssh_send_raw(vec![3]);
                self.ssh_output.push_str("^C\n");
                self.ssh_input.clear();
                self.cursor_pos = 0;
                self.completion_index = None;
                self.completion_visible = false;
                true
            }
            Key::L if modifiers.ctrl => {
                self.ssh_output.clear();
                self.cr_pending = false;
                true
            }
            Key::U if modifiers.ctrl => {
                self.ssh_input.clear();
                self.cursor_pos = 0;
                self.completion_index = None;
                self.completion_visible = false;
                true
            }
            Key::D if modifiers.ctrl => {
                if self.ssh_input.is_empty() {
                    self.ssh_send_raw(vec![4]);
                } else {
                    self.ssh_input.clear();
                    self.cursor_pos = 0;
                }
                true
            }
            Key::V if modifiers.ctrl => false,
            _ => false,
        }
    }

    fn insert_text(&mut self, text: &str) {
        let text = text.replace('\t', "    ");
        self.ssh_input.insert_str(self.cursor_pos, &text);
        self.cursor_pos += text.len();
    }

    fn replace_token(&mut self, new_token: &str) {
        let start = token_start(&self.ssh_input, self.cursor_pos);
        self.ssh_input
            .replace_range(start..self.cursor_pos, new_token);
        self.cursor_pos = start + new_token.len();
        self.completion_index = None;
    }

    fn accept_completion(&mut self, index: usize) {
        let Some(item) = self.completions.get(index).cloned() else {
            return;
        };
        let start = token_start(&self.ssh_input, self.cursor_pos);
        self.ssh_input
            .replace_range(start..self.cursor_pos, &item.insert);
        self.cursor_pos = start + item.insert.len();
        self.completion_index = None;
        self.completion_visible = false;
        self.completion_pending = false;
        self.completions.clear();
    }

    fn history_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_index = Some(index);
        self.ssh_input = self.history[index].clone();
        self.cursor_pos = self.ssh_input.len();
        self.completion_index = None;
        self.completion_visible = false;
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 >= self.history.len() {
            self.history_index = None;
            self.ssh_input.clear();
            self.cursor_pos = 0;
        } else {
            self.history_index = Some(index + 1);
            self.ssh_input = self.history[index + 1].clone();
            self.cursor_pos = self.ssh_input.len();
        }
        self.completion_index = None;
        self.completion_visible = false;
    }

    fn submit_line(&mut self) {
        let line = self.ssh_input.clone();
        self.ssh_input.clear();
        self.cursor_pos = 0;
        self.completion_index = None;
        self.completion_visible = false;
        self.completions.clear();
        self.history_index = None;

        if !self.ssh_connected {
            self.ssh_status = "未连接，请先连接 SSH".into();
            return;
        }
        if !self.ssh_output.is_empty() && !self.ssh_output.ends_with('\n') {
            self.ssh_output.push('\n');
        }
        if !line.trim().is_empty() {
            self.ssh_output.push_str(&format!("$ {line}\n"));
            self.history.push(line.clone());
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
        if line.trim() == "clear" {
            self.ssh_output.clear();
            self.cr_pending = false;
            return;
        }
        self.ssh_send_raw(format!("{line}\n").into_bytes());
    }

    fn update_completions(&mut self) {
        self.completions.clear();
        if self.cursor_pos != self.ssh_input.len() {
            return;
        }
        let start = token_start(&self.ssh_input, self.cursor_pos);
        let token = self.ssh_input[start..self.cursor_pos].to_string();
        let first_word = self.ssh_input[..start]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        let path_context =
            token.contains('/') || (start > 0 && PATH_COMMANDS.contains(&first_word.as_str()));

        if path_context {
            self.path_completions(&token);
        } else if !token.is_empty() {
            self.command_completions(&token);
        }
        if let Some(index) = self.completion_index
            && index >= self.completions.len()
        {
            self.completion_index = None;
        }
        if !self.completions.is_empty() {
            self.completion_pending = false;
        }
    }

    fn command_completions(&mut self, token: &str) {
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for command in COMMANDS {
            if command.starts_with(token) && seen.insert(*command) {
                items.push(Completion {
                    display: (*command).to_string(),
                    insert: format!("{command} "),
                    is_dir: false,
                });
            }
        }
        for entry in self.history.iter().rev() {
            if entry.starts_with(token) && seen.insert(entry.as_str()) {
                items.push(Completion {
                    display: entry.clone(),
                    insert: entry.clone(),
                    is_dir: false,
                });
            }
            if items.len() >= 40 {
                break;
            }
        }
        items.truncate(20);
        self.completions = items;
    }

    fn path_completions(&mut self, token: &str) {
        let display_dir = match token.rsplit_once('/') {
            Some((dir, _)) => format!("{dir}/"),
            None => String::new(),
        };
        let name_prefix = token.rsplit('/').next().unwrap_or(token).to_string();
        let list_path = if display_dir.starts_with("~/") || display_dir.is_empty() {
            ".".to_string()
        } else {
            let trimmed = display_dir.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_string()
            } else {
                trimmed.to_string()
            }
        };
        let display_insert_dir = if display_dir.is_empty() {
            String::new()
        } else {
            display_dir.clone()
        };

        let entries: Vec<RemoteEntry> = if self.completion_dir == list_path {
            self.completion_entries.clone()
        } else if self.sftp_path == list_path && !self.sftp_entries.is_empty() {
            self.sftp_entries.clone()
        } else {
            if self.completion_list_id.is_none() {
                let id = self.next_id();
                self.completion_list_id = Some(id);
                self.completion_dir = list_path.clone();
                self.completion_entries.clear();
                self.sftp_send(SftpRequest::List {
                    id,
                    path: list_path,
                });
            }
            return;
        };

        let mut items = Vec::new();
        for entry in entries {
            if !entry.name.starts_with(&name_prefix) {
                continue;
            }
            if entry.name.starts_with('.') && !name_prefix.starts_with('.') {
                continue;
            }
            let suffix = if entry.is_dir { "/" } else { "" };
            items.push(Completion {
                display: format!("{}{}{}", display_insert_dir, entry.name, suffix),
                insert: format!("{}{}{}", display_insert_dir, entry.name, suffix),
                is_dir: entry.is_dir,
            });
            if items.len() >= 30 {
                break;
            }
        }
        items.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.display.cmp(&b.display)));
        self.completions = items;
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
        if !self.ssh_connected {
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_serial();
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
                    .selectable_label(self.tab == Tab::Ssh, "SSH 终端")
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
                    .show(ctx, |ui| self.ssh_connection_bar(ui));
                if self.settings.ssh.show_sftp {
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

fn prev_boundary(s: &str, pos: usize) -> usize {
    if pos == 0 {
        return 0;
    }
    let mut index = pos - 1;
    while !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn next_boundary(s: &str, pos: usize) -> usize {
    if pos >= s.len() {
        return s.len();
    }
    let mut index = pos + 1;
    while index < s.len() && !s.is_char_boundary(index) {
        index += 1;
    }
    index.min(s.len())
}

fn word_left(s: &str, pos: usize) -> usize {
    let mut index = pos;
    let bytes = s.as_bytes();
    while index > 0 && bytes[index - 1].is_ascii_whitespace() {
        index -= 1;
    }
    while index > 0 && !bytes[index - 1].is_ascii_whitespace() {
        index -= 1;
    }
    index
}

fn word_right(s: &str, pos: usize) -> usize {
    let mut index = pos;
    let bytes = s.as_bytes();
    while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    index
}

fn token_start(s: &str, cursor: usize) -> usize {
    let mut start = cursor;
    for (index, ch) in s[..cursor].char_indices().rev() {
        if ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '(' | ')' | '`') {
            break;
        }
        start = index;
    }
    start
}

fn common_prefix(items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut prefix: Vec<char> = items[0].chars().collect();
    for item in &items[1..] {
        let chars: Vec<char> = item.chars().collect();
        let mut len = 0;
        while len < prefix.len() && len < chars.len() && prefix[len] == chars[len] {
            len += 1;
        }
        prefix.truncate(len);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

fn clear_last_line(output: &mut String) {
    if let Some(index) = output.rfind('\n') {
        output.truncate(index + 1);
    } else {
        output.clear();
    }
}

fn apply_terminal_text(output: &mut String, cr_pending: &mut bool, text: &str) {
    for ch in text.chars() {
        match ch {
            '\r' => *cr_pending = true,
            '\n' => {
                *cr_pending = false;
                output.push('\n');
            }
            '\x08' => {
                if *cr_pending {
                    *cr_pending = false;
                    clear_last_line(output);
                }
                output.pop();
            }
            '\t' => {
                if *cr_pending {
                    *cr_pending = false;
                    clear_last_line(output);
                }
                output.push_str("    ");
            }
            ch if (ch as u32) < 0x20 => {}
            ch => {
                if *cr_pending {
                    *cr_pending = false;
                    clear_last_line(output);
                }
                output.push(ch);
            }
        }
    }
}

fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' {
                            if chars.peek() == Some(&'\\') {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if ch != '\x07' {
            output.push(ch);
        }
    }
    output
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
    fn terminal_backspace_and_cr() {
        let mut out = String::new();
        let mut cr = false;
        apply_terminal_text(&mut out, &mut cr, "hello\r\n");
        assert_eq!(out, "hello\n");
        apply_terminal_text(&mut out, &mut cr, "p\x08pwd\n");
        assert_eq!(out, "hello\npwd\n");
        apply_terminal_text(&mut out, &mut cr, "abc\rXY");
        assert_eq!(out, "hello\npwd\nXY");
    }

    #[test]
    fn ansi_stripping_keeps_controls() {
        assert_eq!(strip_ansi("\x1b[31mred\x1b[0m\r\n"), "red\r\n");
        assert_eq!(strip_ansi("a\x1b[Kb"), "ab");
    }

    #[test]
    fn token_and_prefix() {
        assert_eq!(token_start("cd /root/do", 11), 3);
        assert_eq!(token_start("ls", 2), 0);
        let items = vec!["docker ".to_string(), "docker-compose ".to_string()];
        assert_eq!(common_prefix(&items), "docker");
    }

    #[test]
    fn boundary_helpers() {
        assert_eq!(prev_boundary("abc", 2), 1);
        assert_eq!(next_boundary("abc", 2), 3);
        assert_eq!(prev_boundary("中文", "中文".len()), 3);
        assert_eq!(next_boundary("中文", 0), 3);
    }
}
