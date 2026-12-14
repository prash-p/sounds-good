//! Variable-ratio resampler for clock-drift compensation.
//!
//! When audio is captured from one device and played on another, the two
//! clocks never agree exactly: over a film, a 50 ppm mismatch adds up to a
//! third of a second. The bridge between the devices therefore plays the
//! captured stream very slightly faster or slower. This module does that
//! with a windowed-sinc interpolator whose ratio can change on every call.
//! The same code converts between different nominal sample rates.

/// Number of filter taps: input frames that contribute to one output frame.
const TAPS: usize = 32;
/// Number of tabulated fractional positions between two input frames.
const PHASES: usize = 256;
/// Kaiser window shape; about 90 dB stop-band attenuation.
const KAISER_BETA: f64 = 9.0;
/// One input frame in the 32.32 fixed-point position format.
const ONE: u64 = 1 << 32;

/// Zeroth-order modified Bessel function of the first kind.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half = x / 2.0;
    for k in 1..64 {
        term *= (half / k as f64) * (half / k as f64);
        sum += term;
        if term < 1e-16 * sum {
            break;
        }
    }
    sum
}

/// Streaming sinc resampler for interleaved `f32` audio.
///
/// Positions are tracked in fixed point, so the number of input frames a
/// call will consume is known exactly beforehand ([`Resampler::input_needed`]).
/// Nothing is allocated after construction.
#[derive(Clone, Debug)]
pub struct Resampler {
    channels: usize,
    /// `(PHASES + 1)` kernels of `TAPS` coefficients each.
    table: Vec<f32>,
    /// Per channel, the last `TAPS` input samples stored twice in a row so
    /// that a contiguous window is always available.
    history: Vec<f32>,
    history_pos: usize,
    /// Integer part: input frames to feed before the next output frame.
    /// Fraction: position of that output frame between two input frames.
    phase: u64,
    nominal_step: f64,
    /// True if the kernel at fraction 0 is a pure delay (no rate change).
    transparent_at_zero: bool,
}

impl Resampler {
    /// Creates a resampler converting from `in_rate` to `out_rate`.
    pub fn new(channels: usize, in_rate: f64, out_rate: f64) -> Self {
        let channels = channels.max(1);
        let nominal_step = in_rate / out_rate;
        // When downsampling, lower the cut-off to the new Nyquist frequency
        // (with a little margin) to keep aliasing out.
        let cutoff = if out_rate < in_rate {
            out_rate / in_rate * 0.96
        } else {
            1.0
        };
        let centre = (TAPS / 2 - 1) as f64;
        let half_width = (TAPS / 2) as f64;
        let i0_beta = bessel_i0(KAISER_BETA);

        let mut table = vec![0.0f32; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let mut row = [0.0f64; TAPS];
            let mut sum = 0.0;
            for (j, c) in row.iter_mut().enumerate() {
                // Distance from input sample j to the interpolation point.
                let d = j as f64 - centre - frac;
                let x = d / half_width;
                let window = if x.abs() < 1.0 {
                    bessel_i0(KAISER_BETA * (1.0 - x * x).sqrt()) / i0_beta
                } else {
                    0.0
                };
                let arg = std::f64::consts::PI * cutoff * d;
                let sinc = if arg.abs() < 1e-9 { 1.0 } else { arg.sin() / arg };
                *c = cutoff * sinc * window;
                sum += *c;
            }
            // Unity gain at DC for every phase, so the level does not ripple
            // with the fractional position.
            for (j, c) in row.iter().enumerate() {
                table[p * TAPS + j] = (c / sum) as f32;
            }
        }
        let transparent_at_zero = cutoff == 1.0;
        if transparent_at_zero {
            // sin(pi*k) is only approximately zero in floating point; make
            // the integer-position kernels exact so that no drift means no
            // change to the samples at all.
            for (p, centre_tap) in [(0, TAPS / 2 - 1), (PHASES, TAPS / 2)] {
                let row = &mut table[p * TAPS..(p + 1) * TAPS];
                row.fill(0.0);
                row[centre_tap] = 1.0;
            }
        }

        Self {
            channels,
            table,
            history: vec![0.0; channels * 2 * TAPS],
            history_pos: 0,
            phase: (TAPS as u64 / 2 + 1) * ONE,
            nominal_step,
            transparent_at_zero,
        }
    }

    /// Input frames per output frame when the clocks agree.
    pub fn nominal_step(&self) -> f64 {
        self.nominal_step
    }

    /// Delay through the resampler, in input frames.
    pub fn latency_frames(&self) -> usize {
        TAPS / 2
    }

    #[inline]
    fn step_fixed(step: f64) -> u64 {
        (step.clamp(1.0 / 64.0, 64.0) * ONE as f64).round() as u64
    }

