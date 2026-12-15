//! Dialogue enhancement.
//!
//! While someone speaks, the range that carries most of what makes speech
//! intelligible (consonants, around 1 to 4 kHz) is raised in the part of the
//! mix where dialogue sits, and the rest of the mix is lowered a little:
//!
//! * **stereo**: dialogue is mixed to the centre, so the boost goes to the
//!   mid signal `(L + R) / 2`; the side signal `(L - R) / 2`, which holds
//!   most of the music, ambience and reverb, is lowered by half the boost;
//! * **5.1 and 7.1**: the boost goes to the centre channel and the other
//!   channels (but not the LFE) are lowered by half of it;
//! * **mono** and other layouts: the speech range is raised in every
//!   channel.
//!
//! The change fades in and out with the speech detector's verdict, so music
//! and effects without speech are untouched. Filters are minimum phase:
//! no delay is added.

use crate::biquad::{band_pass, Coefs, State};
use crate::{db_to_lin, smoothing_coef, Params, MAX_CHANNELS};

/// Centre of the raised range, Hz. With `Q` the band reaches from about
/// 1.2 to 4 kHz at half its height.
const CENTRE_HZ: f64 = 2200.0;
const Q: f64 = 0.7;
/// How quickly the enhancement comes in when speech starts, seconds.
const ATTACK_S: f32 = 0.06;
/// How slowly it goes when speech ends, seconds.
const RELEASE_S: f32 = 0.4;
/// The gains are recomputed every this many frames and ramped in between.
const CONTROL_PERIOD: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    Stereo,
    /// 5.1 or 7.1 in the usual (WAVE) order: the centre is channel 2, the
    /// LFE channel 3.
    Surround,
    /// Mono or anything else: every channel on its own.
    PerChannel,
}

/// Raises dialogue while speech is detected.
#[derive(Clone, Debug)]
pub struct DialogueEnhancer {
    channels: usize,
    layout: Layout,
    band: Coefs,
    state: [State; MAX_CHANNELS],
    boost_db: f32,
    /// 0 (no speech) to 1 (speech), smoothed.
    envelope: f32,
    attack: f32,
    release: f32,
    until_control: usize,
    /// Current and per-frame change of the band gain (added band-pass
    /// output) and of the gain of everything that is not dialogue.
    band_gain: f32,
    band_step: f32,
    rest_gain: f32,
    rest_step: f32,
}

