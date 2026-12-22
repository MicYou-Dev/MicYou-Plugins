//! Persistent user configuration stored in MicYou's plugin config store.

use crate::abi::Host;
use serde_json::Value;

pub const DEFAULT_SERVER_HOST: &str = "127.0.0.1";
pub const DEFAULT_SERVER_PORT: u16 = 8554;
pub const DEFAULT_GAIN: f32 = 1.0;
pub const MAX_GAIN: f32 = 4.0;
pub const MAX_DEVICE_NAME_CHARS: usize = 512;
pub const MAX_HOST_CHARS: usize = 255;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Exact input device name; empty means the system default input.
    pub device: String,
    /// Connect automatically after the plugin is enabled / at startup.
    pub auto_start: bool,
    /// Linear input trim applied before resampling.
    pub gain: f32,
    /// Loopback address of the local MicYou TCP control listener.
    pub server_host: String,
    pub server_port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device: String::new(),
            auto_start: true,
            gain: DEFAULT_GAIN,
            server_host: DEFAULT_SERVER_HOST.to_string(),
            server_port: DEFAULT_SERVER_PORT,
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
        if let Some(v) = json("gain").and_then(|v| value_f64(&v)) {
            cfg.gain = v as f32;
        }
        if let Some(text) = json("serverHost").and_then(|v| v.as_str().map(str::to_owned)) {
            cfg.server_host = text;
        }
        if let Some(v) = json("serverPort").and_then(|v| value_u64(&v)) {
            cfg.server_port = v.min(u16::MAX as u64) as u16;
        }
        cfg.normalize()
    }

    pub fn normalize(mut self) -> Self {
        self.device = self.device.trim().chars().take(MAX_DEVICE_NAME_CHARS).collect();

        let host = self.server_host.trim();
        let valid_host = !host.is_empty()
            && host.chars().count() <= MAX_HOST_CHARS
            && !host.chars().any(|c| c.is_whitespace() || c.is_control());
        self.server_host = if valid_host {
            host.to_string()
        } else {
            DEFAULT_SERVER_HOST.to_string()
        };

        if self.server_port == 0 {
            self.server_port = DEFAULT_SERVER_PORT;
        }
        if !self.gain.is_finite() {
            self.gain = DEFAULT_GAIN;
        }
        self.gain = self.gain.clamp(0.0, MAX_GAIN);
        self
    }
}

fn value_f64(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn value_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_loopback_48k_trim_unity() {
        let cfg = Config::default();
        assert_eq!(cfg.device, "");
        assert!(cfg.auto_start);
        assert_eq!(cfg.gain, 1.0);
        assert_eq!(cfg.server_host, "127.0.0.1");
        assert_eq!(cfg.server_port, 8554);
    }

    #[test]
    fn normalize_clamps_gain_and_rejects_bad_host_or_port() {
        let cfg = Config {
            device: "  Mic (USB)  ".into(),
            auto_start: false,
            gain: f32::NAN,
            server_host: "bad host\n".into(),
            server_port: 0,
        }
        .normalize();
        assert_eq!(cfg.device, "Mic (USB)");
        assert!(!cfg.auto_start);
        assert_eq!(cfg.gain, 1.0);
        assert_eq!(cfg.server_host, "127.0.0.1");
        assert_eq!(cfg.server_port, 8554);

        let high = Config {
            gain: 99.0,
            ..Config::default()
        }
        .normalize();
        assert_eq!(high.gain, MAX_GAIN);

        let negative = Config {
            gain: -2.0,
            ..Config::default()
        }
        .normalize();
        assert_eq!(negative.gain, 0.0);

        let ipv6 = Config {
            server_host: "::1".into(),
            server_port: 9000,
            ..Config::default()
        }
        .normalize();
        assert_eq!(ipv6.server_host, "::1");
        assert_eq!(ipv6.server_port, 9000);
    }
}
