use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    pub port: String,
    pub baud: u32,
    pub data_bits: u8,
    pub parity: String,
    pub stop_bits: u8,
    pub send_hex: bool,
    pub display_hex: bool,
    pub timestamps: bool,
    pub append_newline: bool,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud: 115200,
            data_bits: 8,
            parity: "None".into(),
            stop_bits: 1,
            send_hex: false,
            display_hex: false,
            timestamps: false,
            append_newline: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub show_sftp: bool,
    pub sftp_width: f32,
}

impl Default for SshSettings {
    fn default() -> Self {
        Self {
            host: "192.168.0.100".into(),
            port: 22,
            username: "root".into(),
            show_sftp: true,
            sftp_width: 390.0,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub serial: SerialSettings,
    pub ssh: SshSettings,
}

pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("SSCOM_RS_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".config").join("sscom-rs")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn load() -> Settings {
    std::fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save(settings: &Settings) {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(text) = serde_json::to_string_pretty(settings) {
        let _ = std::fs::write(dir.join("settings.json"), text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_reasonable() {
        let s = Settings::default();
        assert_eq!(s.ssh.host, "192.168.0.100");
        assert_eq!(s.ssh.port, 22);
        assert_eq!(s.ssh.username, "root");
        assert_eq!(s.serial.baud, 115200);
    }

    #[test]
    fn roundtrip() {
        let mut s = Settings::default();
        s.serial.port = "/dev/ttyS0".into();
        s.serial.baud = 9600;
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.serial.port, "/dev/ttyS0");
        assert_eq!(back.serial.baud, 9600);
    }
}
