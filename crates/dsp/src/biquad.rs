//! Second-order IIR filter sections.

/// Coefficients of a biquad, normalised so that `a0 == 1`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// State of one biquad (transposed direct form II).
///
/// Runs in `f64`: the K-weighting high-pass sits at 38 Hz, where single
/// precision state loses accuracy at high sample rates.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct State {
    z1: f64,
    z2: f64,
}

impl State {
    #[inline(always)]
    pub fn tick(&mut self, c: &Coefs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    /// Zeroes state that has decayed into the denormal range, where x86
    /// arithmetic becomes orders of magnitude slower.
    #[inline]
    pub fn flush_denormals(&mut self) {
        if self.z1.abs() < 1e-30 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < 1e-30 {
            self.z2 = 0.0;
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The two filters of ITU-R BS.1770 K-weighting, designed for any sample rate.
///
/// The standard only tabulates coefficients for 48 kHz. These are the
/// analogue prototypes behind that table, re-digitised with the bilinear
/// transform; at 48 kHz they reproduce the published numbers.
pub(crate) fn k_weighting(sample_rate: f64) -> [Coefs; 2] {
    // Stage 1: high shelf, +4 dB above ~1.7 kHz (models the head).
    let shelf = {
        let f0 = 1681.974450955533;
        let gain_db = 3.999843853973347;
        let q = 0.7071752369554196;
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let vh = 10f64.powf(gain_db / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        Coefs {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        }
    };
    // Stage 2: "RLB" high-pass at ~38 Hz.
    let highpass = {
        let f0 = 38.13547087602444;
        let q = 0.5003270373238773;
        let k = (std::f64::consts::PI * f0 / sample_rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Coefs {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
        }
    };
    [shelf, highpass]
}

/// Band-pass with 0 dB gain at its centre `f0` (Audio EQ Cookbook).
/// Adding a multiple `g` of its output to the input makes a peaking
/// equaliser of gain `1 + g` at `f0`.
pub(crate) fn band_pass(sample_rate: f64, f0: f64, q: f64) -> Coefs {
    let w0 = 2.0 * std::f64::consts::PI * f0.min(0.45 * sample_rate) / sample_rate;
    let alpha = w0.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    Coefs {
        b0: alpha / a0,
        b1: 0.0,
        b2: -alpha / a0,
        a1: -2.0 * w0.cos() / a0,
        a2: (1.0 - alpha) / a0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_pass_passes_its_centre_only() {
        let rate = 48_000.0;
        let c = band_pass(rate, 2000.0, 0.7);
        let gain = |f: f64| {
            let mut s = State::default();
            let mut peak = 0.0f64;
            for n in 0..48_000 {
                let y = s.tick(&c, (2.0 * std::f64::consts::PI * f * n as f64 / rate).sin());
                if n > 24_000 {
                    peak = peak.max(y.abs());
                }
            }
            peak
        };
        assert!((gain(2000.0) - 1.0).abs() < 0.01);
        assert!(gain(200.0) < 0.2);
        assert!(gain(15_000.0) < 0.3);
    }

    #[test]
    fn k_weighting_matches_bs1770_table_at_48k() {
        let [shelf, hp] = k_weighting(48_000.0);
        // ITU-R BS.1770-4, tables 1 and 2.
        assert!((shelf.b0 - 1.53512485958697).abs() < 1e-9);
        assert!((shelf.b1 - -2.69169618940638).abs() < 1e-9);
        assert!((shelf.b2 - 1.19839281085285).abs() < 1e-9);
        assert!((shelf.a1 - -1.69065929318241).abs() < 1e-9);
        assert!((shelf.a2 - 0.73248077421585).abs() < 1e-9);
        assert!((hp.a1 - -1.99004745483398).abs() < 1e-9);
        assert!((hp.a2 - 0.99007225036621).abs() < 1e-9);
    }

    #[test]
    fn denormal_flush_zeroes_tiny_state() {
        let c = k_weighting(48_000.0)[1];
        let mut s = State::default();
        s.tick(&c, 1e-300);
        s.flush_denormals();
        assert_eq!(s.z1, 0.0);
        assert_eq!(s.z2, 0.0);
    }
}
