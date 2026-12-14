//! Loudness measurement after ITU-R BS.1770 / EBU R 128.
//!
//! [`KWeighting`] is the real-time building block used by the leveler and the
//! meters. [`analyze`] is an offline measurement of a whole recording
//! (integrated loudness and loudness range) used by the command line tool and
//! by tests to quantify what the processor does.

use crate::biquad::{k_weighting, Coefs, State};
use crate::MAX_CHANNELS;

/// Offset that makes a full-scale 997 Hz sine in one channel read -3.01 LUFS.
const LUFS_OFFSET: f64 = -0.691;

/// Converts K-weighted mean-square power to LUFS.
#[inline]
pub fn power_to_lufs(power: f64) -> f64 {
    if power > 1e-20 {
        LUFS_OFFSET + 10.0 * power.log10()
    } else {
        -200.0
    }
}

/// Converts LUFS to K-weighted mean-square power.
#[inline]
pub fn lufs_to_power(lufs: f64) -> f64 {
    10f64.powf((lufs - LUFS_OFFSET) / 10.0)
}

/// BS.1770 channel weight for a channel index in the usual
/// (WAVE / SMPTE) channel order.
///
/// Surround channels count 1.5 dB more, the LFE channel is left out. Layouts
/// other than 5.1 and 7.1 are treated as all-front.
pub fn channel_weight(index: usize, channels: usize) -> f64 {
    match (channels, index) {
        (6, 3) | (8, 3) => 0.0,
        (6, 4) | (6, 5) => 1.41,
        (8, 4..=7) => 1.41,
        _ => 1.0,
    }
}

/// K-weighting filter bank for one interleaved stream.
#[derive(Clone, Debug)]
pub struct KWeighting {
    coefs: [Coefs; 2],
    state: [[State; 2]; MAX_CHANNELS],
    weights: [f64; MAX_CHANNELS],
    channels: usize,
}

impl KWeighting {
    /// Creates the filter bank. `channels` is clamped to [`MAX_CHANNELS`].
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let channels = channels.clamp(1, MAX_CHANNELS);
        let mut weights = [0.0; MAX_CHANNELS];
        for (i, w) in weights.iter_mut().enumerate().take(channels) {
            *w = channel_weight(i, channels);
        }
        Self {
            coefs: k_weighting(sample_rate as f64),
            state: [[State::default(); 2]; MAX_CHANNELS],
            weights,
            channels,
        }
    }

    /// Filters one frame and returns its weighted power summed over channels.
    #[inline]
    pub fn frame_power(&mut self, frame: &[f32]) -> f64 {
        let mut sum = 0.0;
        for (ch, &x) in frame.iter().enumerate().take(self.channels) {
            let s = &mut self.state[ch];
            let shelved = s[0].tick(&self.coefs[0], x as f64);
            let y = s[1].tick(&self.coefs[1], shelved);
            sum += self.weights[ch] * y * y;
        }
        sum
    }

    /// Call once per block; see [`State::flush_denormals`].
    #[inline]
    pub(crate) fn flush_denormals(&mut self) {
        for s in self.state.iter_mut().take(self.channels) {
            s[0].flush_denormals();
            s[1].flush_denormals();
        }
    }

    /// Clears the filter history.
    pub fn reset(&mut self) {
        for s in self.state.iter_mut() {
            s[0].reset();
            s[1].reset();
        }
    }
}

/// Result of [`analyze`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    /// Gated programme loudness in LUFS (BS.1770-4).
    pub integrated_lufs: f64,
    /// Loudness range in LU (EBU Tech 3342): the spread between the quiet and
    /// the loud parts of the programme. This is the number the processor is
    /// meant to shrink.
    pub range_lu: f64,
    /// Highest momentary (400 ms) loudness in LUFS.
    pub max_momentary_lufs: f64,
    /// Highest absolute sample value, linear.
    pub sample_peak: f32,
}

