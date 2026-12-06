use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serialport::{DataBits, FlowControl, Parity, StopBits};

use crate::config::{FlowControlSetting, ParitySetting, SerialSettings};
use crate::console_login::{ConsoleLogin, LoginAction};

#[derive(Debug, Clone)]
pub struct PortInfo {
    pub name: String,
    pub description: String,
}

impl PortInfo {
    pub fn label(&self) -> String {
        if self.description.is_empty() {
            self.name.clone()
        } else {
            format!("{} — {}", self.name, self.description)
        }
    }
}

pub fn list_ports() -> Vec<PortInfo> {
    let mut ports = match serialport::available_ports() {
        Ok(ports) => ports,
        Err(error) => {
            eprintln!("枚举串口失败：{error}");
            return Vec::new();
        }
    };

    ports.sort_by(|a, b| port_sort_key(&a.port_name).cmp(&port_sort_key(&b.port_name)));
    ports
        .into_iter()
        .map(|port| {
            let description = match port.port_type {
                serialport::SerialPortType::UsbPort(info) => {
                    let mut parts = Vec::new();
                    if let Some(product) = info.product.filter(|value| !value.trim().is_empty()) {
                        parts.push(product);
                    } else if let Some(manufacturer) =
                        info.manufacturer.filter(|value| !value.trim().is_empty())
                    {
                        parts.push(manufacturer);
                    }
                    if let Some(serial) =
                        info.serial_number.filter(|value| !value.trim().is_empty())
                    {
                        parts.push(format!("SN:{serial}"));
                    }
                    if parts.is_empty() {
                        parts.push(format!("USB {:04X}:{:04X}", info.vid, info.pid));
                    }
                    parts.join(" · ")
                }
                serialport::SerialPortType::PciPort => "PCI 串口".to_owned(),
                serialport::SerialPortType::BluetoothPort => "蓝牙串口".to_owned(),
                serialport::SerialPortType::Unknown => String::new(),
            };
            PortInfo {
                name: port.port_name,
                description,
            }
        })
        .collect()
}

fn port_sort_key(name: &str) -> (u32, String) {
    let digits_start = name
        .char_indices()
        .rfind(|(_, c)| !c.is_ascii_digit())
        .map_or(0, |(index, c)| index + c.len_utf8());
    let prefix = &name[..digits_start];
    let number = name[digits_start..].parse::<u32>().unwrap_or(u32::MAX);
    (number, prefix.to_owned())
}

pub enum SerialCommand {
    Write(Vec<u8>),
    SetDtr(bool),
    SetRts(bool),
    Shutdown,
}

pub enum SerialEvent {
    Received(Vec<u8>),
    Sent(usize),
    Closed(Option<String>),
}

pub struct SerialConnection {
    command_tx: Sender<SerialCommand>,
    event_rx: Receiver<SerialEvent>,
    worker: Option<JoinHandle<()>>,
}

impl SerialConnection {
    pub fn open(settings: &SerialSettings, dtr: bool, rts: bool) -> Result<Self> {
        Self::open_with_login(settings, dtr, rts, None)
    }

    pub fn open_with_login(
        settings: &SerialSettings,
        dtr: bool,
        rts: bool,
        login: Option<ConsoleLogin>,
    ) -> Result<Self> {
        if settings.port.trim().is_empty() {
            return Err(anyhow!("请先选择串口"));
        }

        let parity = match settings.parity {
            ParitySetting::None => Parity::None,
            ParitySetting::Odd => Parity::Odd,
            ParitySetting::Even => Parity::Even,
        };
        let stop_bits = match settings.stop_bits {
            1 => StopBits::One,
            2 => StopBits::Two,
            _ => return Err(anyhow!("不支持的停止位：{}", settings.stop_bits)),
        };
        let data_bits = match settings.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            8 => DataBits::Eight,
            _ => return Err(anyhow!("不支持的数据位：{}", settings.data_bits)),
        };
        let flow_control = match settings.flow_control {
            FlowControlSetting::None => FlowControl::None,
            FlowControlSetting::RtsCts => FlowControl::Hardware,
            FlowControlSetting::XOnXOff => FlowControl::Software,
        };