    /// Exact number of input frames [`Resampler::process`] will consume to
    /// produce `out_frames` frames at `step` input frames per output frame.
    pub fn input_needed(&self, out_frames: usize, step: f64) -> usize {
        if out_frames == 0 {
            return 0;
        }
        ((self.phase + (out_frames as u64 - 1) * Self::step_fixed(step)) >> 32) as usize
    }

    #[inline]
    fn push_frame(&mut self, frame: &[f32]) {
        for (ch, &x) in frame.iter().enumerate() {
            let base = ch * 2 * TAPS;
            self.history[base + self.history_pos] = x;
            self.history[base + self.history_pos + TAPS] = x;
        }
        self.history_pos += 1;
        if self.history_pos == TAPS {
            self.history_pos = 0;
        }
    }

    /// Fills `out` (interleaved) from the input, which is given as two
    /// consecutive interleaved slices (as a ring buffer hands them out).
    ///
    /// `step` is the number of input frames to advance per output frame;
    /// pass [`Resampler::nominal_step`] scaled by the drift correction.
    /// If the input is shorter than [`Resampler::input_needed`], the missing
    /// frames are taken as silence. Returns the number of input frames
    /// consumed.
    pub fn process(&mut self, in_a: &[f32], in_b: &[f32], out: &mut [f32], step: f64) -> usize {
        let ch = self.channels;
        let step = Self::step_fixed(step);
        let frames_a = in_a.len() / ch;
        let frames_in = frames_a + in_b.len() / ch;
        let silence = [0.0f32; crate::MAX_CHANNELS];
        let mut consumed = 0usize;

        for frame_out in out.chunks_exact_mut(ch) {
            while self.phase >= ONE {
                if consumed < frames_a {
                    self.push_frame(&in_a[consumed * ch..(consumed + 1) * ch]);
                } else if consumed < frames_in {
                    let i = consumed - frames_a;
                    self.push_frame(&in_b[i * ch..(i + 1) * ch]);
                } else {
                    self.push_frame(&silence[..ch.min(crate::MAX_CHANNELS)]);
                }
                consumed += 1;
                self.phase -= ONE;
            }

            let frac = self.phase as u32;
            if frac == 0 && self.transparent_at_zero {
                for (c, o) in frame_out.iter_mut().enumerate() {
                    *o = self.history[c * 2 * TAPS + self.history_pos + TAPS / 2 - 1];
                }
            } else {
                let scaled = frac as u64 * PHASES as u64;
                let row = (scaled >> 32) as usize;
                let blend = (scaled as u32) as f32 / ONE as f32;
                let k0 = &self.table[row * TAPS..(row + 1) * TAPS];
                let k1 = &self.table[(row + 1) * TAPS..(row + 2) * TAPS];
                for (c, o) in frame_out.iter_mut().enumerate() {
                    let base = c * 2 * TAPS + self.history_pos;
                    let window = &self.history[base..base + TAPS];
                    let mut acc0 = 0.0f32;
                    let mut acc1 = 0.0f32;
                    for j in 0..TAPS {
                        acc0 += window[j] * k0[j];
                        acc1 += window[j] * k1[j];
                    }
                    *o = acc0 + (acc1 - acc0) * blend;
                }
            }
            self.phase += step;
        }
        consumed.min(frames_in)
    }

    /// Clears the history. The next output starts from silence.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.history_pos = 0;
        self.phase = (TAPS as u64 / 2 + 1) * ONE;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::sine;

