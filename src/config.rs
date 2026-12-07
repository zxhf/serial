use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub serial: SerialSettings,
    pub ssh: SshSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    pub port: String,
    pub baud: u32,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: String,
    pub flow: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub legacy_algorithms: bool,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud: 115200,
            data_bits: 8,
            stop_bits: 1,
            parity: "无".into(),
            flow: "无".into(),
        }
    }
}

impl Default for SshSettings {
    fn default() -> Self {
        Self {
            host: "192.168.0.100".into(),
            port: 22,
            username: "root".into(),
            legacy_algorithms: true,
        }
    }
}

pub fn config_dir() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join(".config").join("sscom-rs"),
        None => PathBuf::from(".sscom-rs"),
    }
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn known_hosts_path() -> PathBuf {
    config_dir().join("known_hosts")
}

impl Settings {
    pub fn load() -> Self {
        let path = settings_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = settings_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_keeps_values() {
        let mut settings = Settings::default();
        settings.serial.port = "/dev/ttyUSB0".into();
        settings.serial.baud = 9600;
        settings.ssh.host = "10.0.0.1".into();
        settings.ssh.port = 2222;
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.serial.port, "/dev/ttyUSB0");
        assert_eq!(back.serial.baud, 9600);
        assert_eq!(back.ssh.host, "10.0.0.1");
        assert_eq!(back.ssh.port, 2222);
    }

    #[test]
    fn old_settings_enable_legacy_algorithms() {
        let old = r#"{"serial":{"port":"","baud":115200,"data_bits":8,"stop_bits":1,"parity":"无","flow":"无"},"ssh":{"host":"1.2.3.4","port":22,"username":"root"}}"#;
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert!(settings.ssh.legacy_algorithms);
    }
}