        let port = serialport::new(settings.port.trim(), settings.baud_rate)
            .data_bits(data_bits)
            .stop_bits(stop_bits)
            .parity(parity)
            .flow_control(flow_control)
            .timeout(Duration::from_millis(30))
            .open()
            .with_context(|| format!("无法打开 {}，请检查设备连接及占用情况", settings.port))?;

        let mut write_port = port.try_clone().context("无法克隆串口句柄")?;
        if let Err(error) = write_port.write_data_terminal_ready(dtr) {
            eprintln!("设置 DTR 失败：{error}");
        }
        if let Err(error) = write_port.write_request_to_send(rts) {
            eprintln!("设置 RTS 失败：{error}");
        }

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let port_name = settings.port.clone();

        let worker = thread::Builder::new()
            .name(format!("serial-{port_name}"))
            .spawn(move || {
                serial_worker(port, write_port, command_rx, event_tx, login);
            })
            .context("无法创建串口收发线程")?;

        Ok(Self {
            command_tx,
            event_rx,
            worker: Some(worker),
        })
    }

    pub fn send(&self, bytes: Vec<u8>) -> Result<()> {
        self.command_tx
            .send(SerialCommand::Write(bytes))
            .map_err(|_| anyhow!("串口线程已停止"))
    }

    pub fn set_dtr(&self, enabled: bool) {
        let _ = self.command_tx.send(SerialCommand::SetDtr(enabled));
    }

    pub fn set_rts(&self, enabled: bool) {
        let _ = self.command_tx.send(SerialCommand::SetRts(enabled));
    }

    pub fn try_recv(&self) -> Result<SerialEvent, TryRecvError> {
        self.event_rx.try_recv()
    }

    pub fn close(&mut self) {
        let _ = self.command_tx.send(SerialCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for SerialConnection {
    fn drop(&mut self) {
        self.close();
    }
}

fn serial_worker(
    mut read_port: Box<dyn serialport::SerialPort>,
    mut write_port: Box<dyn serialport::SerialPort>,
    command_rx: Receiver<SerialCommand>,
    event_tx: Sender<SerialEvent>,
    mut login: Option<ConsoleLogin>,
) {
    let mut buffer = [0_u8; 16 * 1024];

    loop {
        loop {
            match command_rx.try_recv() {
                Ok(SerialCommand::Write(bytes)) => {
                    if let Err(error) = write_port.write_all(&bytes) {
                        let _ =
                            event_tx.send(SerialEvent::Closed(Some(format!("发送失败：{error}"))));
                        return;
                    }
                    let _ = write_port.flush();
                    if event_tx.send(SerialEvent::Sent(bytes.len())).is_err() {
                        return;
                    }
                }
                Ok(SerialCommand::SetDtr(enabled)) => {
                    if let Err(error) = write_port.write_data_terminal_ready(enabled) {
                        eprintln!("设置 DTR 失败：{error}");
                    }
                }
                Ok(SerialCommand::SetRts(enabled)) => {
                    if let Err(error) = write_port.write_request_to_send(enabled) {
                        eprintln!("设置 RTS 失败：{error}");
                    }
                }
                Ok(SerialCommand::Shutdown) => {
                    let _ = event_tx.send(SerialEvent::Closed(None));
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        match read_port.read(&mut buffer) {
            Ok(0) => {
                thread::sleep(Duration::from_millis(5));
            }
            Ok(count) => {
                let bytes = &buffer[..count];
                if let Some(state) = login.as_mut() {
                    match state.observe(bytes) {
                        LoginAction::Write(credentials) | LoginAction::WriteSecret(credentials) => {
                            if write_port.write_all(&credentials).is_err() {
                                let _ = event_tx.send(SerialEvent::Closed(Some(
                                    "自动登录时写入串口失败".to_owned(),
                                )));
                                return;
                            }
                            let _ = write_port.flush();
                        }
                        LoginAction::Finished => {
                            login = None;
                        }
                        LoginAction::None => {}
                    }
                }
                if event_tx
                    .send(SerialEvent::Received(bytes.to_vec()))
                    .is_err()
                {
                    return;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                let _ = event_tx.send(SerialEvent::Closed(Some(format!("串口读取失败：{error}"))));
                return;
            }
        }
    }
}