    /// Signal-to-error ratio in dB of `signal` against the best-fitting sine
    /// of frequency `freq` (cycles per sample).
    fn sine_snr_db(signal: &[f32], freq: f64) -> (f64, f64) {
        let (mut ss, mut cc, mut sc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (n, &x) in signal.iter().enumerate() {
            let a = 2.0 * std::f64::consts::PI * freq * n as f64;
            let (s, c) = a.sin_cos();
            ss += s * s;
            cc += c * c;
            sc += s * c;
            xs += x as f64 * s;
            xc += x as f64 * c;
        }
        let det = ss * cc - sc * sc;
        let a = (xs * cc - xc * sc) / det;
        let b = (xc * ss - xs * sc) / det;
        let mut err = 0.0;
        let mut pow = 0.0;
        for (n, &x) in signal.iter().enumerate() {
            let ang = 2.0 * std::f64::consts::PI * freq * n as f64;
            let fit = a * ang.sin() + b * ang.cos();
            err += (x as f64 - fit).powi(2);
            pow += fit * fit;
        }
        (10.0 * (pow / err.max(1e-30)).log10(), (a * a + b * b).sqrt())
    }

    fn resample(input: &[f32], channels: usize, in_rate: f64, out_rate: f64, step_scale: f64) -> Vec<f32> {
        let mut r = Resampler::new(channels, in_rate, out_rate);
        let step = r.nominal_step() * step_scale;
        let mut out = Vec::new();
        let mut pos = 0;
        let mut block = vec![0.0f32; 480 * channels];
        loop {
            let need = r.input_needed(480, step);
            if pos + need * channels > input.len() {
                break;
            }
            let used = r.process(&input[pos..pos + need * channels], &[], &mut block, step);
            assert_eq!(used, need);
            pos += need * channels;
            out.extend_from_slice(&block);
        }
        out
    }

    #[test]
    fn no_drift_is_a_bit_exact_delay() {
        let input = sine(1000.0, 0.5, 48_000.0, 4800, 2);
        let out = resample(&input, 2, 48_000.0, 48_000.0, 1.0);
        // The delay is on the input side: the resampler reads ahead by
        // `latency_frames`, the samples themselves come out unchanged.
        assert!(out.len() >= 2 * 4000);
        assert!(out[..] == input[..out.len()]);
    }

    #[test]
    fn drift_correction_is_clean() {
        // Half a percent fast and slow, low and high frequency.
        for scale in [1.005, 0.995, 1.0001] {
            for freq in [1000.0f32, 10_000.0, 15_000.0] {
                let input = sine(freq, 0.5, 48_000.0, 48_000, 1);
                let out = resample(&input, 1, 48_000.0, 48_000.0, scale);
                let (snr, amp) = sine_snr_db(&out[2000..], freq as f64 / 48_000.0 * scale);
                assert!(snr > 75.0, "scale {scale} freq {freq}: SNR {snr:.1} dB");
                assert!((amp - 0.5).abs() < 0.005, "amplitude {amp}");
            }
        }
    }

    #[test]
    fn converts_between_standard_rates() {
        for (inr, outr) in [(44_100.0, 48_000.0), (48_000.0, 44_100.0), (96_000.0, 48_000.0)] {
            let input = sine(1000.0, 0.5, inr as f32, inr as usize, 1);
            let out = resample(&input, 1, inr, outr, 1.0);
            let expected_len = input.len() as f64 * outr / inr;
            assert!((out.len() as f64 - expected_len).abs() < 600.0);
            let (snr, amp) = sine_snr_db(&out[2000..], 1000.0 / outr);
            assert!(snr > 70.0, "{inr}->{outr}: SNR {snr:.1} dB");
            assert!((amp - 0.5).abs() < 0.005);
        }
    }

    #[test]
    fn downsampling_removes_what_would_alias() {
        // 23 kHz does not fit into 44.1 kHz audio.
        let input = sine(23_000.0, 0.5, 48_000.0, 48_000, 1);
        let out = resample(&input, 1, 48_000.0, 44_100.0, 1.0);
        let peak = out[2000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 0.05, "alias level {peak}");
    }

    #[test]
    fn input_needed_is_exact_for_any_step() {
        let mut r = Resampler::new(2, 48_000.0, 48_000.0);
        let input = vec![0.1f32; 2 * 20_000];
        let mut out = vec![0.0f32; 2 * 331];
        let mut pos = 0;
        for i in 0..40 {
            let step = 1.0 + (i as f64 - 20.0) * 0.0007;
            let need = r.input_needed(331, step);
            let used = r.process(&input[pos..pos + need * 2], &[], &mut out, step);
            assert_eq!(used, need);
            pos += need * 2;
        }
        assert_eq!(r.input_needed(0, 1.0), 0);
    }

    #[test]
    fn split_input_equals_contiguous_input() {
        let input = sine(3000.0, 0.5, 48_000.0, 2000, 2);
        let mut a = Resampler::new(2, 48_000.0, 48_000.0);
        let mut b = a.clone();
        let step = 1.003;
        let need = a.input_needed(900, step);
        let mut out_a = vec![0.0f32; 1800];
        let mut out_b = vec![0.0f32; 1800];
        a.process(&input[..need * 2], &[], &mut out_a, step);
        b.process(&input[..2 * 333], &input[2 * 333..need * 2], &mut out_b, step);
        assert!(out_a == out_b);
    }

    #[test]
    fn missing_input_becomes_silence() {
        let mut r = Resampler::new(1, 48_000.0, 48_000.0);
        let mut out = vec![1.0f32; 480];
        let used = r.process(&[0.5; 100], &[], &mut out, 1.0);
        assert_eq!(used, 100);
        assert!(out[200..].iter().all(|&v| v == 0.0));
        r.reset();
        let mut out = vec![1.0f32; 16];
        r.process(&[], &[], &mut out, 1.0);
        assert!(out.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn dc_gain_is_unity_at_every_phase() {
        let input = vec![0.25f32; 20_000];
        let out = resample(&input, 1, 48_000.0, 48_000.0, 1.00037);
        for &v in &out[100..] {
            assert!((v - 0.25).abs() < 1e-5, "{v}");
        }
    }
}
