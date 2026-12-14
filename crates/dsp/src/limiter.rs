//! Look-ahead brick-wall limiter.

use crate::{db_to_lin, smoothing_coef, Params, MAX_LOOKAHEAD_MS};

/// Moving average over a fixed number of samples.
#[derive(Clone, Debug)]
struct BoxFilter {
    ring: Vec<f32>,
    len: usize,
    pos: usize,
    sum: f64,
}

impl BoxFilter {
    fn new(capacity: usize) -> Self {
        Self {
            ring: vec![1.0; capacity.max(1)],
            len: 0,
            pos: 0,
            sum: 0.0,
        }
    }

    /// Sets the window length (0 = pass through) and refills with unity gain.
    fn configure(&mut self, len: usize) {
        self.len = len.min(self.ring.len());
        self.pos = 0;
        self.ring.fill(1.0);
        self.sum = self.len as f64;
    }

    #[inline(always)]
    fn tick(&mut self, x: f32) -> f32 {
        if self.len == 0 {
            return x;
        }
        self.sum += x as f64 - self.ring[self.pos] as f64;
        self.ring[self.pos] = x;
        self.pos += 1;
        if self.pos == self.len {
            self.pos = 0;
        }
        (self.sum / self.len as f64) as f32
    }
}

/// Minimum over a sliding window, amortised O(1) per sample (monotonic queue).
#[derive(Clone, Debug)]
struct SlidingMin {
    values: Vec<f32>,
    stamps: Vec<u64>,
    head: usize,
    len: usize,
    /// Window length minus one: how far back the minimum reaches.
    reach: u64,
    now: u64,
}

impl SlidingMin {
    fn new(max_reach: usize) -> Self {
        let cap = max_reach + 2;
        Self {
            values: vec![1.0; cap],
            stamps: vec![0; cap],
            head: 0,
            len: 0,
            reach: 0,
            now: 0,
        }
    }

    fn configure(&mut self, reach: usize) {
        self.reach = reach.min(self.values.len() - 2) as u64;
        self.head = 0;
        self.len = 0;
        self.now = 0;
    }

    #[inline(always)]
    fn tick(&mut self, x: f32) -> f32 {
        let cap = self.values.len();
        // Drop everything at the back that the new value makes irrelevant.
        while self.len > 0 {
            let back = (self.head + self.len - 1) % cap;
            if self.values[back] >= x {
                self.len -= 1;
            } else {
                break;
            }
        }
        let slot = (self.head + self.len) % cap;
        self.values[slot] = x;
        self.stamps[slot] = self.now;
        self.len += 1;
        // Drop what has left the window at the front.
        while self.stamps[self.head] + self.reach < self.now {
            self.head = (self.head + 1) % cap;
            self.len -= 1;
        }
        self.now += 1;
        self.values[self.head]
    }
}

/// Brick-wall peak limiter.
///
/// The signal is delayed by the look-ahead time. Meanwhile the limiter works
/// out the gain each sample will need, holds the lowest value across the
/// look-ahead window and smooths it, so the gain has already glided down when
/// a peak leaves the delay line. The output never exceeds the ceiling: that
/// is guaranteed by construction (see the comments in [`Limiter::process`]),
/// not by clipping.
///
/// With zero look-ahead it degenerates to an instantaneous-attack limiter:
/// still safe, but less transparent.
#[derive(Clone, Debug)]
pub struct Limiter {
    channels: usize,
    sample_rate: f32,
    max_delay: usize,

    delay: usize,
    ring: Vec<f32>,
    write: usize,

    min: SlidingMin,
    box1: BoxFilter,
    box2: BoxFilter,
    env: f32,
    release_coef: f32,
    ceiling: f32,

    lookahead_ms: f32,
    min_gain: f32,
}

