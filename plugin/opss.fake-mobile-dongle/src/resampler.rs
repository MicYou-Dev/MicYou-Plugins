//! Streaming stereo sample-rate converter to 48 kHz.
//!
//! Uses four-point Catmull-Rom cubic interpolation (the same polynomial
//! family MicYou already uses for its own capture resampler), but keeps the
//! implementation dependency-free and deterministic so it can be exercised
//! by GitHub Actions without audio hardware. The converter is causal with a
//! two-input-frame look-ahead (about 42 microseconds at 48 kHz); in exchange
//! it preserves low-frequency voice content and introduces no allocation in
//! the steady-state loop after the history vector reaches its small capacity.

pub struct StereoResampler {
    step: f64,
    /// Position of the next output frame in `history`, in input frames.
    pos: f64,
    history: Vec<[f32; 2]>,
}

impl StereoResampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        assert!(input_rate > 0 && output_rate > 0);
        let mut history = Vec::with_capacity(4096);
        // Two leading zeros supply the two left neighbours of input frame 0.
        history.push([0.0, 0.0]);
        history.push([0.0, 0.0]);
        Self {
            step: input_rate as f64 / output_rate as f64,
            pos: 2.0,
            history,
        }
    }

    pub fn input_frames_per_output_frame(&self) -> f64 {
        self.step
    }

    /// Feed any number of stereo input frames and append the produced
    /// 48 kHz frames to `out` (which is not cleared).
    pub fn process(&mut self, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if !input.is_empty() {
            self.history.extend_from_slice(input);
        }
        loop {
            let base = self.pos.floor();
            if base < 1.0 {
                break;
            }
            let index = base as usize;
            if index + 2 >= self.history.len() {
                break;
            }
            let t = (self.pos - base) as f32;
            let (y0, y1, y2, y3) = (
                self.history[index - 1],
                self.history[index],
                self.history[index + 1],
                self.history[index + 2],
            );
            out.push([
                cubic(y0[0], y1[0], y2[0], y3[0], t),
                cubic(y0[1], y1[1], y2[1], y3[1], t),
            ]);
            self.pos += self.step;
        }

        // Keep one input frame to the left of the next interpolation point.
        let keep_from = (self.pos.floor() as isize - 1).max(0) as usize;
        let drop = keep_from.min(self.history.len());
        if drop > 0 {
            self.history.drain(..drop);
            self.pos -= drop as f64;
        }
    }

    #[cfg(test)]
    fn buffered_frames(&self) -> usize {
        self.history.len()
    }
}

#[inline]
fn cubic(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let a = -y0 + 3.0 * y1 - 3.0 * y2 + y3;
    let b = 2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3;
    let c = -y0 + y2;
    let value = 0.5 * (a * t * t * t + b * t * t + c * t + 2.0 * y1);
    if value.is_finite() {
        value.clamp(-1.5, 1.5)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(input_rate: u32, frames: usize, frequency: f32) -> Vec<[f32; 2]> {
        (0..frames)
            .map(|n| {
                let value =
                    (2.0 * std::f32::consts::PI * frequency * n as f32 / input_rate as f32).sin()
                        * 0.5;
                [value, value]
            })
            .collect()
    }

    fn rms(frames: &[[f32; 2]]) -> f32 {
        if frames.is_empty() {
            return 0.0;
        }
        let sum: f64 = frames.iter().map(|f| (f[0] as f64) * (f[0] as f64)).sum();
        (sum / frames.len() as f64).sqrt() as f32
    }

    #[test]
    fn same_rate_is_near_identity_with_small_lookahead() {
        let input = sine(48_000, 4800, 1000.0);
        let mut resampler = StereoResampler::new(48_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&input, &mut out);
        // Two-frame look-ahead before an output can be produced: output[k]
        // is input[k], and the final two input frames have no output yet.
        assert_eq!(out.len(), input.len() - 2);
        for (k, frame) in out.iter().enumerate() {
            assert!((frame[0] - input[k][0]).abs() < 1e-5, "frame {k}");
            assert_eq!(frame[0], frame[1]);
        }
    }

    #[test]
    fn upsamples_44100_to_48000_with_expected_count_and_level() {
        let input = sine(44_100, 44_100, 440.0);
        let original_rms = rms(&input);
        let mut resampler = StereoResampler::new(44_100, 48_000);
        let mut out = Vec::new();
        resampler.process(&input, &mut out);
        assert!(out.len() >= 47_990 && out.len() <= 48_000, "len {}", out.len());
        // Compare the steady-state middle, away from the look-ahead edges.
        let middle = &out[2000..out.len() - 2000];
        let got = rms(middle);
        assert!((got - original_rms).abs() < 0.01, "rms {got} vs {original_rms}");
        assert!(out.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn downsamples_96000_to_48000_without_instability() {
        let input = sine(96_000, 96_000, 1000.0);
        let mut resampler = StereoResampler::new(96_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&input, &mut out);
        assert!(out.len() >= 47_990 && out.len() <= 48_000, "len {}", out.len());
        let middle = &out[2000..out.len() - 2000];
        let got = rms(middle);
        assert!((got - 0.5 / 2f32.sqrt()).abs() < 0.01, "rms {got}");
        assert!(out.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn chunking_does_not_change_the_result() {
        let input = sine(44_100, 20_000, 330.0);
        let mut whole = Vec::new();
        StereoResampler::new(44_100, 48_000).process(&input, &mut whole);

        let mut chunked = Vec::new();
        let mut resampler = StereoResampler::new(44_100, 48_000);
        for chunk in input.chunks(313) {
            resampler.process(chunk, &mut chunked);
        }
        assert_eq!(whole.len(), chunked.len());
        for (index, (a, b)) in whole.iter().zip(chunked.iter()).enumerate() {
            assert!((a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6, "frame {index}");
        }
    }

    #[test]
    fn history_stays_bounded_over_a_long_stream() {
        let mut resampler = StereoResampler::new(44_100, 48_000);
        let mut out = Vec::with_capacity(512);
        let chunk = sine(44_100, 441, 440.0);
        let mut total = 0usize;
        for _ in 0..1000 {
            out.clear();
            resampler.process(&chunk, &mut out);
            total += out.len();
            assert!(resampler.buffered_frames() < 64, "history {}", resampler.buffered_frames());
        }
        assert!(total > 478_000 && total < 481_000, "total {total}");
    }

    #[test]
    fn silence_stays_silent_and_step_is_exact() {
        let mut resampler = StereoResampler::new(32_000, 48_000);
        assert!((resampler.input_frames_per_output_frame() - 2.0 / 3.0).abs() < 1e-12);
        let mut out = Vec::new();
        resampler.process(&vec![[0.0, 0.0]; 3200], &mut out);
        assert_eq!(out.len(), 4798);
        assert!(out.iter().flatten().all(|&v| v == 0.0));
    }
}
