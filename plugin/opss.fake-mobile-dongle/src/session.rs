//! One active virtual-source session: connect to the local MicYou TCP
//! listener, capture the selected microphone and stream framed PCM frames.

use crate::audio::{map_to_stereo, CAPTURE_OUTPUT_RATE, FRAME_FRAMES};
use crate::capture;
use crate::config::{self, Config, LOCAL_SERVER_HOST};
use crate::protocol::{
    derive_session_id, encode_frame, parse_frame_header, unix_millis, MessageWrapper,
    HANDSHAKE_CLIENT_STR, HANDSHAKE_SERVER_STR,
};
use crate::resampler::StereoResampler;
use crate::ring::SampleRing;
use crate::status::{
    Shared, PHASE_CONNECTING, PHASE_ERROR, PHASE_STANDBY, PHASE_STARTING, PHASE_STREAMING,
    PHASE_WIFI_ONLY,
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FRAME_INTERVAL: Duration = Duration::from_millis(20);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
const CAPTURE_START_TIMEOUT: Duration = Duration::from_secs(4);
/// At most 120 ms of resampled audio may wait for the 20 ms pacer.
const MAX_PENDING_FRAMES: usize = CAPTURE_OUTPUT_RATE as usize * 120 / 1000;
const RING_CAPACITY_SAMPLES: usize = 1 << 17;
/// After our own socket closes, allow the host's `connected_devices` snapshot
/// (updated by the 500 ms plugin timer) to settle before deciding whether a
/// real phone is present.
const DISCONNECT_GRACE: Duration = Duration::from_millis(1300);
const STANDBY_POLL: Duration = Duration::from_millis(80);

static SESSION_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn spawn_session(config: Config, shared: Arc<Shared>, stop: Arc<AtomicBool>) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("fm-dongle-session".into())
        .spawn(move || run_session(config, shared, stop))
}

fn run_session(config: Config, shared: Arc<Shared>, stop: Arc<AtomicBool>) {
    let mut attempts: u32 = 0;
    let mut ever_connected = false;

    while !stop.load(Ordering::Acquire) {
        // The virtual source is strictly Wi-Fi mode only. In USB or Web mode
        // it must not probe the loopback listener, hold a microphone or keep
        // a session alive: park the thread and wait until Wi-Fi returns.
        if shared.host_mode() != config::HOST_MODE_WIFI {
            shared.set_phase(PHASE_WIFI_ONLY);
            shared.clear_error();
            attempts = 0;
            while !stop.load(Ordering::Acquire)
                && shared.host_mode() != config::HOST_MODE_WIFI
            {
                thread::sleep(STANDBY_POLL);
            }
            continue;
        }

        // Real phone priority. While we are connected this flag is also true
        // because it includes our own session, so it is only consulted here,
        // before we attempt to connect.
        if shared.external_present.load(Ordering::Acquire) {
            shared.set_phase(PHASE_STANDBY);
            while !stop.load(Ordering::Acquire) && shared.external_present.load(Ordering::Acquire) {
                thread::sleep(STANDBY_POLL);
            }
            continue;
        }

        shared.set_phase(PHASE_CONNECTING);
        shared.clear_error();

        // The loopback address is fixed; the port is never stored by the
        // plugin. Re-read MicYou's shared server.json on every attempt so a
        // changed host port is picked up without touching plugin settings.
        let port = config::server_port();
        let (stream, session_id) = match connect_and_handshake(port) {
            Ok(pair) => pair,
            Err(_) => {
                let delay = backoff_ms(attempts);
                attempts = attempts.saturating_add(1);
                if !sleep_interruptible(Duration::from_millis(delay), &stop) {
                    break;
                }
                continue;
            }
        };

        attempts = 0;
        if ever_connected {
            shared.reconnects.fetch_add(1, Ordering::Relaxed);
        }
        ever_connected = true;
        shared.prepare_capture_attempt();
        shared.set_phase(PHASE_STARTING);

        match run_connected(stream, session_id, &config, &shared, &stop) {
            ConnectedEnd::Stopped => break,
            ConnectedEnd::Capture(error) => {
                // A missing or busy microphone is latched until the user
                // presses Start again or changes configuration. This avoids
                // connect/disconnect notification churn against the host.
                shared.set_phase(PHASE_ERROR);
                shared.set_error(error);
                break;
            }
            ConnectedEnd::ModeChanged => {
                // Switching away from Wi-Fi closes the virtual connection
                // immediately; the next iteration parks in PHASE_WIFI_ONLY
                // without touching the host or the microphone.
                shared.set_phase(PHASE_WIFI_ONLY);
                shared.clear_error();
                attempts = 0;
            }
            ConnectedEnd::Network(_error) => {
                shared.set_phase(PHASE_CONNECTING);
                if !sleep_interruptible(DISCONNECT_GRACE, &stop) {
                    break;
                }
                // The timer has refreshed external_present during the grace
                // period; the next iteration decides between standby and
                // reconnecting.
            }
        }
    }

    shared.capture_active.store(false, Ordering::Release);
    if stop.load(Ordering::Acquire) {
        shared.set_phase(crate::status::PHASE_STOPPED);
    }
}

