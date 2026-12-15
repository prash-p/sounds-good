//! Speech detection: is someone talking right now?
//!
//! [`SpeechDetector`] listens to the programme and says, every 32 ms,
//! whether it contains speech. The leveler uses that to keep dialogue at
//! the target and to leave music and effects at their mixed level relative
//! to it; dialogue enhancement uses it to act only while someone speaks.
//!
//! The detector adds no delay to the audio: it only looks at it. Its answer
//! comes about 30 to 60 ms after the sound, which is far quicker than any
//! gain that it steers is allowed to move.

mod silero;

use crate::resampler::Resampler;
use crate::MAX_CHANNELS;
use silero::{Silero, CHUNK};

/// Rate the network works at.
const RATE: f64 = 16_000.0;
/// Seconds of audio per network run.
const CHUNK_S: f32 = CHUNK as f32 / RATE as f32;
/// Probability from which a chunk counts as speech…
const ON: f32 = 0.5;
/// …and below which, once speech has started, it counts as not speech.
/// The gap between the two keeps the answer from flickering.
const OFF: f32 = 0.35;
/// Chunks in a row that must count as speech before speech starts (64 ms):
/// a single shout in a soundtrack is not dialogue.
const START_CHUNKS: u32 = 2;
/// How long speech must be absent before it counts as over, seconds.
/// Bridges the pauses between words and sentences.
const HANGOVER_S: f32 = 0.3;

/// Real-time speech detector for interleaved audio at any sample rate.
///
/// Feed it every block with [`SpeechDetector::process`]; it does not change
/// the audio. Allocates only in the constructor.
pub struct SpeechDetector {
    channels: usize,
    /// How much each channel contributes to the mono signal analysed.
    weights: [f32; MAX_CHANNELS],
    resampler: Resampler,
    step: f64,
    /// Mono input waiting for the resampler.
    pending: [f32; 32],
    pending_len: usize,
    chunk: [f32; CHUNK],
    chunk_len: usize,
    model: Silero,

    probability: f32,
    speaking: bool,
    /// Chunks in a row at or above `ON` (before speech starts) or below
    /// `OFF` (while it lasts).
    run: u32,
    hangover_chunks: u32,
    chunks_since_speech: u32,
    /// Verdicts given so far (wrapping).
    verdicts: u32,
}

impl std::fmt::Debug for SpeechDetector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpeechDetector")
            .field("channels", &self.channels)
            .field("probability", &self.probability)
            .field("speaking", &self.speaking)
            .finish_non_exhaustive()
    }
}

impl Clone for SpeechDetector {
    /// A detector for the same format that starts from scratch: the
    /// network's state is not copied.
    fn clone(&self) -> Self {
        let rate = self.step * RATE;
        Self::new(rate as f32, self.channels)
    }
}