impl Limiter {
    /// Creates a limiter with default settings. Allocates for the longest
    /// supported look-ahead so that later changes need no allocation.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let channels = channels.max(1);
        let max_delay = (MAX_LOOKAHEAD_MS / 1000.0 * sample_rate).ceil() as usize;
        let mut l = Self {
            channels,
            sample_rate,
            max_delay,
            delay: 0,
            ring: vec![0.0; (max_delay + 1) * channels],
            write: 0,
            min: SlidingMin::new(max_delay),
            box1: BoxFilter::new(max_delay),
            box2: BoxFilter::new(max_delay),
            env: 1.0,
            release_coef: 1.0,
            ceiling: 1.0,
            lookahead_ms: -1.0,
            min_gain: 1.0,
        };
        l.set_params(&Params::default());
        l
    }

    /// Takes over the limiter-related settings.
    ///
    /// Changing the look-ahead clears the delay line (a few milliseconds of
    /// audio are dropped); the other settings change seamlessly.
    pub fn set_params(&mut self, p: &Params) {
        self.ceiling = db_to_lin(p.ceiling_db.min(0.0));
        self.release_coef = smoothing_coef(p.limiter_release_ms / 1000.0, self.sample_rate);
        if p.lookahead_ms != self.lookahead_ms {
            self.lookahead_ms = p.lookahead_ms;
            let delay = (p.lookahead_ms.max(0.0) / 1000.0 * self.sample_rate).round() as usize;
            self.delay = delay.min(self.max_delay);
            self.reset();
        }
    }

    /// Delay through the limiter in frames.
    pub fn latency_frames(&self) -> usize {
        self.delay
    }

    /// Limits an interleaved block in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        let ch = self.channels;
        let ring_frames = self.max_delay + 1;
        let mut min_gain = 1.0f32;

        for frame in buf.chunks_exact_mut(ch) {
            // Gain this frame needs to stay under the ceiling.
            let mut peak = 0.0f32;
            for s in frame.iter() {
                peak = peak.max(s.abs());
            }
            let need = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };

            // Lowest gain needed by any frame in the delay line plus this
            // one. With delay D this covers frames n-D ..= n.
            let held = self.min.tick(need);

            // Instant attack, exponential release. `env` never exceeds `held`.
            if held < self.env {
                self.env = held;
            } else {
                self.env += (held - self.env) * self.release_coef;
                if self.env > 0.999_999 {
                    self.env = 1.0;
                }
            }

            // Smooth over D samples in total. Every value averaged here is at
            // most the gain needed by frame n-D, which is the one leaving the
            // delay line now, so the average is too: the peak is caught
            // exactly, without overshoot, and the gain moves without steps.
            let gain = self.box2.tick(self.box1.tick(self.env));
            min_gain = min_gain.min(gain);

            // Swap the current frame into the delay line, the delayed one out.
            let w = self.write * ch;
            let r = ((self.write + ring_frames - self.delay) % ring_frames) * ch;
            for (c, s) in frame.iter_mut().enumerate() {
                self.ring[w + c] = *s;
                // The clamp only matters for rounding in the last bit.
                *s = (self.ring[r + c] * gain).clamp(-self.ceiling, self.ceiling);
            }
            self.write += 1;
            if self.write == ring_frames {
                self.write = 0;
            }
        }
        self.min_gain = min_gain;
    }

    /// Lowest gain applied during the last block, linear (≤ 1).
    pub fn min_gain(&self) -> f32 {
        self.min_gain
    }

    /// Clears the delay line and all gain history.
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write = 0;
        self.min.configure(self.delay);
        // Two cascaded averages give an S-shaped gain glide instead of a
        // straight ramp; their lengths add up to the delay.
        let first = self.delay.div_ceil(2);
        self.box1.configure(first);
        self.box2.configure(self.delay - first);
        self.env = 1.0;
        self.min_gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{peak, sine, Noise};

    const SR: f32 = 48_000.0;

    fn limiter(lookahead_ms: f32, ceiling_db: f32, channels: usize) -> Limiter {
        let mut l = Limiter::new(SR, channels);
        l.set_params(&Params {
            lookahead_ms,
            ceiling_db,
            ..Params::default()
        });
        l
    }

    #[test]
    fn sliding_min_matches_brute_force() {
        let mut noise = Noise(7);
        for reach in [0usize, 1, 2, 7, 64] {
            let mut m = SlidingMin::new(64);
            m.configure(reach);
            let xs: Vec<f32> = (0..2000).map(|_| noise.next()).collect();
            for (n, &x) in xs.iter().enumerate() {
                let lo = n.saturating_sub(reach);
                let expect = xs[lo..=n].iter().copied().fold(f32::MAX, f32::min);
                assert_eq!(m.tick(x), expect, "reach {reach} n {n}");
            }
        }
    }

    #[test]
    fn box_filter_averages() {
        let mut b = BoxFilter::new(8);
        b.configure(4);
        let out: Vec<f32> = [0.0, 0.0, 0.0, 0.0, 1.0].iter().map(|&x| b.tick(x)).collect();
        assert_eq!(out, vec![0.75, 0.5, 0.25, 0.0, 0.25]);
        b.configure(0);
        assert_eq!(b.tick(0.3), 0.3);
    }

    #[test]
    fn quiet_signal_is_only_delayed() {
        let mut l = limiter(1.5, -1.0, 2);
        let d = l.latency_frames();
        assert_eq!(d, 72);
        let input = sine(440.0, 0.5, SR, 4800, 2);
        let mut out = input.clone();
        l.process(&mut out);
        assert!(out[..d * 2].iter().all(|&v| v == 0.0));
        assert_eq!(&out[d * 2..], &input[..input.len() - d * 2]);
        assert_eq!(l.min_gain(), 1.0);
    }

    #[test]
    fn never_exceeds_the_ceiling() {
        // Hostile material: loud noise, full-scale steps, single-sample
        // spikes, at several look-ahead settings including none.
        for lookahead in [0.0f32, 0.02, 0.5, 1.5, 5.0, 10.0] {
            for ceiling_db in [-1.0f32, -6.0, 0.0] {
                let ceiling = db_to_lin(ceiling_db);
                let mut l = limiter(lookahead, ceiling_db, 2);
                let mut noise = Noise(42);
                let mut buf: Vec<f32> = (0..96_000)
                    .map(|n| {
                        let burst = if (n / 4000) % 2 == 0 { 8.0 } else { 0.3 };
                        let spike = if n % 7919 == 0 { 30.0 } else { 0.0 };
                        noise.next() * burst + spike
                    })
                    .collect();
                // Odd block sizes on purpose.
                for chunk in buf.chunks_mut(2 * 61) {
                    l.process(chunk);
                }
                let p = peak(&buf);
                assert!(
                    p <= ceiling * 1.000_001,
                    "lookahead {lookahead} ceiling {ceiling_db}: peak {p}"
                );
            }
        }
    }

    #[test]
    fn loud_sine_is_held_at_the_ceiling() {
        let mut l = limiter(1.5, -1.0, 1);
        let mut buf = sine(997.0, 2.0, SR, 48_000, 1);
        l.process(&mut buf);
        let p = peak(&buf[24_000..]);
        let ceiling = db_to_lin(-1.0);
        assert!(p <= ceiling * 1.000_001);
        assert!(p > ceiling * 0.98, "limited too much: {p}");
    }

    #[test]
    fn gain_glides_down_before_the_peak() {
        // Silence, then one huge sample. The gain must already be falling in
        // the frames before the spike comes out, and move without steps.
        let mut l = limiter(1.5, 0.0, 1);
        let d = l.latency_frames();
        let mut buf = vec![0.25f32; 40_000];
        buf[1000] = 4.0;
        l.process(&mut buf);
        let gain: Vec<f32> = buf
            .iter()
            .enumerate()
            .map(|(n, &v)| if n == 1000 + d { v / 4.0 } else { v / 0.25 })
            .collect();
        assert!((gain[1000 + d] - 0.25).abs() < 1e-4, "{}", gain[1000 + d]);
        assert!((gain[1000 + d - d / 2] - 1.0).abs() > 0.1, "no pre-attack");
        assert!((gain[1000 - 1] - 1.0).abs() < 1e-6, "acted too early");
        for w in gain[d..].windows(2) {
            assert!((w[1] - w[0]).abs() < 0.03, "gain step {} -> {}", w[0], w[1]);
        }
        // And it recovers.
        assert!((gain[39_999] - 1.0).abs() < 1e-3);
    }

    #[test]
    fn channels_are_linked() {
        let mut l = limiter(1.5, 0.0, 2);
        let mut buf = Vec::new();
        for n in 0..9600 {
            let v = (2.0 * std::f32::consts::PI * 500.0 * n as f32 / SR).sin();
            buf.push(3.0 * v);
            buf.push(0.3 * v);
        }
        l.process(&mut buf);
        for f in buf.chunks_exact(2).skip(200) {
            if f[1].abs() > 1e-3 {
                assert!((f[0] / f[1] - 10.0).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn changing_lookahead_keeps_working() {
        let mut l = limiter(5.0, -1.0, 2);
        let mut noise = Noise(3);
        let mut buf: Vec<f32> = (0..9600).map(|_| noise.next() * 4.0).collect();
        l.process(&mut buf);
        l.set_params(&Params {
            lookahead_ms: 0.5,
            ..Params::default()
        });
        assert_eq!(l.latency_frames(), 24);
        let mut buf: Vec<f32> = (0..9600).map(|_| noise.next() * 4.0).collect();
        l.process(&mut buf);
        assert!(peak(&buf) <= db_to_lin(-1.0) * 1.000_001);
    }
}
