//! Minimal, independent implementation of the MicYou TCP wire protocol
//! subset needed by the virtual mobile source.
//!
//! This is an interoperability re-implementation, not a copy of the host's
//! GPL crate: only the protobuf field numbers/types used on the wire are
//! declared here.

use prost::Message;

pub const PACKET_MAGIC: i32 = 0x4D69_6359; // "MicY"
pub const UDP_PACKET_MAGIC: i32 = 0x4D69_6355; // "MicU", documented for completeness
pub const HANDSHAKE_CLIENT_STR: &[u8; 12] = b"MicYouCheck1";
pub const HANDSHAKE_SERVER_STR: &[u8; 12] = b"MicYouCheck2";
pub const FRAME_HEADER_LEN: usize = 8;
pub const MAX_CONTROL_PAYLOAD_LEN: usize = 1024 * 1024;
pub const CLIENT_PLATFORM: &str = "unknown";
pub const CLIENT_TRANSPORT: &str = "tcp";

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct MessageWrapper {
    #[prost(message, optional, tag = "1")]
    pub audio_packet: Option<AudioPacketMessageOrdered>,
    #[prost(message, optional, tag = "2")]
    pub connect: Option<ConnectMessage>,
    #[prost(message, optional, tag = "5")]
    pub ping: Option<PingMessage>,
    #[prost(message, optional, tag = "6")]
    pub pong: Option<PongMessage>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct ConnectMessage {
    #[prost(int64, tag = "1")]
    pub session_id: i64,
    #[prost(string, tag = "2")]
    pub platform: String,
    #[prost(string, tag = "3")]
    pub transport: String,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct PingMessage {
    #[prost(int64, tag = "1")]
    pub timestamp: i64,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct PongMessage {
    #[prost(int64, tag = "1")]
    pub timestamp: i64,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct AudioPacketMessageOrdered {
    #[prost(int32, tag = "1")]
    pub sequence_number: i32,
    #[prost(message, optional, tag = "2")]
    pub audio_packet: Option<AudioPacketMessage>,
    #[prost(int64, tag = "3")]
    pub timestamp: i64,
    #[prost(bytes = "vec", tag = "4")]
    pub fec_buffer: Vec<u8>,
    #[prost(int32, tag = "5")]
    pub fec_sequence_number: i32,
    #[prost(int64, tag = "6")]
    pub session_id: i64,
    #[prost(uint32, repeated, tag = "7")]
    pub fec_packet_lengths: Vec<u32>,
}

#[derive(Clone, PartialEq, ::prost::Message)]
pub struct AudioPacketMessage {
    #[prost(bytes = "vec", tag = "1")]
    pub buffer: Vec<u8>,
    #[prost(int32, tag = "2")]
    pub sample_rate: i32,
    #[prost(int32, tag = "3")]
    pub channel_count: i32,
    #[prost(int32, tag = "4")]
    pub audio_format: i32,
    #[prost(int32, tag = "5")]
    pub codec: i32,
}

impl MessageWrapper {
    pub fn connect(session_id: i64) -> Self {
        Self {
            audio_packet: None,
            connect: Some(ConnectMessage {
                session_id,
                platform: CLIENT_PLATFORM.to_string(),
                transport: CLIENT_TRANSPORT.to_string(),
            }),
            ping: None,
            pong: None,
        }
    }

    pub fn ordered_audio(
        session_id: i64,
        sequence_number: i32,
        timestamp: i64,
        pcm: Vec<u8>,
    ) -> Self {
        Self {
            audio_packet: Some(AudioPacketMessageOrdered {
                sequence_number,
                audio_packet: Some(AudioPacketMessage {
                    buffer: pcm,
                    sample_rate: crate::audio::CAPTURE_OUTPUT_RATE as i32,
                    channel_count: crate::audio::OUTPUT_CHANNELS as i32,
                    audio_format: crate::audio::AUDIO_FORMAT_PCM_FLOAT,
                    codec: crate::audio::AUDIO_CODEC_PCM,
                }),
                timestamp,
                fec_buffer: Vec::new(),
                fec_sequence_number: 0,
                session_id,
                fec_packet_lengths: Vec::new(),
            }),
            connect: None,
            ping: None,
            pong: None,
        }
    }

    pub fn pong(timestamp: i64) -> Self {
        Self {
            audio_packet: None,
            connect: None,
            ping: None,
            pong: Some(PongMessage { timestamp }),
        }
    }
}

/// Parse the 8-byte frame header: magic and payload length are big-endian i32.
pub fn parse_frame_header(header: &[u8; FRAME_HEADER_LEN]) -> Result<usize, String> {
    let magic = i32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    if magic != PACKET_MAGIC {
        return Err(format!("unexpected frame magic 0x{magic:08X}"));
    }
    let payload_len = i32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    if payload_len < 0 {
        return Err(format!("negative frame length {payload_len}"));
    }
    let payload_len = payload_len as usize;
    if payload_len > MAX_CONTROL_PAYLOAD_LEN {
        return Err(format!("frame too large: {payload_len} bytes"));
    }
    Ok(payload_len)
}

/// Encode one complete framed message ready for `TcpStream::write_all`.
pub fn encode_frame(message: &MessageWrapper) -> Result<Vec<u8>, String> {
    let payload = message.encode_to_vec();
    if payload.len() > MAX_CONTROL_PAYLOAD_LEN {
        return Err(format!("outgoing frame too large: {} bytes", payload.len()));
    }
    let payload_len = i32::try_from(payload.len()).map_err(|_| "frame length overflow".to_string())?;
    let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(&PACKET_MAGIC.to_be_bytes());
    frame.extend_from_slice(&payload_len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Deterministic mixer used to derive a non-zero positive session id from
/// unpredictable process inputs. No cryptographic properties are required.
pub fn derive_session_id(seed: u64) -> i64 {
    let mut x = seed ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    let positive = (x & 0x7FFF_FFFF_FFFF_FFFF) as i64;
    if positive == 0 {
        1
    } else {
        positive
    }
}

pub fn unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_frame_round_trips_through_prost() {
        let message = MessageWrapper::connect(0x1122_3344_5566_77);
        let frame = encode_frame(&message).unwrap();
        assert_eq!(&frame[..4], &[0x4D, 0x69, 0x63, 0x59]);
        let header: [u8; 8] = frame[..8].try_into().unwrap();
        let len = parse_frame_header(&header).unwrap();
        assert_eq!(len, frame.len() - 8);
        let decoded = MessageWrapper::decode(&frame[8..]).unwrap();
        let connect = decoded.connect.expect("connect");
        assert_eq!(connect.session_id, 0x1122_3344_5566_77);
        assert_eq!(connect.platform, "unknown");
        assert_eq!(connect.transport, "tcp");
        assert!(decoded.audio_packet.is_none());
    }

    #[test]
    fn ordered_audio_frame_carries_48k_stereo_float_pcm() {
        let pcm = vec![0u8; crate::audio::FRAME_SAMPLES * 4];
        let message = MessageWrapper::ordered_audio(42, 7, 1_700_000_000_000, pcm);
        let frame = encode_frame(&message).unwrap();
        let len = parse_frame_header(&frame[..8].try_into().unwrap()).unwrap();
        assert_eq!(len, frame.len() - 8);
        let decoded = MessageWrapper::decode(&frame[8..]).unwrap();
        let ordered = decoded.audio_packet.expect("ordered audio");
        assert_eq!(ordered.sequence_number, 7);
        assert_eq!(ordered.session_id, 42);
        assert_eq!(ordered.timestamp, 1_700_000_000_000);
        assert!(ordered.fec_buffer.is_empty());
        assert_eq!(ordered.fec_sequence_number, 0);
        assert!(ordered.fec_packet_lengths.is_empty());
        let audio = ordered.audio_packet.expect("audio");
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.channel_count, 2);
        assert_eq!(audio.audio_format, 4);
        assert_eq!(audio.codec, 0);
        assert_eq!(audio.buffer.len(), 7680);
        // Mirrors Session.rs validation: non-empty, <= 64 KiB, frame aligned.
        assert!(!audio.buffer.is_empty() && audio.buffer.len() <= 64 * 1024);
        assert_eq!(audio.buffer.len() % (4 * 2), 0);
    }

    #[test]
    fn pong_and_ping_round_trip() {
        let pong = MessageWrapper::pong(123456);
        let frame = encode_frame(&pong).unwrap();
        let decoded = MessageWrapper::decode(&frame[8..]).unwrap();
        assert_eq!(decoded.pong, Some(PongMessage { timestamp: 123456 }));
        let ping = MessageWrapper {
            audio_packet: None,
            connect: None,
            ping: Some(PingMessage { timestamp: 99 }),
            pong: None,
        };
        let frame = encode_frame(&ping).unwrap();
        let decoded = MessageWrapper::decode(&frame[8..]).unwrap();
        assert_eq!(decoded.ping, Some(PingMessage { timestamp: 99 }));
    }

    #[test]
    fn bad_headers_are_rejected() {
        let mut header = [0u8; 8];
        header[..4].copy_from_slice(&0x1234_5678i32.to_be_bytes());
        header[4..].copy_from_slice(&16i32.to_be_bytes());
        assert!(parse_frame_header(&header).is_err());

        header[..4].copy_from_slice(&PACKET_MAGIC.to_be_bytes());
        header[4..].copy_from_slice(&(-1i32).to_be_bytes());
        assert!(parse_frame_header(&header).is_err());

        header[4..].copy_from_slice(&((MAX_CONTROL_PAYLOAD_LEN as i32) + 1).to_be_bytes());
        assert!(parse_frame_header(&header).is_err());

        header[4..].copy_from_slice(&(MAX_CONTROL_PAYLOAD_LEN as i32).to_be_bytes());
        assert_eq!(parse_frame_header(&header).unwrap(), MAX_CONTROL_PAYLOAD_LEN);
    }

    #[test]
    fn session_ids_are_non_zero_positive_and_varied() {
        let mut seen = std::collections::HashSet::new();
        for seed in 0..1000u64 {
            let id = derive_session_id(seed);
            assert!(id > 0);
            assert!(seen.insert(id), "duplicate id for seed {seed}");
        }
    }

    #[test]
    fn handshake_literals_match_host() {
        assert_eq!(HANDSHAKE_CLIENT_STR.len(), 12);
        assert_eq!(HANDSHAKE_SERVER_STR.len(), 12);
        assert_ne!(HANDSHAKE_CLIENT_STR, HANDSHAKE_SERVER_STR);
        assert_eq!(UDP_PACKET_MAGIC, 0x4D69_6355);
    }
}
