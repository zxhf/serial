use crate::config::SerialSettings;
use std::io::{ErrorKind, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

pub enum SerialEvent {
    Opened(String),
    Data(Vec<u8>),
    Error(String),
    Closed,
}
pub enum SerialCommand {
    Write(Vec<u8>),
    Close,
}

pub struct SerialHandle {
    pub events: Receiver<SerialEvent>,
    commands: Sender<SerialCommand>,
}
impl SerialHandle {
    pub fn send(&self, command: SerialCommand) {
        let _ = self.commands.send(command);
    }
}
impl Drop for SerialHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(SerialCommand::Close);
    }
}

pub fn list_ports() -> Vec<String> {
    serialport::available_ports()
        .map(|ports| ports.into_iter().map(|p| p.port_name).collect())
        .unwrap_or_default()
}

fn data_bits(v: u8) -> serialport::DataBits {
    match v {
        5 => serialport::DataBits::Five,
        6 => serialport::DataBits::Six,
        7 => serialport::DataBits::Seven,
        _ => serialport::DataBits::Eight,
    }
}
fn stop_bits(v: u8) -> serialport::StopBits {
    if v == 2 {
        serialport::StopBits::Two
    } else {
        serialport::StopBits::One
    }
}
fn parity(v: &str) -> serialport::Parity {
    match v {
        "奇" => serialport::Parity::Odd,
        "偶" => serialport::Parity::Even,
        _ => serialport::Parity::None,
    }
}
fn flow(v: &str) -> serialport::FlowControl {
    match v {
        "软件" => serialport::FlowControl::Software,
        "硬件" => serialport::FlowControl::Hardware,
        _ => serialport::FlowControl::None,
    }
}

pub fn open(settings: &SerialSettings) -> Result<SerialHandle, String> {
    if settings.port.trim().is_empty() {
        return Err("请先选择或填写串口名称".into());
    }
    let (event_tx, event_rx) = mpsc::channel();
    let (command_tx, command_rx) = mpsc::channel();
    let config = settings.clone();
    thread::Builder::new()
        .name("serial-io".into())
        .spawn(move || run(config, event_tx, command_rx))
        .map_err(|e| format!("无法创建串口线程：{e}"))?;
    Ok(SerialHandle {
        events: event_rx,
        commands: command_tx,
    })
}

fn run(settings: SerialSettings, events: Sender<SerialEvent>, commands: Receiver<SerialCommand>) {
    let opened = serialport::new(&settings.port, settings.baud)
        .data_bits(data_bits(settings.data_bits))
        .stop_bits(stop_bits(settings.stop_bits))
        .parity(parity(&settings.parity))
        .flow_control(flow(&settings.flow))
        .timeout(Duration::from_millis(50))
        .open();
    let mut port = match opened {
        Ok(p) => p,
        Err(e) => {
            let _ = events.send(SerialEvent::Error(format!(
                "打开 {} 失败：{e}",
                settings.port
            )));
            return;
        }
    };
    if events
        .send(SerialEvent::Opened(settings.port.clone()))
        .is_err()
    {
        return;
    }
    let mut buf = [0u8; 4096];
    loop {
        while let Ok(command) = commands.try_recv() {
            match command {
                SerialCommand::Write(bytes) => {
                    if let Err(e) = port.write_all(&bytes).and_then(|_| port.flush()) {
                        let _ = events.send(SerialEvent::Error(format!("发送失败：{e}")));
                    }
                }
                SerialCommand::Close => {
                    let _ = events.send(SerialEvent::Closed);
                    return;
                }
            }
        }
        match port.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                if events.send(SerialEvent::Data(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == ErrorKind::TimedOut => {}
            Err(e) => {
                let _ = events.send(SerialEvent::Error(format!("读取失败：{e}")));
                let _ = events.send(SerialEvent::Closed);
                return;
            }
        }
    }
}

pub fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '-' && *c != ':')
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(2) {
        return Err("HEX 数据长度必须是偶数".into());
    }
    let bytes = cleaned.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let pair = std::str::from_utf8(&bytes[i..i + 2]).map_err(|_| "HEX 含有非 ASCII 字符")?;
        out.push(u8::from_str_radix(pair, 16).map_err(|_| format!("无效的 HEX 字节：{pair}"))?);
        i += 2;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("01 0a FF").unwrap(), vec![1, 10, 255]);
        assert!(parse_hex("0").is_err());
        assert!(parse_hex("zz").is_err());
    }
}
