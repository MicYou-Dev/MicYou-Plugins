//! Fake Mobile Dongle — a MicYou native utility plugin that presents the
//! computer's selected microphone to the local MicYou DSP pipeline as a
//! virtual mobile audio source.
//!
//! The exported ABI is the frozen C interface from `micyou_plugin_abi.h`.
//! Every export is wrapped in `catch_unwind` because unwinding across FFI is
//! undefined behaviour. This plugin is a utility, not a DSP node: it never
//! exports `micyou_plugin_process*`.

mod abi;
mod audio;
mod capture;
mod config;
mod engine;
mod protocol;
mod resampler;
mod ring;
mod session;
mod status;

use abi::{cstr, Host, HostApi, MplResult};
use engine::Engine;
use serde_json::Value;
use std::ffi::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;

const VERSION_BYTES: &[u8] = concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes();

static ENGINE: OnceLock<Engine> = OnceLock::new();
static INITED: AtomicBool = AtomicBool::new(false);
static INTERVAL_ID: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
pub struct PluginInfo {
    abi_version: u32,
    api_version: u32,
    id: *const c_char,
    version: *const c_char,
}

// The pointers point at immutable NUL-terminated byte literals.
unsafe impl Send for PluginInfo {}
unsafe impl Sync for PluginInfo {}

static INFO: PluginInfo = PluginInfo {
    abi_version: abi::MPL_ABI_VERSION,
    api_version: abi::MPL_API_VERSION,
    id: b"opss.fake-mobile-dongle\0".as_ptr() as *const c_char,
    version: VERSION_BYTES.as_ptr() as *const c_char,
};

fn timer_payload(payload: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(payload).ok()?;
    value
        .get("payload")
        .and_then(|inner| inner.as_str())
        .map(str::to_owned)
}

fn dispatch_message(engine: &Engine, topic: &str, payload: &[u8]) {
    let unwrapped = match topic {
        "interval:tick" | "timer:expired" => match timer_payload(payload) {
            Some(inner) => inner,
            None => return,
        },
        other => other.to_owned(),
    };
    match unwrapped.as_str() {
        "status" => engine.on_tick(),
        "ui:start" => engine.start_from_ui(),
        "ui:stop" => engine.stop_from_ui(),
        "ui:toggle" => engine.toggle_from_ui(),
        "ui:apply" => engine.apply_from_ui(),
        "ui:refresh" | "ui:list_devices" | "ui:get_status" => engine.refresh_devices(),
        "ui:open_repo" => engine.open_repo(),
        other => {
            if let Some(action) = other.strip_prefix("ui:") {
                engine
                    .host()
                    .info(&format!("[fake-mobile-dongle] unhandled panel action: {action}"));
            }
        }
    }
}

fn panic_message(_error: Box<dyn std::any::Any + Send>) -> &'static str {
    "plugin panicked"
}

// ── Exported ABI ───────────────────────────────────────────────────────────

#[no_mangle]
pub extern "C" fn micyou_plugin_info() -> *const PluginInfo {
    &INFO
}

#[no_mangle]
pub unsafe extern "C" fn micyou_plugin_init(host: *const HostApi) -> MplResult {
    if host.is_null() {
        return MplResult::InvalidArg;
    }
    let api = unsafe { *host };
    let engine = ENGINE.get_or_init(|| Engine::new(Host::new(api)));
    if INITED.swap(true, Ordering::AcqRel) {
        return MplResult::Ok;
    }

    let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
        engine.start_runtime()?;
        let interval = engine
            .host()
            .set_interval(Engine::interval_ms(), "status");
        INTERVAL_ID.store(interval, Ordering::Release);
        if interval == 0 {
            engine
                .host()
                .warn("[fake-mobile-dongle] host did not accept the status timer");
        }
        engine.host().info(&format!(
            "[fake-mobile-dongle] Fake Mobile Dongle {} ready",
            env!("CARGO_PKG_VERSION")
        ));
        Ok(())
    }));

    match result {
        Ok(Ok(())) => MplResult::Ok,
        Ok(Err(error)) => {
            INITED.store(false, Ordering::Release);
            engine.shutdown();
            engine.host().error(&format!("[fake-mobile-dongle] init failed: {error}"));
            MplResult::Runtime
        }
        Err(error) => {
            INITED.store(false, Ordering::Release);
            let _ = catch_unwind(AssertUnwindSafe(|| engine.shutdown()));
            engine.host().error(panic_message(error));
            MplResult::Runtime
        }
    }
}

#[no_mangle]
pub extern "C" fn micyou_plugin_deinit() {
    if !INITED.swap(false, Ordering::AcqRel) {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(engine) = ENGINE.get() else {
            return;
        };
        engine
            .host()
            .clear_interval(INTERVAL_ID.swap(0, Ordering::AcqRel));
        engine.shutdown();
        engine.host().info("[fake-mobile-dongle] stopped");
    }));
}

#[no_mangle]
pub unsafe extern "C" fn micyou_plugin_handle_event(
    _event_type: *const c_char,
    _json: *const c_char,
) -> MplResult {
    // Device/state events are intentionally not used to drive host calls from
    // arbitrary host threads; the 500 ms timer converges the same state.
    if ENGINE.get().is_none() {
        return MplResult::NotImplemented;
    }
    MplResult::Ok
}

#[no_mangle]
pub unsafe extern "C" fn micyou_plugin_handle_message(
    _source: *const c_char,
    topic: *const c_char,
    payload: *const u8,
    payload_len: u32,
) -> MplResult {
    let Some(engine) = ENGINE.get() else {
        return MplResult::NotImplemented;
    };
    if !INITED.load(Ordering::Acquire) {
        return MplResult::Ok;
    }
    let Some(topic) = (unsafe { cstr(topic) }) else {
        return MplResult::InvalidArg;
    };
    let payload = if payload.is_null() || payload_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(payload, payload_len as usize) }
    };

    let result = catch_unwind(AssertUnwindSafe(|| dispatch_message(engine, &topic, payload)));
    match result {
        Ok(()) => MplResult::Ok,
        Err(error) => {
            engine.host().error(panic_message(error));
            MplResult::Runtime
        }
    }
}
