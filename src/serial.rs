use std::io::{ErrorKind, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use crate::config::SerialSettings;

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
        .map(|ports| ports.into_iter().map(|port| port.port_name).collect())
        .unwrap_or_default()
}

fn data_bits(value: u8) -> serialport::DataBits {
    match value {
        5 => serialport::DataBits::Five,
        6 => serialport::DataBits::Six,
        7 => serialport::DataBits::Seven,
        _ => serialport::DataBits::Eight,
    }
}

fn stop_bits(value: u8) -> serialport::StopBits {
    if value == 2 {
        serialport::StopBits::Two
    } else {
        serialport::StopBits::One
    }
}

fn parity(value: &str) -> serialport::Parity {
    match value {
        "奇" => serialport::Parity::Odd,
        "偶" => serialport::Parity::Even,
        _ => serialport::Parity::None,
    }
}

fn flow_control(value: &str) -> serialport::FlowControl {
    match value {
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
        .map_err(|err| format!("无法创建串口线程：{err}"))?;
    Ok(SerialHandle {
        events: event_rx,
        commands: command_tx,
    })
}

fn run(settings: SerialSettings, events: Sender<SerialEvent>, commands: Receiver<SerialCommand>) {
    let port = serialport::new(&settings.port, settings.baud)
        .data_bits(data_bits(settings.data_bits))
        .stop_bits(stop_bits(settings.stop_bits))
        .parity(parity(&settings.parity))
        .flow_control(flow_control(&settings.flow))
        .timeout(Duration::from_millis(50))
        .open();
    let mut port = match port {
        Ok(port) => port,
        Err(err) => {
            let _ = events.send(SerialEvent::Error(format!(
                "打开 {} 失败：{err}",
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
    let mut buffer = [0u8; 4096];
    loop {
        while let Ok(command) = commands.try_recv() {
            match command {
                SerialCommand::Write(bytes) => {
                    if let Err(err) = port.write_all(&bytes).and_then(|_| port.flush()) {
                        let _ = events.send(SerialEvent::Error(format!("发送失败：{err}")));
                    }
                }
                SerialCommand::Close => {
                    let _ = events.send(SerialEvent::Closed);
                    return;
                }
            }
        }
        match port.read(&mut buffer) {
            Ok(0) => {}
            Ok(count) => {
                if events
                    .send(SerialEvent::Data(buffer[..count].to_vec()))
                    .is_err()
                {
                    return;
                }
            }
            Err(err) if err.kind() == ErrorKind::TimedOut => {}
            Err(err) => {
                let _ = events.send(SerialEvent::Error(format!("读取失败：{err}")));
                let _ = events.send(SerialEvent::Closed);
                return;
            }
        }
    }
}

pub fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = input
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != ',' && *ch != '-' && *ch != ':')
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(2) {
        return Err("HEX 数据长度必须是偶数".into());
    }
    let bytes = cleaned.as_bytes();
    let mut output = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let pair =
            std::str::from_utf8(&bytes[index..index + 2]).map_err(|_| "HEX 含有非 ASCII 字符")?;
        let value = u8::from_str_radix(pair, 16).map_err(|_| format!("无效的 HEX 字节：{pair}"))?;
        output.push(value);
        index += 2;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_with_separators() {
        assert_eq!(parse_hex("01 0a FF").unwrap(), vec![0x01, 0x0A, 0xFF]);
        assert_eq!(parse_hex("01,0a-ff").unwrap(), vec![0x01, 0x0A, 0xFF]);
        assert_eq!(parse_hex("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn rejects_invalid_hex() {
        assert!(parse_hex("0").is_err());
        assert!(parse_hex("zz").is_err());
    }
}
