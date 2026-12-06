use crate::config::{FlowControlSetting, ParitySetting, SerialSettings};
use crate::console_login::{ConsoleLogin, LoginAction};
use anyhow::{Context, Result, anyhow};
use serialport::{DataBits, FlowControl, Parity, StopBits};
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
        Ok(p) => p,
        Err(e) => {
            eprintln!("枚举串口失败：{e}");
            return Vec::new();
        }
    };
    ports.sort_by(|a, b| a.port_name.cmp(&b.port_name));
    ports
        .into_iter()
        .map(|p| {
            let description = match p.port_type {
                serialport::SerialPortType::UsbPort(i) => {
                    let mut parts = Vec::new();
                    if let Some(v) = i.product.filter(|v| !v.trim().is_empty()) {
                        parts.push(v);
                    } else if let Some(v) = i.manufacturer.filter(|v| !v.trim().is_empty()) {
                        parts.push(v);
                    }
                    if let Some(s) = i.serial_number.filter(|v| !v.trim().is_empty()) {
                        parts.push(format!("SN:{s}"));
                    }
                    if parts.is_empty() {
                        parts.push(format!("USB {:04X}:{:04X}", i.vid, i.pid));
                    }
                    parts.join(" · ")
                }
                serialport::SerialPortType::PciPort => "PCI 串口".into(),
                serialport::SerialPortType::BluetoothPort => "蓝牙串口".into(),
                serialport::SerialPortType::Unknown => String::new(),
            };
            PortInfo {
                name: p.port_name,
                description,
            }
        })
        .collect()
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
    tx: Sender<SerialCommand>,
    rx: Receiver<SerialEvent>,
    worker: Option<JoinHandle<()>>,
}
impl SerialConnection {
    pub fn open(s: &SerialSettings, dtr: bool, rts: bool) -> Result<Self> {
        Self::open_with_login(s, dtr, rts, None)
    }
    pub fn open_with_login(
        s: &SerialSettings,
        dtr: bool,
        rts: bool,
        login: Option<ConsoleLogin>,
    ) -> Result<Self> {
        if s.port.trim().is_empty() {
            return Err(anyhow!("请先选择串口"));
        }
        let parity = match s.parity {
            ParitySetting::None => Parity::None,
            ParitySetting::Odd => Parity::Odd,
            ParitySetting::Even => Parity::Even,
        };
        let stop = match s.stop_bits {
            1 => StopBits::One,
            2 => StopBits::Two,
            n => return Err(anyhow!("不支持的停止位：{n}")),
        };
        let bits = match s.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            8 => DataBits::Eight,
            n => return Err(anyhow!("不支持的数据位：{n}")),
        };
        let flow = match s.flow_control {
            FlowControlSetting::None => FlowControl::None,
            FlowControlSetting::RtsCts => FlowControl::Hardware,
            FlowControlSetting::XOnXOff => FlowControl::Software,
        };
        let port = serialport::new(s.port.trim(), s.baud_rate)
            .data_bits(bits)
            .stop_bits(stop)
            .parity(parity)
            .flow_control(flow)
            .timeout(Duration::from_millis(30))
            .open()
            .with_context(|| format!("无法打开 {}，请检查设备连接及占用情况", s.port))?;
        let mut wr = port.try_clone().context("无法克隆串口句柄")?;
        let _ = wr.write_data_terminal_ready(dtr);
        let _ = wr.write_request_to_send(rts);

        let (tx, cmd_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let name = s.port.clone();
        let worker = thread::Builder::new()
            .name(format!("serial-{name}"))
            .spawn(move || {
                worker_loop(port, wr, cmd_rx, ev_tx, login);
            })
            .context("无法创建串口线程")?;
        Ok(Self {
            tx,
            rx: ev_rx,
            worker: Some(worker),
        })
    }
    pub fn send(&self, bytes: Vec<u8>) -> Result<()> {
        self.tx
            .send(SerialCommand::Write(bytes))
            .map_err(|_| anyhow!("串口线程已停止"))
    }
    pub fn set_dtr(&self, v: bool) {
        let _ = self.tx.send(SerialCommand::SetDtr(v));
    }
    pub fn set_rts(&self, v: bool) {
        let _ = self.tx.send(SerialCommand::SetRts(v));
    }
    pub fn try_recv(&self) -> Result<SerialEvent, TryRecvError> {
        self.rx.try_recv()
    }
    pub fn close(&mut self) {
        let _ = self.tx.send(SerialCommand::Shutdown);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
impl Drop for SerialConnection {
    fn drop(&mut self) {
        self.close();
    }
}

fn worker_loop(
    mut rd: Box<dyn serialport::SerialPort>,
    mut wr: Box<dyn serialport::SerialPort>,
    cmd_rx: Receiver<SerialCommand>,
    ev_tx: Sender<SerialEvent>,
    mut login: Option<ConsoleLogin>,
) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        loop {
            match cmd_rx.try_recv() {
                Ok(SerialCommand::Write(data)) => {
                    if let Err(e) = wr.write_all(&data) {
                        let _ = ev_tx.send(SerialEvent::Closed(Some(format!("发送失败：{e}"))));
                        return;
                    }
                    let _ = wr.flush();
                    if ev_tx.send(SerialEvent::Sent(data.len())).is_err() {
                        return;
                    }
                }
                Ok(SerialCommand::SetDtr(v)) => {
                    let _ = wr.write_data_terminal_ready(v);
                }
                Ok(SerialCommand::SetRts(v)) => {
                    let _ = wr.write_request_to_send(v);
                }
                Ok(SerialCommand::Shutdown) => {
                    let _ = ev_tx.send(SerialEvent::Closed(None));
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        match rd.read(&mut buf) {
            Ok(0) => thread::sleep(Duration::from_millis(5)),
            Ok(n) => {
                let data = &buf[..n];
                if let Some(state) = login.as_mut() {
                    match state.observe(data) {
                        LoginAction::Write(c) | LoginAction::WriteSecret(c) => {
                            if wr.write_all(&c).is_err() {
                                let _ = ev_tx
                                    .send(SerialEvent::Closed(Some("自动登录写入失败".into())));
                                return;
                            }
                            let _ = wr.flush();
                        }
                        LoginAction::Finished => login = None,
                        LoginAction::None => {}
                    }
                }
                if ev_tx.send(SerialEvent::Received(data.to_vec())).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                let _ = ev_tx.send(SerialEvent::Closed(Some(format!("串口读取失败：{e}"))));
                return;
            }
        }
    }
}
