//! Local microphone enumeration and capture through CPAL.
//!
//! One capture thread owns the CPAL stream. Its realtime callback only
//! converts samples to f32 and pushes them into the bounded `SampleRing`.

use crate::ring::SampleRing;
use crate::status::{Shared, PHASE_ERROR};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// List selectable input device names using the same naming rule as the
/// MicYou host: on ALSA the PCM id is the stable, human-meaningful name.
pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut names = Vec::new();
    if let Ok(devices) = host.input_devices() {
        for device in devices {
            if let Some(name) = device_name(&device) {
                if !name.is_empty() && !names.iter().any(|existing| existing == &name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

pub fn device_name(device: &cpal::Device) -> Option<String> {
    #[cfg(target_os = "linux")]
    if let Ok(id) = device.id() {
        if id.host() == cpal::HostId::Alsa {
            return Some(id.id().to_string());
        }
    }
    device.description().ok().map(|d| d.name().to_string())
}

pub fn spawn(
    selected_device: String,
    ring: Arc<SampleRing>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("fm-dongle-capture".into())
        .spawn(move || {
            let result = run_capture(selected_device, ring, shared.clone(), stop.clone());
            shared.capture_active.store(false, Ordering::Release);
            if let Err(error) = result {
                shared.capture_failed.store(true, Ordering::Release);
                if !stop.load(Ordering::Acquire) {
                    shared.set_error(error);
                    shared.set_phase(PHASE_ERROR);
                }
            }
        })
}

fn run_capture(
    selected_device: String,
    ring: Arc<SampleRing>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let host = cpal::default_host();

    let device = if selected_device.is_empty() {
        host.default_input_device()
            .ok_or_else(|| "No default input device is available".to_string())?
    } else {
        let mut devices = host
            .input_devices()
            .map_err(|e| format!("Cannot enumerate input devices: {e}"))?;
        devices
            .find(|device| device_name(device).as_deref() == Some(selected_device.as_str()))
            .ok_or_else(|| format!("Input device not found: {selected_device}"))?
    };

    let actual_name = device_name(&device).unwrap_or_else(|| {
        if selected_device.is_empty() {
            "System default input".to_string()
        } else {
            selected_device.clone()
        }
    });
    shared.set_capture_device(actual_name);

    let supported = device
        .default_input_config()
        .map_err(|e| format!("Cannot read input device configuration: {e}"))?;
    let channels = supported.channels() as usize;
    let device_rate = supported.sample_rate();
    let sample_format = supported.sample_format();
    if channels == 0 || channels > 64 || device_rate == 0 {
        return Err(format!(
            "Input device reported an unsupported configuration: {device_rate} Hz, {channels} channels"
        ));
    }

    shared.capture_rate.store(device_rate, Ordering::Release);
    shared.capture_channels.store(channels as u32, Ordering::Release);

    let stream = match sample_format {
        cpal::SampleFormat::F32 => {
            let callback_ring = ring.clone();
            let callback_shared = shared.clone();
            let error_shared = shared.clone();
            let error_stop = stop.clone();
            device
                .build_input_stream(
                    supported.into(),
                    move |data: &[f32], _: &cpal::InputCallbackInfo| {
                        push_samples(data, &callback_ring, &callback_shared);
                    },
                    move |err: cpal::Error| capture_error(&error_shared, &error_stop, err),
                    None,
                )
                .map_err(|e| format!("Cannot open input stream: {e}"))?
        }
        cpal::SampleFormat::I16 => {
            let callback_ring = ring.clone();
            let callback_shared = shared.clone();
            let error_shared = shared.clone();
            let error_stop = stop.clone();
            device
                .build_input_stream(
                    supported.into(),
                    move |data: &[i16], _: &cpal::InputCallbackInfo| {
                        push_samples(data, &callback_ring, &callback_shared);
                    },
                    move |err: cpal::Error| capture_error(&error_shared, &error_stop, err),
                    None,
                )
                .map_err(|e| format!("Cannot open input stream: {e}"))?
        }
        cpal::SampleFormat::I32 => {
            let callback_ring = ring.clone();
            let callback_shared = shared.clone();
            let error_shared = shared.clone();
            let error_stop = stop.clone();
            device
                .build_input_stream(
                    supported.into(),
                    move |data: &[i32], _: &cpal::InputCallbackInfo| {
                        push_samples(data, &callback_ring, &callback_shared);
                    },
                    move |err: cpal::Error| capture_error(&error_shared, &error_stop, err),
                    None,
                )
                .map_err(|e| format!("Cannot open input stream: {e}"))?
        }
        other => {
            return Err(format!(
                "Unsupported input sample format {other:?}; expected f32, i16 or i32"
            ));
        }
    };

    stream
        .play()
        .map_err(|e| format!("Cannot start input stream: {e}"))?;
    shared.capture_active.store(true, Ordering::Release);

    while !stop.load(Ordering::Acquire) && !shared.capture_failed.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // Dropping the stream stops and releases the microphone.
    drop(stream);

    if shared.capture_failed.load(Ordering::Acquire) {
        let error = shared.error_text();
        if error.is_empty() {
            Err("Audio input stream stopped unexpectedly".to_string())
        } else {
            Err(error)
        }
    } else {
        Ok(())
    }
}

fn capture_error(shared: &Shared, stop: &AtomicBool, err: cpal::Error) {
    if stop.load(Ordering::Acquire) {
        return;
    }
    shared.capture_failed.store(true, Ordering::Release);
    shared.capture_active.store(false, Ordering::Release);
    shared.set_error(format!("Audio device error: {err}"));
}

trait SampleToF32 {
    fn to_f32(self) -> f32;
}

impl SampleToF32 for f32 {
    #[inline]
    fn to_f32(self) -> f32 {
        self
    }
}

impl SampleToF32 for i16 {
    #[inline]
    fn to_f32(self) -> f32 {
        self as f32 / 32768.0
    }
}

impl SampleToF32 for i32 {
    #[inline]
    fn to_f32(self) -> f32 {
        self as f32 / 2_147_483_648.0
    }
}

fn push_samples<T: SampleToF32 + Copy>(data: &[T], ring: &SampleRing, shared: &Shared) {
    if data.is_empty() {
        return;
    }
    let mut dropped = 0u64;
    for &sample in data {
        if !ring.push(sample.to_f32()) {
            dropped += 1;
        }
    }
    if dropped > 0 {
        shared
            .dropped_input_samples
            .fetch_add(dropped, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_conversions_cover_the_supported_formats() {
        assert_eq!(0.5f32.to_f32(), 0.5);
        assert_eq!(i16::MIN.to_f32(), -1.0);
        assert_eq!(i16::MAX.to_f32(), 32767.0 / 32768.0);
        assert_eq!(i32::MIN.to_f32(), -1.0);
        assert!((i32::MAX.to_f32() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn push_samples_reports_overflow_without_blocking() {
        let ring = SampleRing::with_capacity(8);
        let shared = crate::status::shared();
        let data: Vec<f32> = (0..12).map(|i| i as f32).collect();
        push_samples(&data, &ring, &shared);
        assert_eq!(ring.available(), 8);
        assert_eq!(shared.dropped_input_samples.load(Ordering::Relaxed), 4);
        let mut out = [0.0f32; 8];
        assert_eq!(ring.pop(&mut out), 8);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    }
}
