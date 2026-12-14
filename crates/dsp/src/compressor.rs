//! Fast feed-forward compressor.

use crate::{db_to_lin, smoothing_coef, Params};

/// Integration time of the level detector, seconds. Long enough to follow
/// level rather than waveform, short enough not to delay the attack.
const DETECTOR_TIME_S: f32 = 0.005;

/// Downward compressor with a soft knee.
///
/// The level detector looks at the summed power of all channels and one gain
/// is applied to all of them, so the stereo image does not shift. It follows
/// the classic log-domain design (Giannoulis, Massberg & Reiss, 2012): level
/// in dB → static curve → attack/release smoothing of the gain.
#[derive(Clone, Debug)]
pub struct Compressor {
    channels: usize,
    sample_rate: f32,

    det_coef: f32,
    power: f32,
    env_db: f32,
    min_env_db: f32,

    threshold_db: f32,
    slope: f32,
    knee_db: f32,
    /// Detector power below which the static curve yields no reduction.
    idle_power: f32,
    attack_coef: f32,
    release_coef: f32,
}

impl Compressor {
    /// Creates a compressor with default settings.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let mut c = Self {
            channels: channels.max(1),
            sample_rate,
            det_coef: smoothing_coef(DETECTOR_TIME_S, sample_rate),
            power: 0.0,
            env_db: 0.0,
            min_env_db: 0.0,
            threshold_db: 0.0,
            slope: 0.0,
            knee_db: 0.0,
            idle_power: 0.0,
            attack_coef: 1.0,
            release_coef: 1.0,
        };
        c.set_params(&Params::default());
        c
    }

    /// Takes over the compressor-related settings.
    pub fn set_params(&mut self, p: &Params) {
        self.threshold_db = p.target_lufs + p.comp_threshold_db;
        self.slope = 1.0 / p.comp_ratio.max(1.0) - 1.0;
        self.knee_db = p.comp_knee_db.max(0.0);
        let idle_db = self.threshold_db - self.knee_db / 2.0;
        self.idle_power = 10f32.powf(idle_db / 10.0);
        self.attack_coef = smoothing_coef(p.comp_attack_ms / 1000.0, self.sample_rate);
        self.release_coef = smoothing_coef(p.comp_release_ms / 1000.0, self.sample_rate);
    }

    /// Gain in dB (zero or negative) the static curve asks for at a level.
    #[inline]
    fn curve(&self, level_db: f32) -> f32 {
        let over = level_db - self.threshold_db;
        if 2.0 * over >= self.knee_db {
            self.slope * over
        } else if 2.0 * over > -self.knee_db {
            let x = over + self.knee_db / 2.0;
            self.slope * x * x / (2.0 * self.knee_db)
        } else {
            0.0
        }
    }

    /// Compresses an interleaved block in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        let mut min_env = 0.0f32;
        for frame in buf.chunks_exact_mut(self.channels) {
            let mut p = 0.0f32;
            for s in frame.iter() {
                p += s * s;
            }
            self.power += self.det_coef * (p - self.power);

            // Most of the time the signal is below the knee; skip the
            // logarithm then.
            let wanted = if self.power > self.idle_power {
                self.curve(10.0 * self.power.log10())
            } else {
                0.0
            };
            let coef = if wanted < self.env_db {
                self.attack_coef
            } else {
                self.release_coef
            };
            self.env_db += (wanted - self.env_db) * coef;

            if self.env_db < -1e-4 {
                let g = db_to_lin(self.env_db);
                for s in frame {
                    *s *= g;
                }
                min_env = min_env.min(self.env_db);
            } else if wanted == 0.0 {
                // Fully released: snap to zero so the envelope does not decay
                // into denormals.
                self.env_db = 0.0;
            }
        }
        if self.power < 1e-30 {
            self.power = 0.0;
        }
        self.min_env_db = min_env;
    }

    /// Strongest gain reduction during the last block, in dB (≤ 0).
    pub fn gain_reduction_db(&self) -> f32 {
        self.min_env_db
    }

    /// Forgets all history.
    pub fn reset(&mut self) {
        self.power = 0.0;
        self.env_db = 0.0;
        self.min_env_db = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lin_to_db;
    use crate::test_util::sine;

    const SR: f32 = 48_000.0;

    fn params(ratio: f32, knee: f32) -> Params {
        Params {
            target_lufs: -20.0,
            comp_threshold_db: 0.0, // threshold at -20 dB summed power
            comp_ratio: ratio,
            comp_knee_db: knee,
            comp_attack_ms: 5.0,
            comp_release_ms: 100.0,
            ..Params::default()
        }
    }

    /// Steady-state output level (dB, summed power) for a stereo sine whose
    /// summed power is `level_db`.
    fn steady_state(c: &mut Compressor, level_db: f32) -> f32 {
        // Summed power of a stereo sine with amplitude a is a^2.
        let amp = db_to_lin(level_db);
        let mut s = sine(997.0, amp, SR, 96_000, 2);
        c.process(&mut s);
        let tail = &s[s.len() - 9600..];
        let power: f32 = tail.iter().map(|v| v * v).sum::<f32>() / (tail.len() / 2) as f32;
        10.0 * power.log10()
    }

    #[test]
    fn below_threshold_is_untouched() {
        let mut c = Compressor::new(SR, 2);
        c.set_params(&params(4.0, 6.0));
        let input = sine(997.0, db_to_lin(-40.0), SR, 48_000, 2);
        let mut out = input.clone();
        c.process(&mut out);
        assert_eq!(input, out);
        assert_eq!(c.gain_reduction_db(), 0.0);
    }

    #[test]
    fn static_curve_follows_the_ratio() {
        for ratio in [2.0f32, 4.0, 10.0] {
            let mut c = Compressor::new(SR, 2);
            c.set_params(&params(ratio, 0.0));
            // 12 dB over the threshold comes out 12/ratio over.
            let out = steady_state(&mut c, -8.0);
            let expected = -20.0 + 12.0 / ratio;
            assert!((out - expected).abs() < 0.4, "ratio {ratio}: {out} vs {expected}");
        }
    }

    #[test]
    fn ratio_one_is_transparent() {
        let mut c = Compressor::new(SR, 2);
        c.set_params(&params(1.0, 6.0));
        let input = sine(997.0, 0.9, SR, 48_000, 2);
        let mut out = input.clone();
        c.process(&mut out);
        assert_eq!(input, out);
    }

    #[test]
    fn soft_knee_is_continuous_and_gentler() {
        let mut c = Compressor::new(SR, 2);
        c.set_params(&params(4.0, 12.0));
        // Curve is continuous at both knee edges and monotonic.
        let mut prev = 0.0;
        let mut level = -40.0;
        while level < 0.0 {
            let g = c.curve(level);
            assert!(g <= prev + 1e-6, "not monotonic at {level}");
            assert!((g - prev).abs() < 0.2, "jump at {level}");
            prev = g;
            level += 0.1;
        }
        // At the threshold a soft knee already compresses a little…
        assert!(c.curve(-20.0) < -0.5);
        // …and above the knee it equals the hard-knee line.
        assert!((c.curve(-8.0) - (0.25 - 1.0) * 12.0).abs() < 1e-4);
    }

    #[test]
    fn attack_and_release_timing() {
        let mut c = Compressor::new(SR, 1);
        c.set_params(&params(4.0, 0.0));
        // Loud burst: after 5 attack time constants the reduction is in.
        let mut burst = sine(997.0, 1.0, SR, (SR * 0.05) as usize, 1);
        c.process(&mut burst);
        // Mono full-scale sine: power 0.5 = -3 dB, 17 dB over, wants -12.75.
        assert!((c.env_db - -12.75).abs() < 1.5, "{}", c.env_db);
        // Then silence: reduction decays with the release constant.
        let mut quiet = vec![0.0f32; (SR * 0.1) as usize];
        c.process(&mut quiet);
        let remaining = c.env_db / -12.75;
        assert!((remaining - (-1.0f32).exp()).abs() < 0.15, "{remaining}");
        let mut quiet = vec![0.0f32; (SR * 3.0) as usize];
        c.process(&mut quiet);
        assert_eq!(c.env_db, 0.0);
    }

    #[test]
    fn channels_share_one_gain() {
        let mut c = Compressor::new(SR, 2);
        c.set_params(&params(4.0, 6.0));
        // Loud left, quiet right: the ratio between them must survive.
        let mut buf = Vec::new();
        for n in 0..48_000 {
            let v = (2.0 * std::f32::consts::PI * 997.0 * n as f32 / SR).sin();
            buf.push(0.9 * v);
            buf.push(0.09 * v);
        }
        c.process(&mut buf);
        assert!(c.gain_reduction_db() < -3.0);
        for f in buf.chunks_exact(2).skip(1000) {
            if f[0].abs() > 0.01 {
                assert!((lin_to_db(f[0].abs()) - lin_to_db(f[1].abs()) - 20.0).abs() < 0.01);
            }
        }
    }
}