impl SpeechDetector {
    /// Creates a detector for `channels` interleaved channels at
    /// `sample_rate`. Dialogue lives in the front channels: of 5.1 and 7.1
    /// input only the front left, right and centre are listened to.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let channels = channels.clamp(1, MAX_CHANNELS);
        let mut weights = [0.0; MAX_CHANNELS];
        match channels {
            6 | 8 => weights[..3].copy_from_slice(&[0.5, 0.5, 1.0]),
            n => weights[..n].fill(1.0 / n as f32),
        }
        let step = sample_rate as f64 / RATE;
        Self {
            channels,
            weights,
            resampler: Resampler::new(1, sample_rate as f64, RATE),
            step,
            pending: [0.0; 32],
            pending_len: 0,
            chunk: [0.0; CHUNK],
            chunk_len: 0,
            model: Silero::new(),
            probability: 0.0,
            speaking: false,
            run: 0,
            hangover_chunks: (HANGOVER_S / CHUNK_S).round() as u32,
            chunks_since_speech: u32::MAX,
            verdicts: 0,
        }
    }

    /// How many more input frames until the next verdict: the verdict
    /// changes once the last of them has been analysed. The processor cuts
    /// its blocks there, so that what it does does not depend on how the
    /// audio was divided into blocks.
    pub fn frames_until_verdict(&self) -> usize {
        let outputs = CHUNK - self.chunk_len;
        let total = self.resampler.input_needed(outputs, self.step);
        total.saturating_sub(self.pending_len).max(1)
    }

    /// Analyses an interleaved block. Non-finite samples count as silence.
    pub fn process(&mut self, buf: &[f32]) {
        for frame in buf.chunks_exact(self.channels) {
            let mut x = 0.0;
            for (s, w) in frame.iter().zip(&self.weights) {
                if s.is_finite() {
                    x += s * w;
                }
            }
            self.push(x);
        }
    }

    fn push(&mut self, x: f32) {
        self.pending[self.pending_len] = x;
        self.pending_len += 1;
        loop {
            let need = self.resampler.input_needed(1, self.step);
            if need > self.pending_len {
                break;
            }
            let mut out = [0.0f32];
            let used = self.resampler.process(&self.pending[..need], &[], &mut out, self.step);
            self.pending.copy_within(used..self.pending_len, 0);
            self.pending_len -= used;
            self.chunk[self.chunk_len] = out[0];
            self.chunk_len += 1;
            if self.chunk_len == CHUNK {
                self.chunk_len = 0;
                let p = self.model.run(&self.chunk);
                self.decide(p);
            }
        }
    }

    fn decide(&mut self, p: f32) {
        self.verdicts = self.verdicts.wrapping_add(1);
        self.probability = p;
        if self.speaking {
            if p < OFF {
                self.run += 1;
                if self.run > self.hangover_chunks {
                    self.speaking = false;
                    self.run = 0;
                }
            } else {
                self.run = 0;
            }
        } else if p >= ON {
            self.run += 1;
            if self.run >= START_CHUNKS {
                self.speaking = true;
                self.run = 0;
            }
        } else {
            self.run = 0;
        }
        if self.speaking {
            self.chunks_since_speech = 0;
        } else {
            self.chunks_since_speech = self.chunks_since_speech.saturating_add(1);
        }
    }

    /// Whether someone is speaking: speech has been heard and has not been
    /// absent for longer than a pause between sentences.
    pub fn is_speech(&self) -> bool {
        self.speaking
    }

    /// The network's latest answer, 0 to 1.
    pub fn probability(&self) -> f32 {
        self.probability
    }

    /// Seconds since speech was last heard: 0 while it is, infinity if it
    /// never was.
    pub fn seconds_since_speech(&self) -> f32 {
        if self.chunks_since_speech == u32::MAX {
            f32::INFINITY
        } else {
            self.chunks_since_speech as f32 * CHUNK_S
        }
    }

    /// Forgets everything heard so far.
    pub fn reset(&mut self) {
        self.resampler.reset();
        self.pending_len = 0;
        self.chunk_len = 0;
        self.model.reset();
        self.probability = 0.0;
        self.speaking = false;
        self.run = 0;
        self.chunks_since_speech = u32::MAX;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_util::Noise;

    /// The speech fixture (a public-domain LibriVox reading), resampled to
    /// `rate` and given as stereo at `gain`.
    pub(crate) fn speech(rate: f32, gain: f32) -> Vec<f32> {
        let pcm: Vec<f32> = include_bytes!("fixture.pcm")
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        let mut r = Resampler::new(1, 16_000.0, rate as f64);
        let frames = (pcm.len() as f64 * rate as f64 / 16_000.0) as usize;
        let mut mono = vec![0.0; frames];
        r.process(&pcm, &[], &mut mono, 16_000.0 / rate as f64);
        mono.iter().flat_map(|&v| [v * gain, v * gain]).collect()
    }

    /// Something like music: a chord of harmonic tones with slow swells and
    /// a soft percussive tick, stereo.
    pub(crate) fn music(rate: f32, seconds: f32) -> Vec<f32> {
        let mut noise = Noise(7);
        let n = (rate * seconds) as usize;
        let mut out = Vec::with_capacity(2 * n);
        let chord = [130.81f32, 164.81, 196.0, 261.63];
        let tau = 2.0 * std::f32::consts::PI;
        for i in 0..n {
            let t = i as f32 / rate;
            let swell = 0.6 + 0.4 * (tau * 0.25 * t).sin();
            let mut v = 0.0;
            for (k, f) in chord.iter().enumerate() {
                for h in 1..6 {
                    v += (tau * f * h as f32 * t + k as f32).sin() / (h * h) as f32;
                }
            }
            let beat = (t * 2.0).fract();
            let tick = if beat < 0.02 {
                noise.next() * (1.0 - beat / 0.02)
            } else {
                0.0
            };
            let s = 0.05 * swell * v + 0.1 * tick;
            out.push(s);
            out.push(s * 0.9);
        }
        out
    }

    fn share_of_speech(d: &mut SpeechDetector, audio: &[f32], block: usize) -> f32 {
        let mut speech = 0;
        let mut blocks = 0;
        for b in audio.chunks(block * 2) {
            d.process(b);
            speech += d.is_speech() as usize;
            blocks += 1;
        }
        speech as f32 / blocks as f32
    }

    #[test]
    fn hears_speech_at_any_rate_and_level() {
        for (rate, gain) in [(48_000.0, 1.0), (44_100.0, 0.1), (96_000.0, 0.03), (16_000.0, 1.0)] {
            let mut d = SpeechDetector::new(rate, 2);
            let share = share_of_speech(&mut d, &speech(rate, gain), 256);
            // About two thirds of the reading is speech; the rest are pauses
            // (which the hangover partly bridges).
            assert!((0.5..0.9).contains(&share), "{rate} Hz, gain {gain}: {share}");
        }
    }

    #[test]
    fn music_noise_and_silence_are_not_speech() {
        let rate = 48_000.0;
        let mut d = SpeechDetector::new(rate, 2);
        assert_eq!(share_of_speech(&mut d, &music(rate, 6.0), 480), 0.0);
        let mut noise = Noise(3);
        let hiss: Vec<f32> = (0..2 * 48_000 * 4).map(|_| 0.05 * noise.next()).collect();
        assert_eq!(share_of_speech(&mut d, &hiss, 480), 0.0);
        assert_eq!(share_of_speech(&mut d, &vec![0.0; 2 * 48_000 * 2], 480), 0.0);
        assert!(d.seconds_since_speech().is_infinite());
    }

    #[test]
    fn speech_ends_after_the_hangover() {
        let rate = 48_000.0;
        let mut d = SpeechDetector::new(rate, 2);
        // Cut the reading in the middle of a sentence (2.56 s in)…
        let voice = speech(rate, 1.0);
        d.process(&voice[..2 * 122_880]);
        assert!(d.is_speech());
        assert_eq!(d.seconds_since_speech(), 0.0);
        // …and follow it with silence.
        let mut silent_for = 0.0;
        while d.is_speech() {
            d.process(&[0.0; 2 * 480]);
            silent_for += 0.01;
            assert!(silent_for < 1.0);
        }
        assert!(
            (0.25..0.5).contains(&silent_for),
            "speech lasted {silent_for} s into the silence"
        );
        d.process(&vec![0.0; 2 * 48_000]);
        assert!(
            (d.seconds_since_speech() - 1.0).abs() < 0.1,
            "{}",
            d.seconds_since_speech()
        );
        d.reset();
        assert!(d.seconds_since_speech().is_infinite());
    }

    #[test]
    fn verdicts_come_when_announced() {
        for rate in [48_000.0, 44_100.0, 8_000.0] {
            let mut d = SpeechDetector::new(rate, 1);
            let mut noise = Noise(5);
            for _ in 0..20 {
                let n = d.frames_until_verdict();
                let before = d.verdicts;
                let frames: Vec<f32> = (0..n).map(|_| noise.next()).collect();
                d.process(&frames[..n - 1]);
                assert_eq!(d.verdicts, before, "{rate}: verdict came early");
                d.process(&frames[n - 1..]);
                assert_eq!(d.verdicts, before + 1, "{rate}: verdict did not come");
            }
        }
    }

    #[test]
    fn surround_is_judged_by_the_front() {
        // Dialogue in the centre channel of 5.1, music everywhere else.
        let rate = 48_000.0;
        let voice = speech(rate, 1.0);
        let band = music(rate, voice.len() as f32 / 2.0 / rate);
        let mut six = Vec::with_capacity(voice.len() * 3);
        for (v, m) in voice.chunks_exact(2).zip(band.chunks_exact(2)) {
            six.extend_from_slice(&[m[0] * 0.3, m[1] * 0.3, v[0], 0.0, m[0], m[1]]);
        }
        let mut d = SpeechDetector::new(rate, 6);
        let mut speech = 0;
        for b in six.chunks(6 * 480) {
            d.process(b);
            speech += d.is_speech() as usize;
        }
        assert!(speech > 0);
    }
}
