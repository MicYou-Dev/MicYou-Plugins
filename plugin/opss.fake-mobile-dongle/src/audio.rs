//! Channel mapping and sample sanitising between capture and resampling.
//!
//! The plugin deliberately applies no gain, attenuation or loudness policy:
//! level, AGC and other tonal processing belong to MicYou's DSP chain.

pub const CAPTURE_OUTPUT_RATE: u32 = 48_000;
pub const OUTPUT_CHANNELS: usize = 2;
pub const FRAME_MS: usize = 20;
pub const FRAME_FRAMES: usize = CAPTURE_OUTPUT_RATE as usize * FRAME_MS / 1000;
pub const FRAME_SAMPLES: usize = FRAME_FRAMES * OUTPUT_CHANNELS;
pub const AUDIO_FORMAT_PCM_FLOAT: i32 = 4;
pub const AUDIO_CODEC_PCM: i32 = 0;

/// Convert one de-interleaved block of captured samples to stereo f32 frames.
///
/// * mono: copied unchanged to both channels
/// * stereo: preserved
/// * more than two channels: averaged to mono, then copied to both channels
///
/// Samples are passed at their original level. Only non-finite values (which
/// cannot be represented meaningfully in audio and would poison recursive
/// filters downstream) are replaced with silence.
pub fn map_to_stereo(input: &[f32], channels: usize, out: &mut Vec<[f32; 2]>) {
    out.clear();
    if channels == 0 || channels > 64 || input.is_empty() {
        return;
    }
    let frames = input.len() / channels;
    out.reserve(frames);
    for frame in input.chunks_exact(channels).take(frames) {
        let (left, right) = match channels {
            1 => {
                let value = clean(frame[0]);
                (value, value)
            }
            2 => (clean(frame[0]), clean(frame[1])),
            _ => {
                let sum: f32 = frame
                    .iter()
                    .map(|&sample| if sample.is_finite() { sample } else { 0.0 })
                    .sum();
                let value = clean(sum / channels as f32);
                (value, value)
            }
        };
        out.push([left, right]);
    }
}

fn clean(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::SQRT_2;

    #[test]
    fn mono_is_duplicated_to_stereo() {
        let mut out = Vec::new();
        map_to_stereo(&[0.25, -0.5], 1, &mut out);
        assert_eq!(out, vec![[0.25, 0.25], [-0.5, -0.5]]);
    }

    #[test]
    fn stereo_is_preserved() {
        let mut out = Vec::new();
        map_to_stereo(&[0.25, -0.5, 0.75, -0.125], 2, &mut out);
        assert_eq!(out, vec![[0.25, -0.5], [0.75, -0.125]]);
    }

    #[test]
    fn surround_is_averaged_to_dual_mono() {
        let mut out = Vec::new();
        map_to_stereo(&[0.2, 0.4, 0.6, 0.0, 1.0, 1.0, 0.0, 0.0], 4, &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0][0] - 0.3).abs() < 1e-6);
        assert_eq!(out[0][0], out[0][1]);
        assert!((out[1][0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn levels_are_not_modified_by_the_plugin() {
        let input = [0.000_1f32, -0.000_1, 0.5, -0.5, 1.0, -1.0, 2.0, -3.0];
        let mut out = Vec::new();
        map_to_stereo(&input, 2, &mut out);
        assert_eq!(
            out,
            vec![
                [0.000_1, -0.000_1],
                [0.5, -0.5],
                [1.0, -1.0],
                [2.0, -3.0],
            ]
        );
    }

    #[test]
    fn non_finite_samples_become_silence() {
        let mut out = Vec::new();
        map_to_stereo(
            &[f32::NAN, f32::INFINITY, -0.25, f32::NEG_INFINITY],
            2,
            &mut out,
        );
        assert_eq!(out, vec![[0.0, 0.0], [-0.25, 0.0]]);
    }

    #[test]
    fn partial_frame_is_ignored() {
        let mut out = Vec::new();
        map_to_stereo(&[0.5, 0.25, 0.9], 2, &mut out);
        assert_eq!(out, vec![[0.5, 0.25]]);
    }

    #[test]
    fn frame_size_is_twenty_milliseconds() {
        assert_eq!(FRAME_FRAMES, 960);
        assert_eq!(FRAME_SAMPLES, 1920);
        // 960 stereo f32 frames: 960 * 2 channels * 4 bytes.
        assert_eq!(FRAME_SAMPLES * 4, 7680);
        // Silence is exactly zero and untouched gain keeps -3 dB at 1/sqrt(2).
        assert_eq!(clean(0.0), 0.0);
        assert!((clean(1.0 / SQRT_2) - 0.707_106_77).abs() < 1e-6);
    }
}
