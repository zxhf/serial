use crate::protocol::{LineEnding, TextEncoding};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub connection_mode: ConnectionMode,
    pub serial: SerialSettings,
    pub ssh: SshSettings,
    pub console_login: ConsoleLoginSettings,
    pub receive_hex: bool,
    pub receive_timestamp: bool,
    pub auto_scroll: bool,
    pub send_hex: bool,
    pub receive_encoding: TextEncoding,
    pub send_encoding: TextEncoding,
    pub send_line_ending: LineEnding,
    pub show_sent: bool,
    pub timed_interval_ms: u64,
    pub dtr: bool,
    pub rts: bool,
    pub quick_commands: Vec<QuickCommand>,
}
impl Default for AppSettings {
    fn default() -> Self {
        Self {
            connection_mode: ConnectionMode::Ssh,
            serial: SerialSettings::default(),
            ssh: SshSettings::default(),
            console_login: ConsoleLoginSettings::default(),
            receive_hex: false,
            receive_timestamp: true,
            auto_scroll: true,
            send_hex: false,
            receive_encoding: TextEncoding::Utf8,
            send_encoding: TextEncoding::Utf8,
            send_line_ending: LineEnding::Cr,
            show_sent: false,
            timed_interval_ms: 1000,
            dtr: false,
            rts: false,
            quick_commands: vec![
                QuickCommand::new("AT", "AT", false, true),
                QuickCommand::new("查询版本", "uname -a", false, true),
                QuickCommand::new("HEX 示例", "AA 55 01 02", true, false),
                QuickCommand::new("指令 4", "", false, false),
                QuickCommand::new("指令 5", "", false, false),
                QuickCommand::new("指令 6", "", false, false),
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ConnectionMode {
    #[default]
    Serial,
    Ssh,
}
impl ConnectionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Serial => "串口 / 控制台",
            Self::Ssh => "SSH 网络登录",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub connect_timeout_secs: u64,
    pub legacy_algorithms: bool,
}
impl Default for SshSettings {
    fn default() -> Self {
        Self {
            host: "192.168.0.100".into(),
            port: 22,
            username: "root".into(),
            connect_timeout_secs: 10,
            legacy_algorithms: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsoleLoginSettings {
    pub enabled: bool,
    pub username: String,
    pub prompt_timeout_secs: u64,
}
impl Default for ConsoleLoginSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            username: "root".into(),
            prompt_timeout_secs: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    pub port: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: ParitySetting,
    pub flow_control: FlowControlSetting,
}
impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud_rate: 115200,
            data_bits: 8,
            stop_bits: 1,
            parity: ParitySetting::None,
            flow_control: FlowControlSetting::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ParitySetting {
    #[default]
    None,
    Odd,
    Even,
}
impl ParitySetting {
    pub const ALL: [Self; 3] = [Self::None, Self::Odd, Self::Even];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无校验",
            Self::Odd => "奇校验",
            Self::Even => "偶校验",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FlowControlSetting {
    #[default]
    None,
    RtsCts,
    XOnXOff,
}
impl FlowControlSetting {
    pub const ALL: [Self; 3] = [Self::None, Self::RtsCts, Self::XOnXOff];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无流控",
            Self::RtsCts => "RTS/CTS",
            Self::XOnXOff => "XON/XOFF",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickCommand {
    pub name: String,
    pub payload: String,
    pub hex: bool,
    pub append_line_ending: bool,
}
impl QuickCommand {
    fn new(name: &str, payload: &str, hex: bool, ending: bool) -> Self {
        Self {
            name: name.into(),
            payload: payload.into(),
            hex,
            append_line_ending: ending,
        }
    }
}
impl Default for QuickCommand {
    fn default() -> Self {
        Self {
            name: "快捷指令".into(),
            payload: String::new(),
            hex: false,
            append_line_ending: false,
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("sscom-rs").join("settings.json"))
}
pub fn load_settings() -> AppSettings {
    let Some(path) = config_path() else {
        return AppSettings::default();
    };
    match fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            eprintln!("配置解析失败，使用默认设置：{e}");
            AppSettings::default()
        }),
        Err(_) => AppSettings::default(),
    }
}
pub fn save_settings(settings: &AppSettings) -> anyhow::Result<()> {
    let Some(path) = config_path() else {
        anyhow::bail!("无法获取配置目录")
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(settings)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_ssh_settings_enable_legacy_algorithms() {
        let settings: SshSettings = serde_json::from_str(
            r#"{"host":"192.168.0.100","port":22,"username":"root","connect_timeout_secs":10}"#,
        )
        .expect("old settings should deserialize");
        assert!(settings.legacy_algorithms);
    }
}