/// Measures a complete interleaved recording.
pub fn analyze(samples: &[f32], channels: usize, sample_rate: f32) -> Report {
    let channels = channels.clamp(1, MAX_CHANNELS);
    let frames = samples.len() / channels;
    let hop = (sample_rate as f64 * 0.1).round() as usize; // 100 ms
    let mut kw = KWeighting::new(sample_rate, channels);

    // Energy of consecutive 100 ms slices; gating blocks are sums of these.
    let mut slices: Vec<f64> = Vec::with_capacity(frames / hop.max(1) + 1);
    let mut acc = 0.0;
    let mut count = 0usize;
    let mut sample_peak = 0.0f32;
    for frame in samples.chunks_exact(channels) {
        for &v in frame {
            sample_peak = sample_peak.max(v.abs());
        }
        acc += kw.frame_power(frame);
        count += 1;
        if count == hop {
            slices.push(acc / hop as f64);
            acc = 0.0;
            count = 0;
        }
    }

    let window_powers = |len: usize| -> Vec<f64> {
        if slices.len() < len {
            return Vec::new();
        }
        (0..=slices.len() - len)
            .map(|i| slices[i..i + len].iter().sum::<f64>() / len as f64)
            .collect()
    };

    // Integrated loudness: 400 ms blocks, absolute gate at -70 LUFS, then a
    // relative gate 10 LU below the level of what survived.
    let momentary = window_powers(4);
    let abs_gate = lufs_to_power(-70.0);
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let above_abs: Vec<f64> = momentary.iter().copied().filter(|&p| p > abs_gate).collect();
    let integrated_lufs = if above_abs.is_empty() {
        -200.0
    } else {
        let rel_gate = mean(&above_abs) * 0.1;
        let gated: Vec<f64> = above_abs.iter().copied().filter(|&p| p > rel_gate).collect();
        if gated.is_empty() {
            -200.0
        } else {
            power_to_lufs(mean(&gated))
        }
    };

    // Loudness range: 3 s blocks, relative gate 20 LU down, spread between
    // the 10th and 95th percentile.
    let short_term = window_powers(30);
    let st_abs: Vec<f64> = short_term.iter().copied().filter(|&p| p > abs_gate).collect();
    let range_lu = if st_abs.is_empty() {
        0.0
    } else {
        let rel_gate = mean(&st_abs) * 0.01;
        let mut gated: Vec<f64> = st_abs
            .iter()
            .copied()
            .filter(|&p| p > rel_gate)
            .map(power_to_lufs)
            .collect();
        if gated.len() < 2 {
            0.0
        } else {
            gated.sort_by(|a, b| a.total_cmp(b));
            let pct = |p: f64| gated[((gated.len() - 1) as f64 * p).round() as usize];
            pct(0.95) - pct(0.10)
        }
    };

    let max_momentary_lufs = momentary
        .iter()
        .copied()
        .fold(0.0f64, f64::max);

    Report {
        integrated_lufs,
        range_lu,
        max_momentary_lufs: power_to_lufs(max_momentary_lufs),
        sample_peak,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::sine;

    #[test]
    fn full_scale_997hz_mono_reads_minus_3_lufs() {
        // The calibration point given in BS.1770.
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let s = sine(997.0, 1.0, rate, (rate * 5.0) as usize, 1);
            let r = analyze(&s, 1, rate);
            assert!(
                (r.integrated_lufs - -3.01).abs() < 0.05,
                "{rate}: {}",
                r.integrated_lufs
            );
        }
    }

    #[test]
    fn stereo_is_3_db_louder_than_mono() {
        let mono = analyze(&sine(997.0, 0.1, 48_000.0, 240_000, 1), 1, 48_000.0);
        let stereo = analyze(&sine(997.0, 0.1, 48_000.0, 240_000, 2), 2, 48_000.0);
        assert!((stereo.integrated_lufs - mono.integrated_lufs - 3.01).abs() < 0.05);
    }

    #[test]
    fn low_frequencies_are_weighted_down() {
        let mid = analyze(&sine(1000.0, 0.1, 48_000.0, 240_000, 1), 1, 48_000.0);
        let low = analyze(&sine(40.0, 0.1, 48_000.0, 240_000, 1), 1, 48_000.0);
        assert!(low.integrated_lufs < mid.integrated_lufs - 5.0);
    }

    #[test]
    fn range_of_two_level_programme() {
        // 20 s at -30 dBFS followed by 20 s at -10 dBFS: about 20 LU of range.
        let mut s = sine(997.0, 0.0316, 48_000.0, 960_000, 2);
        s.extend(sine(997.0, 0.316, 48_000.0, 960_000, 2));
        let r = analyze(&s, 2, 48_000.0);
        assert!((r.range_lu - 20.0).abs() < 1.0, "{}", r.range_lu);
    }

    #[test]
    fn silence_is_handled() {
        let r = analyze(&vec![0.0; 96_000], 2, 48_000.0);
        assert_eq!(r.integrated_lufs, -200.0);
        assert_eq!(r.range_lu, 0.0);
        let r = analyze(&[], 2, 48_000.0);
        assert_eq!(r.integrated_lufs, -200.0);
    }

    #[test]
    fn surround_weights() {
        assert_eq!(channel_weight(3, 6), 0.0);
        assert_eq!(channel_weight(4, 6), 1.41);
        assert_eq!(channel_weight(0, 6), 1.0);
        assert_eq!(channel_weight(3, 2), 1.0);
        assert_eq!(channel_weight(7, 8), 1.41);
    }
}
