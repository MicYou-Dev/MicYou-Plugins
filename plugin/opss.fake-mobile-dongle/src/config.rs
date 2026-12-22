//! Plugin settings and read-only discovery of MicYou's local TCP port and mode.
//!
//! The plugin only ever connects to the loopback interface. The port is not a
//! plugin setting: it is read directly from the same `server.json` MicYou's
//! GUI, CLI and TUI share, using the host's own directory rules.

use crate::abi::Host;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const LOCAL_SERVER_HOST: &str = "127.0.0.1";
pub const DEFAULT_SERVER_PORT: u16 = 8554;
pub const MAX_DEVICE_NAME_CHARS: usize = 512;

/// The virtual source is only supported in MicYou's Wi-Fi mode. USB mode is
/// bound to a real ADB/UsbMux device and Web mode bypasses the DSP chain.
pub const HOST_MODE_WIFI: u8 = 0;
pub const HOST_MODE_USB: u8 = 1;
pub const HOST_MODE_WEB: u8 = 2;
pub const HOST_MODE_OTHER: u8 = 3;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Exact input device name; empty means the system default input.
    pub device: String,
    /// Connect automatically after the plugin is enabled / at startup.
    pub auto_start: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device: String::new(),
            auto_start: true,
        }
    }
}

impl Config {
    /// Load every key from the host config store. Missing or malformed values
    /// fall back to defaults, then go through the same sanitizing as UI input.
    pub fn load(host: &Host) -> Self {
        let mut cfg = Config::default();
        let json = |key: &str| {
            host.get_config(key)
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        };

        if let Some(text) = json("device").and_then(|v| v.as_str().map(str::to_owned)) {
            cfg.device = text;
        }
        if let Some(v) = json("autoStart").and_then(|v| v.as_bool()) {
            cfg.auto_start = v;
        }
        cfg.normalize()
    }

    pub fn normalize(mut self) -> Self {
        self.device = self
            .device
            .trim()
            .chars()
            .take(MAX_DEVICE_NAME_CHARS)
            .collect();
        self
    }
}

/// MicYou's shared config directory (mirrors `micyou_core::config::config_dir`).
pub fn config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("micyou");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let dir = PathBuf::from(xdg).join("micyou");
        if !dir.as_os_str().is_empty() {
            return dir;
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("micyou")
}

pub fn server_prefs_path() -> PathBuf {
    config_dir().join("server.json")
}

/// The TCP port MicYou persists in `server.json`. Missing, unreadable or
/// malformed configuration falls back to MicYou's own default port.
pub fn server_port() -> u16 {
    read_server_port_from(&server_prefs_path())
}

pub fn read_server_port_from(path: &Path) -> u16 {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_server_port(&text),
        Err(_) => DEFAULT_SERVER_PORT,
    }
}

/// Parse only the persisted `port` field. Values outside 1..=65535 fall back
/// to MicYou's default; host validation never starts a listener on port 0.
pub fn parse_server_port(text: &str) -> u16 {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| value.get("port").and_then(Value::as_u64))
        .filter(|port| (1..=u16::MAX as u64).contains(port))
        .map(|port| port as u16)
        .unwrap_or(DEFAULT_SERVER_PORT)
}

pub fn host_mode_name(code: u8) -> &'static str {
    match code {
        HOST_MODE_WIFI => "wifi",
        HOST_MODE_USB => "usb",
        HOST_MODE_WEB => "web",
        _ => "other",
    }
}

/// Parse the persisted `mode` field. A valid prefs object without the field
/// predates connection modes and therefore means MicYou's default, Wi-Fi.
/// Invalid/partially written JSON returns `None` so callers keep the last
/// known mode instead of briefly treating a non-Wi-Fi host as Wi-Fi.
pub fn parse_host_mode(text: &str) -> Option<u8> {
    let value = serde_json::from_str::<Value>(text).ok()?;
    if !value.is_object() {
        return None;
    }
    let Some(mode) = value.get("mode") else {
        return Some(HOST_MODE_WIFI);
    };
    let mode = mode.as_str()?.trim().to_ascii_lowercase();
    Some(match mode.as_str() {
        "wifi" => HOST_MODE_WIFI,
        "usb" => HOST_MODE_USB,
        "web" => HOST_MODE_WEB,
        _ => HOST_MODE_OTHER,
    })
}

