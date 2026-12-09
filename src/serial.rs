use serialport::{DataBits, Parity, StopBits};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParityMode {
    None,
    Odd,
    Even,
}

impl ParityMode {
    pub fn from_label(s: &str) -> Self {
        match s {
            "Odd" => Self::Odd,
            "Even" => Self::Even,
            _ => Self::None,
        }
    }

    fn to_serial(self) -> Parity {
        match self {
            Self::None => Parity::None,
            Self::Odd => Parity::Odd,
            Self::Even => Parity::Even,
        }
    }
}

#[derive(Debug)]
pub enum SerialEvent {
    Data(Vec<u8>),
    Error(String),
    Closed,
}

#[derive(Debug)]
pub enum SerialCommand {
    Write(Vec<u8>),
    Close,
}

pub struct SerialHandle {
    tx: Sender<SerialCommand>,
}

impl SerialHandle {
    pub fn send(&self, cmd: SerialCommand) {
        let _ = self.tx.send(cmd);
    }
}

pub fn list_ports() -> Vec<String> {
    match serialport::available_ports() {
        Ok(ports) => ports.into_iter().map(|p| p.port_name).collect(),
        Err(_) => Vec::new(),
    }
}

pub fn open(
    port: &str,
    baud: u32,
    data_bits: u8,
    parity: ParityMode,
    stop_bits: u8,
    events: Sender<SerialEvent>,
) -> Result<SerialHandle, String> {
    let bits = match data_bits {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        _ => DataBits::Eight,
    };
    let stop = if stop_bits == 2 {
        StopBits::Two
    } else {
        StopBits::One
    };
    let mut serial = serialport::new(port, baud)
        .data_bits(bits)
        .parity(parity.to_serial())
        .stop_bits(stop)
        .timeout(Duration::from_millis(30))
        .open()
        .map_err(|e| format!("打开 {port} 失败: {e}"))?;
    let (tx, rx) = channel::<SerialCommand>();
    let evt = events.clone();
    std::thread::spawn(move || {
        read_loop(serial.as_mut(), &rx, &evt);
        let _ = evt.send(SerialEvent::Closed);
    });
    Ok(SerialHandle { tx })
}

fn read_loop(
    serial: &mut dyn serialport::SerialPort,
    commands: &Receiver<SerialCommand>,
    events: &Sender<SerialEvent>,
) {
    let mut buf = [0u8; 4096];
    loop {
        loop {
            match commands.try_recv() {
                Ok(SerialCommand::Write(data)) => {
                    if let Err(e) = serial.write_all(&data) {
                        let _ = events.send(SerialEvent::Error(format!("发送失败: {e}")));
                        return;
                    }
                    let _ = serial.flush();
                }
                Ok(SerialCommand::Close) => {
                    let _ = serial.flush();
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
            }
        }
        match serial.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                if events.send(SerialEvent::Data(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => {
                let _ = events.send(SerialEvent::Error(format!("读取失败: {e}")));
                return;
            }
        }
    }
}

/// 解析十六进制发送内容，例如 `01 0A FF` 或 `010AFF`。
pub fn parse_hex(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '-')
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(2) {
        return Err("十六进制字符个数必须为偶数".into());
    }
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_val(bytes[i])?;
        let lo = hex_val(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

fn hex_val(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("非法十六进制字符: {}", b as char)),
    }
}

#[cfg(test)]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("01 0a FF").unwrap(), vec![1, 10, 255]);
        assert_eq!(parse_hex("DEADBEEF").unwrap(), vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(parse_hex("  ").unwrap(), Vec::<u8>::new());
        assert!(parse_hex("ABC").is_err());
        assert!(parse_hex("GG").is_err());
    }

    #[test]
    fn hex_formatting() {
        assert_eq!(to_hex(&[0, 15, 255]), "00 0F FF");
    }
}