impl DialogueEnhancer {
    /// Creates the enhancer, switched off until [`Self::set_params`].
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let channels = channels.clamp(1, MAX_CHANNELS);
        let layout = match channels {
            2 => Layout::Stereo,
            6 | 8 => Layout::Surround,
            _ => Layout::PerChannel,
        };
        let control_rate = sample_rate / CONTROL_PERIOD as f32;
        Self {
            channels,
            layout,
            band: band_pass(sample_rate as f64, CENTRE_HZ, Q),
            state: [State::default(); MAX_CHANNELS],
            boost_db: 0.0,
            envelope: 0.0,
            attack: smoothing_coef(ATTACK_S, control_rate),
            release: smoothing_coef(RELEASE_S, control_rate),
            until_control: 0,
            band_gain: 0.0,
            band_step: 0.0,
            rest_gain: 1.0,
            rest_step: 0.0,
        }
    }

    /// Takes over the dialogue boost.
    pub fn set_params(&mut self, p: &Params) {
        self.boost_db = p.dialogue_boost_db;
    }

    /// How much the speech range is raised right now, dB.
    pub fn boost_db(&self) -> f32 {
        self.boost_db * self.envelope
    }

    fn control_tick(&mut self, speaking: bool) {
        let target = if speaking { 1.0 } else { 0.0 };
        let coef = if target > self.envelope {
            self.attack
        } else {
            self.release
        };
        self.envelope += coef * (target - self.envelope);
        if self.envelope < 1e-4 && !speaking {
            self.envelope = 0.0;
            if self.band_gain.abs() < 1e-4 {
                // Faded out: land exactly on "no change", so the signal
                // passes untouched again.
                self.band_gain = 0.0;
                self.band_step = 0.0;
                self.rest_gain = 1.0;
                self.rest_step = 0.0;
                return;
            }
        }
        let boost = self.boost_db * self.envelope;
        let band = db_to_lin(boost) - 1.0;
        let rest = db_to_lin(-0.5 * boost);
        self.band_step = (band - self.band_gain) / CONTROL_PERIOD as f32;
        self.rest_step = (rest - self.rest_gain) / CONTROL_PERIOD as f32;
    }

    /// Processes an interleaved block in place. `speaking` is the speech
    /// detector's verdict for this block.
    pub fn process(&mut self, buf: &mut [f32], speaking: bool) {
        for frame in buf.chunks_exact_mut(self.channels) {
            if self.until_control == 0 {
                self.control_tick(speaking);
                self.until_control = CONTROL_PERIOD;
            }
            self.until_control -= 1;
            self.band_gain += self.band_step;
            self.rest_gain += self.rest_step;
            let (band, rest) = (self.band_gain, self.rest_gain);
            let active = band > 1e-6 || self.band_step != 0.0;

            match self.layout {
                Layout::Stereo => {
                    let mid = 0.5 * (frame[0] + frame[1]);
                    let emphasis = self.state[0].tick(&self.band, mid as f64) as f32;
                    if active {
                        let side = 0.5 * (frame[0] - frame[1]) * rest;
                        let mid = mid + band * emphasis;
                        frame[0] = mid + side;
                        frame[1] = mid - side;
                    }
                }
                Layout::Surround => {
                    let emphasis = self.state[0].tick(&self.band, frame[2] as f64) as f32;
                    if active {
                        for (i, s) in frame.iter_mut().enumerate() {
                            match i {
                                2 => *s += band * emphasis,
                                3 => {}
                                _ => *s *= rest,
                            }
                        }
                    }
                }
                Layout::PerChannel => {
                    for (s, st) in frame.iter_mut().zip(&mut self.state) {
                        let emphasis = st.tick(&self.band, *s as f64) as f32;
                        if active {
                            *s += band * emphasis;
                        }
                    }
                }
            }
        }
        if !self.band_gain.is_finite() || !self.rest_gain.is_finite() {
            self.reset();
        }
        for s in self.state.iter_mut().take(self.channels) {
            s.flush_denormals();
        }
    }

    /// Forgets the filter history and fades out instantly.
    pub fn reset(&mut self) {
        for s in self.state.iter_mut() {
            s.reset();
        }
        self.envelope = 0.0;
        self.until_control = 0;
        self.band_gain = 0.0;
        self.band_step = 0.0;
        self.rest_gain = 1.0;
        self.rest_step = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::sine;

    const SR: f32 = 48_000.0;

    fn enhancer(channels: usize, boost: f32) -> DialogueEnhancer {
        let mut d = DialogueEnhancer::new(SR, channels);
        d.set_params(&Params {
            dialogue_boost_db: boost,
            ..Params::default()
        });
        d
    }

    /// Steady-state peak of each channel after one second.
    fn peaks(d: &mut DialogueEnhancer, buf: &mut [f32], channels: usize, speaking: bool) -> Vec<f32> {
        for block in buf.chunks_mut(480 * channels) {
            d.process(block, speaking);
        }
        let tail = &buf[buf.len() / 2..];
        (0..channels)
            .map(|c| {
                tail.iter()
                    .skip(c)
                    .step_by(channels)
                    .fold(0.0f32, |m, v| m.max(v.abs()))
            })
            .collect()
    }

    #[test]
    fn raises_the_centre_speech_range_while_someone_speaks() {
        let mut d = enhancer(2, 6.0);
        // A centred 2.2 kHz tone: all mid, right in the band.
        let mut centred = sine(2200.0, 0.1, SR, 48_000, 2);
        let p = peaks(&mut d, &mut centred, 2, true);
        assert!((p[0] / 0.1 - db_to_lin(6.0)).abs() < 0.05, "{p:?}");
        // The same tone hard left is half side, which goes down 3 dB.
        let mut d = enhancer(2, 6.0);
        let mut left: Vec<f32> = sine(2200.0, 0.1, SR, 48_000, 2)
            .chunks(2)
            .flat_map(|f| [f[0], 0.0])
            .collect();
        let p = peaks(&mut d, &mut left, 2, true);
        let mid = 0.05 * db_to_lin(6.0);
        let side = 0.05 * db_to_lin(-3.0);
        assert!((p[0] - (mid + side)).abs() < 0.005, "{p:?}");
        assert!((p[1] - (mid - side)).abs() < 0.005, "{p:?}");
        // Bass is not in the band.
        let mut d = enhancer(2, 6.0);
        let mut bass = sine(150.0, 0.1, SR, 48_000, 2);
        let p = peaks(&mut d, &mut bass, 2, true);
        assert!((p[0] / 0.1 - 1.0).abs() < 0.1, "{p:?}");
    }

    #[test]
    fn leaves_everything_alone_without_speech_or_boost() {
        for (boost, speaking) in [(6.0, false), (0.0, true)] {
            let mut d = enhancer(2, boost);
            let input: Vec<f32> = sine(2200.0, 0.1, SR, 48_000, 2)
                .chunks(2)
                .flat_map(|f| [f[0], -0.3 * f[1]])
                .collect();
            let mut out = input.clone();
            peaks(&mut d, &mut out, 2, speaking);
            assert_eq!(out, input, "boost {boost}, speaking {speaking}");
        }
    }

    #[test]
    fn fades_in_and_out() {
        let mut d = enhancer(2, 6.0);
        let mut tone = sine(2200.0, 0.1, SR, 4_800, 2);
        d.process(&mut tone, true);
        let early = d.boost_db();
        assert!(early > 3.0 && early < 6.0, "{early}");
        let mut tone = sine(2200.0, 0.1, SR, 48_000, 2);
        d.process(&mut tone, true);
        assert!((d.boost_db() - 6.0).abs() < 0.01);
        let mut tone = sine(2200.0, 0.1, SR, 9_600, 2);
        d.process(&mut tone, false);
        let after = d.boost_db();
        assert!(after > 1.0 && after < 4.0, "{after}");
        let mut tone = sine(2200.0, 0.1, SR, 192_000, 2);
        d.process(&mut tone, false);
        assert_eq!(d.boost_db(), 0.0);
    }

    #[test]
    fn surround_raises_the_centre_and_lowers_the_rest() {
        let mut d = enhancer(6, 6.0);
        let mut six = sine(2200.0, 0.1, SR, 48_000, 6);
        let p = peaks(&mut d, &mut six, 6, true);
        assert!((p[2] / 0.1 - db_to_lin(6.0)).abs() < 0.05, "{p:?}");
        assert!((p[3] - 0.1).abs() < 1e-4, "the LFE is left alone: {p:?}");
        for c in [0, 1, 4, 5] {
            assert!((p[c] / 0.1 - db_to_lin(-3.0)).abs() < 0.01, "{p:?}");
        }
    }

    #[test]
    fn mono_raises_the_band() {
        let mut d = enhancer(1, 6.0);
        let mut tone = sine(2200.0, 0.1, SR, 48_000, 1);
        let p = peaks(&mut d, &mut tone, 1, true);
        assert!((p[0] / 0.1 - db_to_lin(6.0)).abs() < 0.05, "{p:?}");
    }
}