pub fn current_host_mode() -> Option<u8> {
    std::fs::read_to_string(server_prefs_path())
        .ok()
        .and_then(|text| parse_host_mode(&text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_default_input_and_auto_start() {
        let cfg = Config::default();
        assert_eq!(cfg.device, "");
        assert!(cfg.auto_start);
    }

    #[test]
    fn normalize_trims_device_name() {
        let cfg = Config {
            device: "  Mic (USB)  ".into(),
            auto_start: false,
        }
        .normalize();
        assert_eq!(cfg.device, "Mic (USB)");
        assert!(!cfg.auto_start);
    }

    #[test]
    fn reads_port_from_micoy_server_json_without_any_plugin_setting() {
        let text = r#"{"port":9123,"webPort":8443,"mode":"wifi","bindAddress":"0.0.0.0","autoBind":true,"outputDevice":"","muteSync":true}"#;
        assert_eq!(parse_server_port(text), 9123);
        assert_eq!(parse_server_port(r#"{"port": 8555}"#), 8555);
        assert_eq!(parse_server_port(r#"{"port": 65535}"#), 65535);
    }

    #[test]
    fn missing_or_invalid_port_uses_micoy_default() {
        assert_eq!(parse_server_port(""), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port("not json"), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port("{}"), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port(r#"{"port":"9000"}"#), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port(r#"{"port":0}"#), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port(r#"{"port":65536}"#), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port(r#"{"port":-1}"#), DEFAULT_SERVER_PORT);
        assert_eq!(parse_server_port(r#"{"port":1.5}"#), DEFAULT_SERVER_PORT);
        let missing = std::env::temp_dir().join("fm-dongle-missing-server.json");
        let _ = std::fs::remove_file(&missing);
        assert_eq!(read_server_port_from(&missing), DEFAULT_SERVER_PORT);
    }

    #[test]
    fn server_file_port_overrides_default() {
        let path = std::env::temp_dir().join(format!("fm-dongle-server-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"port": 19001, "mode": "wifi"}"#).unwrap();
        assert_eq!(read_server_port_from(&path), 19001);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parses_host_mode_and_defaults_only_valid_old_prefs_to_wifi() {
        assert_eq!(parse_host_mode(r#"{"mode":"wifi","port":9000}"#), Some(HOST_MODE_WIFI));
        assert_eq!(parse_host_mode(r#"{"mode":"usb"}"#), Some(HOST_MODE_USB));
        assert_eq!(parse_host_mode(r#"{"mode":"web"}"#), Some(HOST_MODE_WEB));
        assert_eq!(parse_host_mode(r#"{"mode":" WEB "}"#), Some(HOST_MODE_WEB));
        assert_eq!(parse_host_mode(r#"{"mode":"custom"}"#), Some(HOST_MODE_OTHER));
        assert_eq!(parse_host_mode(r#"{"port":8554}"#), Some(HOST_MODE_WIFI));
        assert_eq!(parse_host_mode(""), None);
        assert_eq!(parse_host_mode("{\"mode\":\"us"), None);
        assert_eq!(parse_host_mode("[]"), None);
        assert_eq!(parse_host_mode(r#"{"mode":7}"#), None);
        assert_eq!(parse_host_mode(r#"{"mode":null}"#), None);
        assert_eq!(host_mode_name(HOST_MODE_WIFI), "wifi");
        assert_eq!(host_mode_name(HOST_MODE_USB), "usb");
        assert_eq!(host_mode_name(HOST_MODE_WEB), "web");
        assert_eq!(host_mode_name(HOST_MODE_OTHER), "other");
    }

    #[test]
    fn missing_server_file_has_no_mode_observation() {
        let missing = std::env::temp_dir().join("fm-dongle-missing-mode-server.json");
        let _ = std::fs::remove_file(&missing);
        assert_eq!(read_server_port_from(&missing), DEFAULT_SERVER_PORT);
        assert_eq!(std::fs::read_to_string(&missing).ok(), None);
    }
}
