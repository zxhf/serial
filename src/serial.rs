use crate::config::SerialSettings;
use anyhow::{Context, Result, bail};
use serialport::{DataBits, FlowControl, Parity, StopBits};
use std::io::{Read, Write};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct PortInfo {
    pub name: String,
    pub label: String,
}

pub fn list_ports() -> Vec<PortInfo> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|port| {
            let label = match &port.port_type {
                serialport::SerialPortType::UsbPort(info) => {
                    let mut extra = Vec::new();
                    if let Some(manufacturer) = &info.manufacturer {
                        extra.push(manufacturer.as_str());
                    }
                    if let Some(product) = &info.product {
                        extra.push(product.as_str());
                    }
                    if extra.is_empty() {
                        port.port_name.clone()
                    } else {
                        format!("{} ({})", port.port_name, extra.join(", "))
                    }
                }
                serialport::SerialPortType::BluetoothPort => format!("{} [蓝牙]", port.port_name),
                _ => port.port_name.clone(),
            };
            PortInfo {
                name: port.port_name,
                label,
            }
        })
        .collect()
}

pub struct SerialConnection {
    port: Box<dyn serialport::SerialPort>,
}

impl SerialConnection {
    pub fn open(settings: &SerialSettings) -> Result<Self> {
        if settings.port.trim().is_empty() {
            bail!("请先选择或填写串口名称");
        }
        let data_bits = match settings.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        };
        let parity = match settings.parity.as_str() {
            "odd" => Parity::Odd,
            "even" => Parity::Even,
            _ => Parity::None,
        };
        let stop_bits = if settings.stop_bits == 2 {
            StopBits::Two
        } else {
            StopBits::One
        };
        let flow_control = match settings.flow.as_str() {
            "software" => FlowControl::Software,
            "hardware" => FlowControl::Hardware,
            _ => FlowControl::None,
        };
        let port = serialport::new(&settings.port, settings.baud)
            .data_bits(data_bits)
            .parity(parity)
            .stop_bits(stop_bits)
            .flow_control(flow_control)
            .timeout(Duration::from_millis(20))
            .open()
            .with_context(|| format!("无法打开串口 {}", settings.port))?;
        Ok(Self { port })
    }

    pub fn read_available(&mut self, out: &mut Vec<u8>) -> Result<()> {
        let mut buffer = [0u8; 4096];
        loop {
            match self.port.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    out.extend_from_slice(&buffer[..n]);
                    if n < buffer.len() {
                        break;
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    break;
                }
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }

    pub fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        self.port.write_all(bytes)?;
        self.port.flush()?;
        Ok(())
    }
}
