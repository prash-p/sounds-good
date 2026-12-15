//! Real-time dynamics processing for *Sounds Good*.
//!
//! The crate turns programme material with a wide dynamic range (films, TV)
//! into something you can listen to at one volume setting, with dialogue
//! you can follow. A [`SpeechDetector`] listens for speech throughout; the
//! audio passes through a [`DialogueEnhancer`] and then three gain stages,
//! each working at a different time scale:
//!
//! 1. [`Leveler`] – a slow, loudness-driven gain rider. It measures perceived
//!    loudness (ITU-R BS.1770 K-weighting) and moves the level towards a
//!    target over hundreds of milliseconds to seconds. This is what lifts
//!    quiet dialogue and pulls down loud scenes. Steered by the speech
//!    detector, it holds dialogue at the target and leaves music and effects
//!    between the lines where the mix put them relative to it.
//! 2. [`Compressor`] – a fast compressor that catches what the leveler is too
//!    slow for: the first moments of a sudden loud passage.
//! 3. [`Limiter`] – a look-ahead brick-wall limiter that guarantees the output
//!    never exceeds the ceiling, whatever the earlier stages did.
//!
//! [`Processor`] wires them together and is what applications use.
//!
//! # Real-time safety
//!
//! Everything that runs per audio block ([`Processor::process`] and what it
//! calls) is free of allocation, locks and system calls. Memory is allocated
//! in the constructors only.
//!
//! # Latency
//!
//! The only latency is the limiter's look-ahead ([`Params::lookahead_ms`],
//! 1.5 ms by default, 0 allowed). It is constant, including while bypassed.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod biquad;
mod compressor;
mod dialogue;
mod gain;
mod leveler;
mod limiter;
pub mod loudness;
mod params;
mod processor;
pub mod resampler;
mod speech;
pub mod surround;

pub use compressor::Compressor;
pub use dialogue::DialogueEnhancer;
pub use gain::SmoothGain;
pub use leveler::Leveler;
pub use limiter::Limiter;
pub use params::{Params, Preset};
pub use processor::{Meters, Processor};
pub use speech::SpeechDetector;

/// Longest look-ahead the limiter supports, in milliseconds.
pub const MAX_LOOKAHEAD_MS: f32 = 10.0;

/// Largest channel count the processor accepts.
pub const MAX_CHANNELS: usize = 16;

/// Converts decibels to a linear amplitude factor.
#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    // 10^(db/20) == e^(db * ln(10)/20)
    (db * 0.115_129_255).exp()
}

/// Converts a linear amplitude factor to decibels. Values at or below zero
/// map to -200 dB rather than negative infinity.
#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    if lin > 1e-10 {
        20.0 * lin.log10()
    } else {
        -200.0
    }
}

/// One-pole smoothing coefficient for a time constant in seconds at the given
/// update rate: `y += coef * (x - y)` reaches 63 % of a step after `seconds`.
#[inline]
pub(crate) fn smoothing_coef(seconds: f32, rate: f32) -> f32 {
    if seconds <= 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (seconds * rate)).exp()
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    /// Deterministic white noise in [-1, 1] (xorshift), so tests are repeatable.
    pub struct Noise(pub u64);

    impl Noise {
        pub fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 40) as f32 / (1u64 << 23) as f32) - 1.0
        }
    }

    /// Interleaved sine, identical in every channel.
    pub fn sine(freq: f32, amp: f32, rate: f32, frames: usize, channels: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * channels);
        for n in 0..frames {
            let v = amp * (2.0 * std::f64::consts::PI * freq as f64 * n as f64 / rate as f64).sin() as f32;
            for _ in 0..channels {
                out.push(v);
            }
        }
        out
    }

    pub fn peak(buf: &[f32]) -> f32 {
        buf.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    #[test]
    fn db_conversions_round_trip() {
        for db in [-60.0f32, -20.0, -6.0, 0.0, 6.0, 24.0] {
            let back = super::lin_to_db(super::db_to_lin(db));
            assert!((back - db).abs() < 1e-3, "{db} -> {back}");
        }
        assert!((super::db_to_lin(-6.0206) - 0.5).abs() < 1e-4);
        assert_eq!(super::lin_to_db(0.0), -200.0);
    }
}
