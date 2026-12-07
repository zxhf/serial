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
    pub flow: String,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud: 115200,
            data_bits: 8,
            parity: "none".into(),
            stop_bits: 1,
            flow: "none".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub legacy_algorithms: bool,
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub serial: SerialSettings,
    pub ssh: SshSettings,
    pub download_dir: String,
}

impl Settings {
    pub fn config_dir() -> PathBuf {
        #[cfg(windows)]
        {
            if let Some(appdata) = std::env::var_os("APPDATA") {
                return PathBuf::from(appdata).join("sscom-rs");
            }
        }
        #[cfg(not(windows))]
        {
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home).join(".config").join("sscom-rs");
            }
        }
        PathBuf::from(".sscom-rs")
    }

    pub fn path() -> PathBuf {
        Self::config_dir().join("settings.json")
    }

    pub fn known_hosts_path() -> PathBuf {
        Self::config_dir().join("known_hosts")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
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
    fn old_settings_enable_legacy_algorithms() {
        let settings: Settings = serde_json::from_str(r#"{"ssh":{"host":"10.0.0.2"}}"#).unwrap();
        assert!(settings.ssh.legacy_algorithms);
        assert_eq!(settings.ssh.port, 22);
    }

    #[test]
    fn settings_roundtrip_keeps_values() {
        let mut settings = Settings::default();
        settings.serial.baud = 9600;
        settings.ssh.host = "example.org".into();
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.serial.baud, 9600);
        assert_eq!(back.ssh.host, "example.org");
    }
}