fn backoff_ms(attempt: u32) -> u64 {
    match attempt {
        0 => 500,
        1 => 1_000,
        _ => 2_000,
    }
}

fn sleep_interruptible(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(Duration::from_millis(25)));
    }
}

fn next_session_id() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let sequence = SESSION_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let seed = nanos ^ pid.rotate_left(21) ^ sequence.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    derive_session_id(seed)
}

/// TCP connect to the loopback listener on `port`, then MicYou handshake and
/// the first `Connect` frame.
fn connect_and_handshake(port: u16) -> Result<(TcpStream, i64), String> {
    let host: std::net::Ipv4Addr = LOCAL_SERVER_HOST
        .parse()
        .map_err(|_| "invalid loopback address".to_string())?;
    let addr = SocketAddr::from((host, port));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .map_err(|e| format!("connect failed: {e}"))?;

    stream
        .set_nodelay(true)
        .map_err(|e| format!("cannot enable TCP_NODELAY: {e}"))?;
    stream
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(|e| format!("cannot set handshake read timeout: {e}"))?;
    stream
        .set_write_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(|e| format!("cannot set handshake write timeout: {e}"))?;

    stream
        .write_all(HANDSHAKE_CLIENT_STR)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("handshake send failed: {e}"))?;
    let mut reply = [0u8; 12];
    stream
        .read_exact(&mut reply)
        .map_err(|e| format!("handshake reply failed: {e}"))?;
    if &reply != HANDSHAKE_SERVER_STR {
        return Err("unexpected handshake reply; is this a MicYou TCP listener?".to_string());
    }

    let session_id = next_session_id();
    let frame = encode_frame(&MessageWrapper::connect(session_id))?;
    stream
        .write_all(&frame)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Connect frame send failed: {e}"))?;

    // The reader loop wants a blocking socket unblocked by shutdown().
    stream
        .set_read_timeout(None)
        .map_err(|e| format!("cannot clear read timeout: {e}"))?;
    stream
        .set_write_timeout(Some(SEND_TIMEOUT))
        .map_err(|e| format!("cannot set audio send timeout: {e}"))?;
    Ok((stream, session_id))
}

enum ConnectedEnd {
    Stopped,
    Network(String),
    Capture(String),
    ModeChanged,
}

fn writer_lock(writer: &Arc<Mutex<TcpStream>>) -> MutexGuard<'_, TcpStream> {
    writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn stop_connection(
    writer: &Arc<Mutex<TcpStream>>,
    conn_stop: &Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
) {
    conn_stop.store(true, Ordering::Release);
    {
        let guard = writer_lock(writer);
        let _ = guard.shutdown(Shutdown::Both);
    }
    if let Some(handle) = reader {
        let _ = handle.join();
    }
}

fn reader_loop(
    mut socket: TcpStream,
    writer: Arc<Mutex<TcpStream>>,
    conn_stop: Arc<AtomicBool>,
    peer_closed: Arc<AtomicBool>,
) {
    let mut header = [0u8; 8];
    while !conn_stop.load(Ordering::Acquire) {
        if let Err(error) = socket.read_exact(&mut header) {
            if !conn_stop.load(Ordering::Acquire) {
                let _ = error;
                peer_closed.store(true, Ordering::Release);
            }
            break;
        }
        let payload_len = match parse_frame_header(&header) {
            Ok(len) => len,
            Err(_) => {
                peer_closed.store(true, Ordering::Release);
                break;
            }
        };
        let mut payload = vec![0u8; payload_len];
        if socket.read_exact(&mut payload).is_err() {
            if !conn_stop.load(Ordering::Acquire) {
                peer_closed.store(true, Ordering::Release);
            }
            break;
        }
        if let Ok(message) = <MessageWrapper as prost::Message>::decode(payload.as_slice()) {
            if let Some(ping) = message.ping {
                if let Ok(frame) = encode_frame(&MessageWrapper::pong(ping.timestamp)) {
                    let mut guard = writer_lock(&writer);
                    if guard.write_all(&frame).and_then(|_| guard.flush()).is_err() {
                        if !conn_stop.load(Ordering::Acquire) {
                            peer_closed.store(true, Ordering::Release);
                        }
                        break;
                    }
                }
            }
        }
    }
}

