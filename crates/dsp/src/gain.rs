//! A gain that glides instead of jumping.

/// A gain that moves to its target over a few milliseconds instead of
/// jumping, so volume changes do not click.
#[derive(Clone, Copy, Debug)]
pub struct SmoothGain {
    current: f32,
    coef: f32,
}

impl SmoothGain {
    /// Starts at unity gain, gliding with a 10 ms time constant at
    /// `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            current: 1.0,
            coef: crate::smoothing_coef(0.01, sample_rate),
        }
    }

    /// Multiplies an interleaved block by the gain while gliding to `target`.
    #[inline]
    pub fn apply(&mut self, buf: &mut [f32], channels: usize, target: f32) {
        if (self.current - target).abs() < 1e-5 {
            self.current = target;
            if target != 1.0 {
                for s in buf {
                    *s *= target;
                }
            }
            return;
        }
        for frame in buf.chunks_exact_mut(channels.max(1)) {
            self.current += (target - self.current) * self.coef;
            for s in frame {
                *s *= self.current;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glides_and_settles() {
        let mut g = SmoothGain::new(48_000.0);
        let mut buf = vec![1.0f32; 2 * 4800];
        g.apply(&mut buf, 2, 0.25);
        assert!(buf[0] > 0.9, "jumped: {}", buf[0]);
        for w in buf.chunks_exact(2).collect::<Vec<_>>().windows(2) {
            assert!((w[0][0] - w[1][0]).abs() < 0.01);
        }
        assert!((buf[buf.len() - 1] - 0.25).abs() < 0.01);
        let mut buf = vec![1.0f32; 2 * 4800];
        g.apply(&mut buf, 2, 0.25);
        g.apply(&mut buf, 2, 0.25);
        assert!((buf[buf.len() - 1] - 0.0625).abs() < 1e-3);
    }
}
