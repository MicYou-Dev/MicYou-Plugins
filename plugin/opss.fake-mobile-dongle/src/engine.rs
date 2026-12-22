//! Host-facing engine: owns the supervisor thread, config/status publishing
//! and the actions reachable from the plugin panel.
//!
//! All host API calls happen on the host's callback thread (init, deinit,
//! timers, messages). Audio/network threads only touch `Shared` atomics and
//! short-lived std mutexes.

use crate::abi::Host;
use crate::capture;
use crate::config::{self, Config};
use crate::session;
use crate::status::{
    phase_name, shared, Shared, StatusText, PHASE_ERROR, PHASE_STOPPED,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const REPO_URL: &str = "https://github.com/OrientCOMPASS/fake-mobile-dongle";
const STATUS_INTERVAL_MS: u64 = 500;
const DEVICE_REFRESH_TICKS: u64 = 10; // every 5 s while enabled

enum Command {
    Apply { config: Config, run: bool },
    Shutdown,
}

struct Supervisor {
    tx: Sender<Command>,
    join: Option<JoinHandle<()>>,
}

struct ActiveSession {
    config: Config,
    stop: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

#[derive(Default)]
struct EngineState {
    supervisor: Option<Supervisor>,
    last_config: Option<Config>,
    /// `None` follows `autoStart`; `Some(true/false)` is an explicit panel
    /// Start/Stop that wins until the plugin is disabled or restarted.
    run_override: Option<bool>,
    devices: Vec<String>,
    last_status: String,
    last_logged_error: String,
    ticks: u64,
}

pub struct Engine {
    host: Host,
    shared: Arc<Shared>,
    state: Mutex<EngineState>,
}

impl Engine {
    pub fn new(host: Host) -> Self {
        Self {
            host,
            shared: shared(),
            state: Mutex::new(EngineState::default()),
        }
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    fn state(&self) -> MutexGuard<'_, EngineState> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn send_apply(&self, config: Config, run: bool) {
        let state = self.state();
        if let Some(supervisor) = state.supervisor.as_ref() {
            let _ = supervisor.tx.send(Command::Apply { config, run });
        }
    }

    /// Called from `micyou_plugin_init`. Spawns a fresh supervisor thread and
    /// applies the persisted configuration.
    pub fn start_runtime(&self) -> Result<(), String> {
        self.shared.reset_runtime();
        self.sync_host_mode();
        observe_external_devices(&self.host, &self.shared);
        let config = Config::load(&self.host);
        let devices = capture::list_input_devices();

        let (tx, rx) = mpsc::channel::<Command>();
        let shared = self.shared.clone();
        let join = thread::Builder::new()
            .name("fm-dongle-supervisor".into())
            .spawn(move || supervisor_loop(rx, shared))
            .map_err(|e| format!("cannot start supervisor thread: {e}"))?;

        {
            let mut state = self.state();
            state.supervisor = Some(Supervisor {
                tx,
                join: Some(join),
            });
            state.last_config = Some(config.clone());
            state.run_override = None;
            state.devices = devices;
            state.last_status.clear();
            state.last_logged_error.clear();
            state.ticks = 0;
        }
        let run = config.auto_start;
        self.send_apply(config, run);
        self.publish_status(true);
        Ok(())
    }

    /// Stop the supervisor/session and wait for the audio threads to release
    /// the microphone and socket. Idempotent.
    pub fn shutdown(&self) {
        let supervisor = self.state().supervisor.take();
        if let Some(mut supervisor) = supervisor {
            let _ = supervisor.tx.send(Command::Shutdown);
            if let Some(join) = supervisor.join.take() {
                if join.thread().id() != thread::current().id() {
                    let _ = join.join();
                }
            }
        }
        self.shared.capture_active.store(false, Ordering::Release);
        self.shared.set_phase(PHASE_STOPPED);
    }

    fn reload_config(&self, force_apply: bool) {
        let config = Config::load(&self.host);
        let (changed, run) = {
            let mut state = self.state();
            let changed = state.last_config.as_ref() != Some(&config);
            if changed {
                state.last_config = Some(config.clone());
            }
            let run = state.run_override.unwrap_or(config.auto_start);
            (changed, run)
        };
        if changed || force_apply {
            self.send_apply(config, run);
        }
    }

    /// Host timer entry point (every 500 ms).
    pub fn on_tick(&self) {
        let tick = {
            let mut state = self.state();
            state.ticks = state.ticks.wrapping_add(1);
            state.ticks
        };
        self.sync_host_mode();
        if self.shared.host_mode() == config::HOST_MODE_WIFI {
            observe_external_devices(&self.host, &self.shared);
        } else {
            // Do not query the host's transport/device state at all while it
            // is switched to USB/Web; only read local plugin config/status.
            self.shared.external_present.store(false, Ordering::Release);
        }
        self.reload_config(false);

        if tick % DEVICE_REFRESH_TICKS == 0
            && self.shared.host_mode() == config::HOST_MODE_WIFI
        {
            let devices = capture::list_input_devices();
            let mut state = self.state();
            if state.devices != devices {
                state.devices = devices;
            }
        }
        self.publish_status(false);
    }

    /// UI "apply": reload configuration and ask the supervisor to reconcile
    /// even if the configuration is unchanged (useful to retry a latched
    /// capture error).
    pub fn apply_from_ui(&self) {
        self.sync_host_mode();
        if self.shared.host_mode() == config::HOST_MODE_WIFI {
            observe_external_devices(&self.host, &self.shared);
        }
        self.reload_config(true);
        self.publish_status(true);
    }

    pub fn start_from_ui(&self) {
        self.sync_host_mode();
        if self.shared.host_mode() == config::HOST_MODE_WIFI {
            observe_external_devices(&self.host, &self.shared);
        }
        let config = Config::load(&self.host);
        {
            let mut state = self.state();
            state.last_config = Some(config.clone());
            state.run_override = Some(true);
        }
        self.send_apply(config, true);
        self.publish_status(true);
    }

    pub fn stop_from_ui(&self) {
        let config = {
            let mut state = self.state();
            state.run_override = Some(false);
            state.last_config.clone().unwrap_or_default()
        };
        self.send_apply(config, false);
        self.publish_status(true);
    }

    pub fn toggle_from_ui(&self) {
        let active = {
            let state = self.state();
            let config = state.last_config.clone().unwrap_or_default();
            state.run_override.unwrap_or(config.auto_start)
        };
        if active {
            self.stop_from_ui();
        } else {
            self.start_from_ui();
        }
    }

    pub fn refresh_devices(&self) {
        let devices = capture::list_input_devices();
        self.state().devices = devices;
        self.publish_status(true);
    }

    pub fn open_repo(&self) {
        if !self.host.open_url(REPO_URL) {
            self.host.warn("[fake-mobile-dongle] could not open the project page");
        }
    }

    pub fn publish_status(&self, force: bool) {
        let (phase, host_mode, rate, channels, packets, frames, bytes, dropped_in, dropped_out, underrun, reconnects) = (
            self.shared.phase(),
            self.shared.host_mode(),
            self.shared.capture_rate.load(Ordering::Acquire),
            self.shared.capture_channels.load(Ordering::Acquire),
            self.shared.packets_sent.load(Ordering::Relaxed),
            self.shared.frames_sent.load(Ordering::Relaxed),
            self.shared.bytes_sent.load(Ordering::Relaxed),
            self.shared.dropped_input_samples.load(Ordering::Relaxed),
            self.shared.dropped_output_frames.load(Ordering::Relaxed),
            self.shared.underrun_frames.load(Ordering::Relaxed),
            self.shared.reconnects.load(Ordering::Relaxed),
        );
        let text = self.shared.text.lock().unwrap_or_else(|p| p.into_inner()).clone();

        let (devices, config, text_changed) = {
            let mut state = self.state();
            let changed = state.last_logged_error != text.error;
            if changed {
                state.last_logged_error = text.error.clone();
            }
            (
                state.devices.clone(),
                state.last_config.clone().unwrap_or_default(),
                changed,
            )
        };
        if text_changed && !text.error.is_empty() {
            self.host.warn(&format!("[fake-mobile-dongle] {}", text.error));
        }

        let value = json!({
            "phase": phase_name(phase),
            "hostMode": config::host_mode_name(host_mode),
            "inputDevice": config.device,
            "activeDevice": text.capture_device,
            "captureRate": rate,
            "captureChannels": channels,
            "outputRate": crate::audio::CAPTURE_OUTPUT_RATE,
            "outputChannels": crate::audio::OUTPUT_CHANNELS,
            "packetsSent": packets,
            "framesSent": frames,
            "bytesSent": bytes,
            "droppedInputSamples": dropped_in,
            "droppedOutputFrames": dropped_out,
            "underrunFrames": underrun,
            "reconnects": reconnects,
            "error": text.error,
            "devices": devices,
            "version": env!("CARGO_PKG_VERSION")
        });
        let serialized = value.to_string();
        {
            let mut state = self.state();
            if !force && state.last_status == serialized {
                return;
            }
            state.last_status = serialized.clone();
        }
        self.host.set_config("status", &serialized);
    }

    pub fn interval_ms() -> u64 {
        STATUS_INTERVAL_MS
    }

    /// Read the host's persisted mode without touching its files. Ignored
    /// when the file is momentarily absent/being rewritten; the last known
    /// mode is kept and the next tick retries.
    fn sync_host_mode(&self) {
        if let Some(mode) = config::current_host_mode() {
            self.shared.host_mode.store(mode, Ordering::Release);
        }
    }
}

impl Clone for StatusText {
    fn clone(&self) -> Self {
        Self {
            capture_device: self.capture_device.clone(),
            error: self.error.clone(),
        }
    }
}

fn observe_external_devices(host: &Host, shared: &Shared) {
    let present = host
        .connected_devices()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_array().map(|items| !items.is_empty()))
        .unwrap_or(false);
    shared.external_present.store(present, Ordering::Release);
}

fn stop_active(active: &mut Option<ActiveSession>) {
    if let Some(mut session) = active.take() {
        session.stop.store(true, Ordering::Release);
        let _ = session.join.join();
    }
}

fn reap_active(active: &mut Option<ActiveSession>, shared: &Shared) {
    let finished = active
        .as_ref()
        .is_some_and(|session| session.join.is_finished());
    if finished {
        if let Some(session) = active.take() {
            let stop_was_requested = session.stop.load(Ordering::Acquire);
            let _ = session.join.join();
            if !stop_was_requested && shared.phase() != PHASE_ERROR {
                shared.set_error("Audio session stopped unexpectedly");
                shared.set_phase(PHASE_ERROR);
            }
        }
    }
}

fn spawn_active(active: &mut Option<ActiveSession>, config: Config, shared: &Arc<Shared>) {
    let stop = Arc::new(AtomicBool::new(false));
    match session::spawn_session(config.clone(), shared.clone(), stop.clone()) {
        Ok(join) => {
            *active = Some(ActiveSession {
                config,
                stop,
                join,
            });
        }
        Err(error) => {
            shared.set_error(format!("Cannot start audio session thread: {error}"));
            shared.set_phase(PHASE_ERROR);
        }
    }
}

fn supervisor_loop(rx: Receiver<Command>, shared: Arc<Shared>) {
    let mut active: Option<ActiveSession> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::Apply { config, run }) => {
                reap_active(&mut active, &shared);
                if run {
                    let needs_new = match active.as_ref() {
                        Some(session) => session.config != config,
                        None => true,
                    };
                    if needs_new {
                        stop_active(&mut active);
                        spawn_active(&mut active, config, &shared);
                    }
                } else {
                    stop_active(&mut active);
                    shared.capture_active.store(false, Ordering::Release);
                    shared.clear_error();
                    shared.set_phase(PHASE_STOPPED);
                }
            }
            Ok(Command::Shutdown) => {
                stop_active(&mut active);
                shared.capture_active.store(false, Ordering::Release);
                shared.set_phase(PHASE_STOPPED);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                reap_active(&mut active, &shared);
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop_active(&mut active);
                shared.set_phase(PHASE_STOPPED);
                break;
            }
        }
    }
}