fn run_connected(
    stream: TcpStream,
    session_id: i64,
    config: &Config,
    shared: &Arc<Shared>,
    session_stop: &Arc<AtomicBool>,
) -> ConnectedEnd {
    if shared.host_mode() != config::HOST_MODE_WIFI {
        return ConnectedEnd::ModeChanged;
    }
    let reader_socket = match stream.try_clone() {
        Ok(clone) => clone,
        Err(error) => return ConnectedEnd::Network(format!("cannot clone TCP stream: {error}")),
    };
    let writer = Arc::new(Mutex::new(stream));
    let conn_stop = Arc::new(AtomicBool::new(false));
    let peer_closed = Arc::new(AtomicBool::new(false));
    let reader = match thread::Builder::new()
        .name("fm-dongle-reader".into())
        .spawn({
            let writer = writer.clone();
            let conn_stop = conn_stop.clone();
            let peer_closed = peer_closed.clone();
            move || reader_loop(reader_socket, writer, conn_stop, peer_closed)
        }) {
        Ok(handle) => handle,
        Err(error) => {
            stop_connection(&writer, &conn_stop, None);
            return ConnectedEnd::Network(format!("cannot start reader thread: {error}"));
        }
    };

    let ring = Arc::new(SampleRing::with_capacity(RING_CAPACITY_SAMPLES));
    let capture_stop = Arc::new(AtomicBool::new(false));
    let capture_handle = match capture::spawn(
        config.device.clone(),
        ring.clone(),
        shared.clone(),
        capture_stop.clone(),
    ) {
        Ok(handle) => handle,
        Err(error) => {
            stop_connection(&writer, &conn_stop, Some(reader));
            return ConnectedEnd::Capture(format!("Cannot start capture thread: {error}"));
        }
    };

    // Wait until the input stream is actually running and its negotiated
    // format is published.
    let wait_start = Instant::now();
    loop {
        if shared.capture_active.load(Ordering::Acquire) {
            break;
        }
        if session_stop.load(Ordering::Acquire) {
            break;
        }
        if shared.host_mode() != config::HOST_MODE_WIFI {
            break;
        }
        if shared.capture_failed.load(Ordering::Acquire) || capture_handle.is_finished() {
            break;
        }
        if wait_start.elapsed() >= CAPTURE_START_TIMEOUT {
            shared.set_error("Timed out while opening the input device");
            shared.capture_failed.store(true, Ordering::Release);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    if !shared.capture_active.load(Ordering::Acquire) {
        let stopped = session_stop.load(Ordering::Acquire);
        let mode_changed = shared.host_mode() != config::HOST_MODE_WIFI;
        capture_stop.store(true, Ordering::Release);
        let _ = capture_handle.join();
        shared.capture_active.store(false, Ordering::Release);
        stop_connection(&writer, &conn_stop, Some(reader));
        if stopped {
            return ConnectedEnd::Stopped;
        }
        if mode_changed {
            return ConnectedEnd::ModeChanged;
        }
        let error = shared.error_text();
        return ConnectedEnd::Capture(if error.is_empty() {
            "Failed to start audio capture".to_string()
        } else {
            error
        });
    }

    if shared.host_mode() != config::HOST_MODE_WIFI {
        capture_stop.store(true, Ordering::Release);
        let _ = capture_handle.join();
        shared.capture_active.store(false, Ordering::Release);
        stop_connection(&writer, &conn_stop, Some(reader));
        return ConnectedEnd::ModeChanged;
    }

    let input_rate = shared.capture_rate.load(Ordering::Acquire);
    let channels = shared.capture_channels.load(Ordering::Acquire) as usize;
    if input_rate == 0 || channels == 0 {
        capture_stop.store(true, Ordering::Release);
        let _ = capture_handle.join();
        stop_connection(&writer, &conn_stop, Some(reader));
        return ConnectedEnd::Capture("Input device reported an invalid format".to_string());
    }

    shared.clear_error();
    shared.set_phase(PHASE_STREAMING);

    let outcome = stream_loop(
        &writer,
        &conn_stop,
        &peer_closed,
        &ring,
        &capture_handle,
        session_id,
        input_rate,
        channels,
        shared,
        session_stop,
    );

    capture_stop.store(true, Ordering::Release);
    let _ = capture_handle.join();
    shared.capture_active.store(false, Ordering::Release);
    stop_connection(&writer, &conn_stop, Some(reader));
    outcome
}

#[allow(clippy::too_many_arguments)]
fn stream_loop(
    writer: &Arc<Mutex<TcpStream>>,
    conn_stop: &Arc<AtomicBool>,
    peer_closed: &Arc<AtomicBool>,
    ring: &Arc<SampleRing>,
    capture_handle: &JoinHandle<()>,
    session_id: i64,
    input_rate: u32,
    channels: usize,
    shared: &Arc<Shared>,
    session_stop: &Arc<AtomicBool>,
) -> ConnectedEnd {
    let mut resampler = StereoResampler::new(input_rate, CAPTURE_OUTPUT_RATE);
    let mut raw: Vec<f32> = Vec::with_capacity(8192);
    let mut stereo_in: Vec<[f32; 2]> = Vec::with_capacity(2048);
    let mut resampled: Vec<[f32; 2]> = Vec::with_capacity(2048);
    let mut pending: VecDeque<[f32; 2]> = VecDeque::with_capacity(MAX_PENDING_FRAMES + 2048);
    let mut sequence: i32 = 0;
    let mut next_tick = Instant::now() + FRAME_INTERVAL;

    loop {
        if session_stop.load(Ordering::Acquire) {
            return ConnectedEnd::Stopped;
        }
        if shared.host_mode() != config::HOST_MODE_WIFI {
            return ConnectedEnd::ModeChanged;
        }
        if shared.capture_failed.load(Ordering::Acquire) || capture_handle.is_finished() {
            let error = shared.error_text();
            return ConnectedEnd::Capture(if error.is_empty() {
                "Audio input stream stopped unexpectedly".to_string()
            } else {
                error
            });
        }
        if peer_closed.load(Ordering::Acquire) {
            return ConnectedEnd::Network("MicYou closed the connection".to_string());
        }

        let now = Instant::now();
        if now < next_tick {
            thread::sleep(next_tick.saturating_duration_since(now).min(Duration::from_millis(4)));
            continue;
        }

        drain_capture(
            ring,
            channels,
            &mut resampler,
            &mut raw,
            &mut stereo_in,
            &mut resampled,
            &mut pending,
        );
        if pending.len() > MAX_PENDING_FRAMES {
            let drop_frames = pending.len() - MAX_PENDING_FRAMES;
            pending.drain(..drop_frames);
            shared
                .dropped_output_frames
                .fetch_add(drop_frames as u64, Ordering::Relaxed);
        }

        let mut pcm = Vec::with_capacity(FRAME_FRAMES * 2 * 4);
        let mut missing = 0u64;
        for _ in 0..FRAME_FRAMES {
            let [left, right] = pending.pop_front().unwrap_or_else(|| {
                missing += 1;
                [0.0, 0.0]
            });
            pcm.extend_from_slice(&left.to_le_bytes());
            pcm.extend_from_slice(&right.to_le_bytes());
        }
        if missing > 0 {
            shared.underrun_frames.fetch_add(missing, Ordering::Relaxed);
        }

        let message = MessageWrapper::ordered_audio(session_id, sequence, unix_millis(), pcm);
        let frame = match encode_frame(&message) {
            Ok(frame) => frame,
            Err(error) => return ConnectedEnd::Network(error),
        };
        {
            let mut guard = writer_lock(writer);
            if let Err(error) = guard.write_all(&frame).and_then(|_| guard.flush()) {
                return ConnectedEnd::Network(format!("send failed: {error}"));
            }
        }
        // If the peer closed while we were writing, let the reader flag be
        // observed on the next iteration; stats below reflect sent frames.
        sequence = sequence.wrapping_add(1);
        shared.packets_sent.fetch_add(1, Ordering::Relaxed);
        shared.frames_sent.fetch_add(FRAME_FRAMES as u64, Ordering::Relaxed);
        shared.bytes_sent.fetch_add(frame.len() as u64, Ordering::Relaxed);

        next_tick += FRAME_INTERVAL;
        if next_tick + FRAME_INTERVAL < now {
            next_tick = now + FRAME_INTERVAL;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_capture(
    ring: &SampleRing,
    channels: usize,
    resampler: &mut StereoResampler,
    raw: &mut Vec<f32>,
    stereo_in: &mut Vec<[f32; 2]>,
    resampled: &mut Vec<[f32; 2]>,
    pending: &mut VecDeque<[f32; 2]>,
) {
    loop {
        let available = ring.available();
        let frames = available / channels;
        if frames == 0 {
            break;
        }
        let samples = frames * channels;
        raw.resize(samples, 0.0);
        let got = ring.pop(raw.as_mut_slice());
        if got < samples {
            raw.truncate(got);
        }
        map_to_stereo(raw, channels, stereo_in);
        resampled.clear();
        resampler.process(stereo_in, resampled);
        pending.extend(resampled.iter().copied());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::PACKET_MAGIC;
    use std::net::TcpListener;

    #[test]
    fn real_socket_handshake_and_first_audio_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut hello = [0u8; 12];
            socket.read_exact(&mut hello).unwrap();
            assert_eq!(&hello, HANDSHAKE_CLIENT_STR);
            socket.write_all(HANDSHAKE_SERVER_STR).unwrap();
            socket.flush().unwrap();

            let mut header = [0u8; 8];
            socket.read_exact(&mut header).unwrap();
            assert_eq!(i32::from_be_bytes(header[..4].try_into().unwrap()), PACKET_MAGIC);
            let len = parse_frame_header(&header).unwrap();
            let mut payload = vec![0u8; len];
            socket.read_exact(&mut payload).unwrap();
            let connect = <MessageWrapper as prost::Message>::decode(payload.as_slice())
                .unwrap()
                .connect
                .expect("first frame must be Connect");
            assert!(connect.session_id > 0);
            assert_eq!(connect.platform, "unknown");
            assert_eq!(connect.transport, "tcp");

            // A ping from the host must be answerable with a Pong carrying the
            // same timestamp; send one and then consume the audio frame.
            let ping = MessageWrapper {
                audio_packet: None,
                connect: None,
                ping: Some(crate::protocol::PingMessage { timestamp: 777 }),
                pong: None,
            };
            socket.write_all(&encode_frame(&ping).unwrap()).unwrap();
            socket.flush().unwrap();

            socket.read_exact(&mut header).unwrap();
            let len = parse_frame_header(&header).unwrap();
            let mut payload = vec![0u8; len];
            socket.read_exact(&mut payload).unwrap();
            let audio = <MessageWrapper as prost::Message>::decode(payload.as_slice())
                .unwrap()
                .audio_packet
                .expect("ordered audio");
            (connect.session_id, audio)
        });

        let (mut stream, session_id) = connect_and_handshake(port).unwrap();
        assert!(session_id > 0);
        let pcm = vec![0u8; FRAME_FRAMES * 2 * 4];
        let frame = encode_frame(&MessageWrapper::ordered_audio(session_id, 0, 1234, pcm)).unwrap();
        stream.write_all(&frame).unwrap();
        stream.flush().unwrap();

        let (server_session, audio) = server.join().unwrap();
        assert_eq!(server_session, session_id);
        assert_eq!(audio.sequence_number, 0);
        assert_eq!(audio.session_id, session_id);
        let inner = audio.audio_packet.unwrap();
        assert_eq!(inner.sample_rate, 48_000);
        assert_eq!(inner.channel_count, 2);
        assert_eq!(inner.buffer.len(), 7680);
    }

    #[test]
    fn refused_connection_is_a_clean_error() {
        // Reserve an ephemeral port and release it so nothing listens there.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        assert!(connect_and_handshake(port).is_err());
    }

    #[test]
    fn wrong_handshake_reply_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut hello = [0u8; 12];
            socket.read_exact(&mut hello).unwrap();
            socket.write_all(b"NotMicYou!!!").unwrap();
            socket.flush().unwrap();
        });
        let error = connect_and_handshake(port).err().expect("must fail");
        assert!(error.contains("unexpected handshake reply"), "{error}");
        server.join().unwrap();
    }

    #[test]
    fn non_wifi_host_parks_without_opening_a_connection_or_microphone() {
        let shared = crate::status::shared();
        shared
            .host_mode
            .store(crate::config::HOST_MODE_USB, Ordering::Release);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = thread::spawn({
            let shared = shared.clone();
            let stop = stop.clone();
            move || run_session(Config::default(), shared, stop)
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while shared.phase() != PHASE_WIFI_ONLY && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(shared.phase(), PHASE_WIFI_ONLY);
        assert_eq!(shared.host_mode(), crate::config::HOST_MODE_USB);
        assert_eq!(shared.reconnects.load(Ordering::Relaxed), 0);
        assert_eq!(shared.frames_sent.load(Ordering::Relaxed), 0);
        assert!(!shared.capture_active.load(Ordering::Acquire));
        stop.store(true, Ordering::Release);
        worker.join().unwrap();
        assert_eq!(shared.phase(), crate::status::PHASE_STOPPED);
    }
}
