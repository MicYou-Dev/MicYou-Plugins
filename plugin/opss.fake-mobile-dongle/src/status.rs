//! Lock-free-ish runtime counters and short strings shared between the
//! supervisor/session/audio threads and the host-callback thread.

use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering,
};
use std::sync::{Arc, Mutex, MutexGuard};

pub const PHASE_STOPPED: u8 = 0;
pub const PHASE_CONNECTING: u8 = 1;
pub const PHASE_STARTING: u8 = 2;
pub const PHASE_STREAMING: u8 = 3;
pub const PHASE_STANDBY: u8 = 4;
pub const PHASE_ERROR: u8 = 5;
/// The host is not in Wi-Fi mode; the session is parked without connecting.
pub const PHASE_WIFI_ONLY: u8 = 6;

pub fn phase_name(phase: u8) -> &'static str {
    match phase {
        PHASE_STOPPED => "stopped",
        PHASE_CONNECTING => "connecting",
        PHASE_STARTING => "starting",
        PHASE_STREAMING => "streaming",
        PHASE_STANDBY => "standby",
        PHASE_ERROR => "error",
        PHASE_WIFI_ONLY => "wifi_only",
        _ => "stopped",
    }
}

#[derive(Default)]
pub struct StatusText {
    /// Input device actually opened by the capture thread.
    pub capture_device: String,
    /// Fatal capture error shown prominently in the panel.
    pub error: String,
}

pub struct Shared {
    pub phase: AtomicU8,
    /// Last observed MicYou connection mode (see `config::HOST_MODE_*`).
    pub host_mode: AtomicU8,
    pub capture_rate: AtomicU32,
    pub capture_channels: AtomicU32,
    pub capture_active: AtomicBool,
    pub capture_failed: AtomicBool,
    /// True when `connected_devices` reported at least one device. While our
    /// own connection is active that includes us; it is only consulted after
    /// a disconnect grace period or before the first connection attempt.
    pub external_present: AtomicBool,
    pub frames_sent: AtomicU64,
    pub packets_sent: AtomicU64,
    pub bytes_sent: AtomicU64,
    pub dropped_input_samples: AtomicU64,
    pub dropped_output_frames: AtomicU64,
    pub underrun_frames: AtomicU64,
    pub reconnects: AtomicU64,
    pub text: Mutex<StatusText>,
}

pub fn shared() -> Arc<Shared> {
    Arc::new(Shared {
        phase: AtomicU8::new(PHASE_STOPPED),
        host_mode: AtomicU8::new(crate::config::HOST_MODE_WIFI),
        capture_rate: AtomicU32::new(0),
        capture_channels: AtomicU32::new(0),
        capture_active: AtomicBool::new(false),
        capture_failed: AtomicBool::new(false),
        external_present: AtomicBool::new(false),
        frames_sent: AtomicU64::new(0),
        packets_sent: AtomicU64::new(0),
        bytes_sent: AtomicU64::new(0),
        dropped_input_samples: AtomicU64::new(0),
        dropped_output_frames: AtomicU64::new(0),
        underrun_frames: AtomicU64::new(0),
        reconnects: AtomicU64::new(0),
        text: Mutex::new(StatusText::default()),
    })
}

impl Shared {
    pub fn set_phase(&self, phase: u8) {
        self.phase.store(phase, Ordering::Release);
    }

    pub fn phase(&self) -> u8 {
        self.phase.load(Ordering::Acquire)
    }

    pub fn host_mode(&self) -> u8 {
        self.host_mode.load(Ordering::Acquire)
    }

    fn text(&self) -> MutexGuard<'_, StatusText> {
        self.text.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_error(&self, message: impl Into<String>) {
        self.text().error = message.into();
    }

    pub fn set_capture_device(&self, name: impl Into<String>) {
        self.text().capture_device = name.into();
    }

    pub fn clear_error(&self) {
        self.text().error.clear();
    }

    pub fn error_text(&self) -> String {
        self.text().error.clone()
    }

    /// Clear everything that belongs to a previous run, keeping the external
    /// device observation which is refreshed by the engine tick.
    pub fn reset_runtime(&self) {
        self.set_phase(PHASE_STOPPED);
        self.host_mode
            .store(crate::config::HOST_MODE_WIFI, Ordering::Release);
        self.capture_rate.store(0, Ordering::Relaxed);
        self.capture_channels.store(0, Ordering::Relaxed);
        self.capture_active.store(false, Ordering::Release);
        self.capture_failed.store(false, Ordering::Release);
        self.frames_sent.store(0, Ordering::Relaxed);
        self.packets_sent.store(0, Ordering::Relaxed);
        self.bytes_sent.store(0, Ordering::Relaxed);
        self.dropped_input_samples.store(0, Ordering::Relaxed);
        self.dropped_output_frames.store(0, Ordering::Relaxed);
        self.underrun_frames.store(0, Ordering::Relaxed);
        self.reconnects.store(0, Ordering::Relaxed);
        let mut text = self.text();
        text.capture_device.clear();
        text.error.clear();
    }

    pub fn prepare_capture_attempt(&self) {
        self.capture_active.store(false, Ordering::Release);
        self.capture_failed.store(false, Ordering::Release);
        self.capture_rate.store(0, Ordering::Relaxed);
        self.capture_channels.store(0, Ordering::Relaxed);
        self.set_capture_device("");
        self.clear_error();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_names_cover_all_states() {
        assert_eq!(phase_name(PHASE_STOPPED), "stopped");
        assert_eq!(phase_name(PHASE_CONNECTING), "connecting");
        assert_eq!(phase_name(PHASE_STARTING), "starting");
        assert_eq!(phase_name(PHASE_STREAMING), "streaming");
        assert_eq!(phase_name(PHASE_STANDBY), "standby");
        assert_eq!(phase_name(PHASE_ERROR), "error");
        assert_eq!(phase_name(PHASE_WIFI_ONLY), "wifi_only");
        assert_eq!(phase_name(255), "stopped");
    }

    #[test]
    fn reset_clears_counters_and_text() {
        let shared = shared();
        shared.set_phase(PHASE_STREAMING);
        shared
            .host_mode
            .store(crate::config::HOST_MODE_WEB, Ordering::Relaxed);
        shared.frames_sent.store(123, Ordering::Relaxed);
        shared.set_error("boom");
        shared.set_capture_device("Mic");
        shared.external_present.store(true, Ordering::Relaxed);
        shared.reset_runtime();
        assert_eq!(shared.phase(), PHASE_STOPPED);
        assert_eq!(shared.frames_sent.load(Ordering::Relaxed), 0);
        assert_eq!(shared.error_text(), "");
        assert_eq!(shared.text().capture_device, "");
        assert!(shared.external_present.load(Ordering::Relaxed));
        assert_eq!(shared.host_mode(), crate::config::HOST_MODE_WIFI);
    }
}
