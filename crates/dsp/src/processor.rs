//! The complete processing chain.

use crate::loudness::{power_to_lufs, KWeighting};
use crate::{
    lin_to_db, smoothing_coef, Compressor, DialogueEnhancer, Leveler, Limiter, Params, SpeechDetector, MAX_CHANNELS,
};

/// The chain works through its input in pieces of at most this many frames.
const MAX_BLOCK: usize = 256;

/// Length of the cross-fade when bypass is toggled, seconds.
const BYPASS_FADE_S: f32 = 0.03;

/// Fall time constant of peak and gain-reduction meters, seconds.
const METER_FALL_S: f32 = 0.25;

/// Integration time of the output loudness meter, seconds.
const METER_TIME_S: f32 = 0.4;

/// What the chain is doing right now, for display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meters {
    /// Momentary loudness before processing, LUFS.
    pub input_lufs: f32,
    /// Momentary loudness after processing, LUFS.
    pub output_lufs: f32,
    /// Peak level before processing, dBFS, with a short fall-back time.
    pub input_peak_db: f32,
    /// Peak level after processing, dBFS, with a short fall-back time.
    pub output_peak_db: f32,
    /// Gain applied by the leveler, dB. Positive = boosting quiet material.
    pub leveler_gain_db: f32,
    /// Gain reduction by the compressor, dB (≤ 0).
    pub compressor_gain_db: f32,
    /// Gain reduction by the limiter, dB (≤ 0).
    pub limiter_gain_db: f32,
    /// Whether someone is speaking.
    pub speech: bool,
    /// How much dialogue enhancement raises the speech range now, dB.
    pub dialogue_boost_db: f32,
}

impl Default for Meters {
    fn default() -> Self {
        Self {
            input_lufs: -200.0,
            output_lufs: -200.0,
            input_peak_db: -200.0,
            output_peak_db: -200.0,
            leveler_gain_db: 0.0,
            compressor_gain_db: 0.0,
            limiter_gain_db: 0.0,
            speech: false,
            dialogue_boost_db: 0.0,
        }
    }
}

/// Speech detector, dialogue enhancer → leveler → compressor → limiter, with
/// click-free bypass and metering.
///
/// Create one per audio stream, call [`Processor::process`] from the audio
/// callback, and [`Processor::set_params`] whenever settings change (it is
/// cheap and may be called from the audio thread).
#[derive(Clone, Debug)]
pub struct Processor {
    sample_rate: f32,
    channels: usize,
    params: Params,

    speech: SpeechDetector,
    dialogue: DialogueEnhancer,
    leveler: Leveler,
    compressor: Compressor,
    limiter: Limiter,

    /// Unprocessed copy of the input, delayed like the limiter delays the
    /// processed signal, so bypass is time-aligned.
    dry: Vec<f32>,
    dry_frames: usize,
    dry_write: usize,
    /// 1 = processed, 0 = bypassed; moves linearly between the two.
    mix: f32,
    mix_step: f32,

    out_kw: KWeighting,
    out_power: f64,
    out_coef: f64,
    in_peak: f32,
    out_peak: f32,
    comp_gr_db: f32,
    lim_gr_db: f32,
}

impl Processor {
    /// Creates a processor with the default (Movie) settings.
    ///
    /// # Panics
    ///
    /// If `channels` is zero or above [`MAX_CHANNELS`], or the sample rate is
    /// not positive.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        assert!(
            (1..=MAX_CHANNELS).contains(&channels),
            "unsupported channel count {channels}"
        );
        assert!(sample_rate > 0.0, "invalid sample rate {sample_rate}");
        let limiter = Limiter::new(sample_rate, channels);
        let max_delay = (crate::MAX_LOOKAHEAD_MS / 1000.0 * sample_rate).ceil() as usize;
        let dry_frames = max_delay + MAX_BLOCK;
        let mut p = Self {
            sample_rate,
            channels,
            params: Params::default(),
            speech: SpeechDetector::new(sample_rate, channels),
            dialogue: DialogueEnhancer::new(sample_rate, channels),
            leveler: Leveler::new(sample_rate, channels),
            compressor: Compressor::new(sample_rate, channels),
            limiter,
            dry: vec![0.0; dry_frames * channels],
            dry_frames,
            dry_write: 0,
            mix: 1.0,
            mix_step: 1.0 / (BYPASS_FADE_S * sample_rate),
            out_kw: KWeighting::new(sample_rate, channels),
            out_power: 0.0,
            out_coef: smoothing_coef(METER_TIME_S, sample_rate) as f64,
            in_peak: 0.0,
            out_peak: 0.0,
            comp_gr_db: 0.0,
            lim_gr_db: 0.0,
        };
        p.set_params(&Params::default());
        p
    }

    /// Sample rate this processor was built for.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Channel count this processor was built for.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Current settings (after sanitising).
    pub fn params(&self) -> &Params {
        &self.params
    }

    /// Applies new settings. Out-of-range values are clamped.
    pub fn set_params(&mut self, params: &Params) {
        let p = params.sanitized();
        if p.lookahead_ms != self.params.lookahead_ms {
            // The limiter clears its delay line; keep the dry path in step.
            self.dry.fill(0.0);
        }
        self.dialogue.set_params(&p);
        self.leveler.set_params(&p);
        self.compressor.set_params(&p);
        self.limiter.set_params(&p);
        self.params = p;
    }

    /// Delay from input to output in frames. Constant between calls to
    /// [`Processor::set_params`] that change the look-ahead.
    pub fn latency_frames(&self) -> usize {
        self.limiter.latency_frames()
    }

    /// Processes interleaved audio in place.
    ///
    /// `buf.len()` should be a multiple of the channel count; a trailing
    /// partial frame is left untouched. Non-finite samples are treated as
    /// silence so that one bad sample cannot poison the filters.
    pub fn process(&mut self, buf: &mut [f32]) {
        let whole = buf.len() - buf.len() % self.channels;
        for block in buf[..whole].chunks_mut(MAX_BLOCK * self.channels) {
            self.process_block(block);
        }
    }

    fn process_block(&mut self, block: &mut [f32]) {
        let ch = self.channels;
        let frames = block.len() / ch;

        // Input: sanitise, meter, keep a dry copy.
        let mut in_peak = 0.0f32;
        for s in block.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
            in_peak = in_peak.max(s.abs());
        }
        let first = self.dry_write;
        for frame in block.chunks_exact(ch) {
            let w = self.dry_write * ch;
            self.dry[w..w + ch].copy_from_slice(frame);
            self.dry_write += 1;
            if self.dry_write == self.dry_frames {
                self.dry_write = 0;
            }
        }

        // The chain runs even while bypassed. That keeps its state current,
        // so switching it back in is seamless.
        //
        // The speech detector's verdict steers the enhancer and the leveler.
        // It changes after the frame that completes one of its analysis
        // chunks, so the block is cut there: the result is then the same
        // however the audio arrives in blocks.
        let mut rest = &mut block[..];
        while !rest.is_empty() {
            let n = self.speech.frames_until_verdict().min(rest.len() / ch);
            let (part, tail) = rest.split_at_mut(n * ch);
            let speaking = self.speech.is_speech();
            let since = self.speech.seconds_since_speech();
            self.speech.process(part);
            self.dialogue.process(part, speaking);
            self.leveler.set_speech(speaking, since);
            self.leveler.process(part);
            rest = tail;
        }
        self.compressor.process(block);
        self.limiter.process(block);

        // Bypass cross-fade against the delayed dry signal.
        let target = if self.params.enabled { 1.0 } else { 0.0 };
        if self.mix != target || target == 0.0 {
            let delay = self.limiter.latency_frames();
            let mut r = (first + self.dry_frames - delay) % self.dry_frames;
            for frame in block.chunks_exact_mut(ch) {
                if self.mix < target {
                    self.mix = (self.mix + self.mix_step).min(1.0);
                } else if self.mix > target {
                    self.mix = (self.mix - self.mix_step).max(0.0);
                }
                let dry = &self.dry[r * ch..r * ch + ch];
                for (s, d) in frame.iter_mut().zip(dry) {
                    *s = d + (*s - d) * self.mix;
                }
                r += 1;
                if r == self.dry_frames {
                    r = 0;
                }
            }
        }

        // Output meters.
        let mut out_peak = 0.0f32;
        for frame in block.chunks_exact(ch) {
            for s in frame {
                out_peak = out_peak.max(s.abs());
            }
            let p = self.out_kw.frame_power(frame) + 1e-18;
            self.out_power += self.out_coef * (p - self.out_power);
        }
        self.out_kw.flush_denormals();

        let fall = (-(frames as f32) / (METER_FALL_S * self.sample_rate)).exp();
        self.in_peak = in_peak.max(self.in_peak * fall);
        self.out_peak = out_peak.max(self.out_peak * fall);
        let active = self.mix > 0.0;
        let comp = if active {
            self.compressor.gain_reduction_db()
        } else {
            0.0
        };
        let lim = if active {
            lin_to_db(self.limiter.min_gain())
        } else {
            0.0
        };
        // Fall back towards zero, and land on it exactly.
        let settle = |held: f32, now: f32| {
            let v = now.min(held * fall);
            if v > -0.01 {
                0.0
            } else {
                v
            }
        };
        self.comp_gr_db = settle(self.comp_gr_db, comp);
        self.lim_gr_db = settle(self.lim_gr_db, lim);
    }

    /// Current meter readings.
    pub fn meters(&self) -> Meters {
        Meters {
            input_lufs: self.leveler.input_lufs(),
            output_lufs: power_to_lufs(self.out_power) as f32,
            input_peak_db: lin_to_db(self.in_peak),
            output_peak_db: lin_to_db(self.out_peak),
            leveler_gain_db: if self.mix > 0.0 { self.leveler.gain_db() } else { 0.0 },
            compressor_gain_db: self.comp_gr_db,
            limiter_gain_db: self.lim_gr_db,
            speech: self.speech.is_speech(),
            dialogue_boost_db: if self.mix > 0.0 { self.dialogue.boost_db() } else { 0.0 },
        }
    }

    /// Clears all audio history (delay lines, detectors, gains). Settings
    /// are kept.
    pub fn reset(&mut self) {
        self.speech.reset();
        self.dialogue.reset();
        self.leveler.reset();
        self.compressor.reset();
        self.limiter.reset();
        self.dry.fill(0.0);
        self.dry_write = 0;
        self.mix = if self.params.enabled { 1.0 } else { 0.0 };
        self.out_kw.reset();
        self.out_power = 0.0;
        self.in_peak = 0.0;
        self.out_peak = 0.0;
        self.comp_gr_db = 0.0;
        self.lim_gr_db = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loudness::analyze;
    use crate::test_util::{peak, sine, Noise};
    use crate::{db_to_lin, Preset};

    const SR: f32 = 48_000.0;

    /// A crude film soundtrack: speech-like bursts at a low level, then a
    /// loud broadband "action" passage, repeated.
    fn film(seconds_each: f32, repeats: usize) -> Vec<f32> {
        let mut noise = Noise(99);
        let mut out = Vec::new();
        let n = (SR * seconds_each) as usize;
        for _ in 0..repeats {
            // Dialogue: 4 Hz syllable rhythm, some 18 LU below the action.
            for i in 0..n {
                let t = i as f32 / SR;
                let syllable = (0.5 + 0.5 * (2.0 * std::f32::consts::PI * 4.0 * t).sin()).powi(2);
                let voice = (2.0 * std::f32::consts::PI * 220.0 * t).sin()
                    + 0.5 * (2.0 * std::f32::consts::PI * 880.0 * t).sin();
                let v = 0.05 * syllable * voice + 0.0005 * noise.next();
                out.push(v);
                out.push(v);
            }
            // Action: near full scale noise plus bass.
            for i in 0..n {
                let t = i as f32 / SR;
                let v = 0.25 * noise.next() + 0.3 * (2.0 * std::f32::consts::PI * 55.0 * t).sin();
                out.push(v);
                out.push(v * 0.9);
            }
        }
        out
    }

    #[test]
    fn dynamic_range_shrinks_with_every_preset() {
        let input = film(8.0, 3);
        let before = analyze(&input, 2, SR);
        assert!(before.range_lu > 15.0, "test signal too tame: {}", before.range_lu);

        let mut last_range = before.range_lu;
        // Leveling is meant to leave scenes alone; see the next test.
        for preset in [Preset::Gentle, Preset::Movie, Preset::Night] {
            let mut p = Processor::new(SR, 2);
            p.set_params(&Params::preset(preset));
            let mut out = input.clone();
            for chunk in out.chunks_mut(2 * 480) {
                p.process(chunk);
            }
            // Skip the first pass while the leveler settles.
            let settled = &out[out.len() / 3..];
            let after = analyze(settled, 2, SR);
            assert!(
                after.range_lu < last_range - 1.0,
                "{}: range {} not below {}",
                preset.name(),
                after.range_lu,
                last_range
            );
            assert!(after.sample_peak <= db_to_lin(-1.0) * 1.000_001);
            println!(
                "{:>6}: {:.1} LU -> {:.1} LU",
                preset.name(),
                before.range_lu,
                after.range_lu
            );
            last_range = after.range_lu;
        }
        // Night mode leaves only a few LU.
        assert!(last_range < 6.0, "night range {last_range}");
    }

    /// `seconds` of noise whose level alternates every second between
    /// `amp` and 8 dB below it, like the phrases of a song or a scene.
    fn programme(amp: f32, seconds: usize, noise: &mut Noise) -> Vec<f32> {
        let mut out = Vec::with_capacity(seconds * 96_000);
        for s in 0..seconds {
            let a = if s % 2 == 0 { amp } else { amp * db_to_lin(-8.0) };
            for _ in 0..48_000 {
                let v = a * noise.next();
                out.extend_from_slice(&[v, v]);
            }
        }
        out
    }

    /// Mean momentary loudness of the louder and of the quieter seconds.
    fn phrase_levels(audio: &[f32]) -> (f64, f64) {
        let (mut loud, mut soft) = (Vec::new(), Vec::new());
        for (i, second) in audio.chunks(96_000).enumerate() {
            let l = analyze(second, 2, SR).integrated_lufs;
            if i % 2 == 0 {
                loud.push(l)
            } else {
                soft.push(l)
            }
        }
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        (mean(&loud), mean(&soft))
    }

    #[test]
    fn leveling_evens_out_programmes_but_not_phrases() {
        // A quiet video, then an advert 12 dB louder.
        let mut noise = Noise(11);
        let mut input = programme(0.05, 40, &mut noise);
        input.extend(programme(0.2, 40, &mut noise));
        let mut out = input.clone();
        let mut p = Processor::new(SR, 2);
        p.set_params(&Params::preset(Preset::Leveling));
        for chunk in out.chunks_mut(2 * 480) {
            p.process(chunk);
        }
        // Compare the second halves of both, once the gain has settled.
        let second_half = |a: &[f32], start: usize| a[start * 96_000..(start + 20) * 96_000].to_vec();
        let video = analyze(&second_half(&out, 20), 2, SR).integrated_lufs;
        let advert = analyze(&second_half(&out, 60), 2, SR).integrated_lufs;
        let before = analyze(&second_half(&input, 60), 2, SR).integrated_lufs
            - analyze(&second_half(&input, 20), 2, SR).integrated_lufs;
        assert!((before - 12.0).abs() < 0.5);
        assert!(
            (advert - video).abs() < 3.0,
            "video {video:.1}, advert {advert:.1} LUFS"
        );
        // Within each, the 8 dB between loud and soft phrases mostly stays.
        let (loud, soft) = phrase_levels(&second_half(&out, 60));
        assert!(loud - soft > 6.0, "phrases {loud:.1} / {soft:.1} LUFS");
    }

    #[test]
    fn output_is_independent_of_block_size() {
        let input = film(2.0, 1);
        let reference = {
            let mut p = Processor::new(SR, 2);
            let mut out = input.clone();
            p.process(&mut out);
            out
        };
        for block in [1usize, 7, 64, 441, 4096] {
            let mut p = Processor::new(SR, 2);
            let mut out = input.clone();
            for chunk in out.chunks_mut(2 * block) {
                p.process(chunk);
            }
            assert!(out == reference, "block size {block} changed the result");
        }
    }

    #[test]
    fn bypass_is_a_pure_delay() {
        let mut p = Processor::new(SR, 2);
        p.set_params(&Params {
            enabled: false,
            ..Params::default()
        });
        let d = p.latency_frames();
        let input = film(1.0, 1);
        let mut out = input.clone();
        // Let the fade-out of the processed path finish first.
        p.process(&mut out[..2 * 4800]);
        p.process(&mut out[2 * 4800..]);
        assert!(out[2 * 4800..] == input[2 * (4800 - d)..input.len() - 2 * d]);
    }

    #[test]
    fn toggling_bypass_does_not_click() {
        // A steady tone through a chain that changes its level a lot. Toggle
        // bypass and look for sample-to-sample jumps larger than the tone
        // itself can produce.
        let mut p = Processor::new(SR, 1);
        let mut params = Params::preset(Preset::Night);
        p.set_params(&params);
        let amp = 0.05;
        let mut out = sine(200.0, amp, SR, 48_000 * 6, 1);
        let mut max_step = 0.0f32;
        let mut prev = 0.0f32;
        for (i, chunk) in out.chunks_mut(480).enumerate() {
            if i > 0 && i % 100 == 0 {
                params.enabled = !params.enabled;
                p.set_params(&params);
            }
            p.process(chunk);
            if i > 150 {
                for &s in chunk.iter() {
                    max_step = max_step.max((s - prev).abs());
                    prev = s;
                }
            } else {
                prev = *chunk.last().unwrap();
            }
        }
        // Largest step of the tone at the highest gain the chain reaches
        // (about +6 dB here) is amp*gain*2*pi*f/SR.
        let gain = db_to_lin(8.0);
        let limit = amp * gain * 2.0 * std::f32::consts::PI * 200.0 / SR * 1.5;
        assert!(max_step < limit, "step {max_step} vs limit {limit}");
    }

    #[test]
    fn survives_garbage_input() {
        let mut p = Processor::new(SR, 2);
        let mut buf = vec![0.5f32; 9600];
        buf[100] = f32::NAN;
        buf[101] = f32::INFINITY;
        buf[102] = f32::NEG_INFINITY;
        buf[103] = 1e30;
        p.process(&mut buf);
        assert!(buf.iter().all(|v| v.is_finite()));
        assert!(peak(&buf) <= 1.0);
        // And keeps working afterwards.
        let mut buf = sine(440.0, 0.1, SR, 48_000, 2);
        p.process(&mut buf);
        assert!(buf.iter().all(|v| v.is_finite()));
        assert!(peak(&buf[48_000..]) > 0.01);
        let m = p.meters();
        assert!(m.input_lufs.is_finite() && m.output_lufs.is_finite());
    }

    #[test]
    fn ceiling_holds_for_every_preset_and_rate() {
        for rate in [22_050.0f32, 44_100.0, 48_000.0, 96_000.0, 192_000.0] {
            for preset in Preset::ALL {
                for channels in [1usize, 2, 6] {
                    let mut p = Processor::new(rate, channels);
                    p.set_params(&Params::preset(preset));
                    let mut noise = Noise(5);
                    let frames = rate as usize;
                    let mut buf: Vec<f32> = (0..frames * channels)
                        .map(|i| {
                            let loud = (i / channels / (frames / 8)) % 2 == 1;
                            noise.next() * if loud { 1.0 } else { 0.003 }
                        })
                        .collect();
                    for chunk in buf.chunks_mut(channels * 333) {
                        p.process(chunk);
                    }
                    assert!(
                        peak(&buf) <= db_to_lin(-1.0) * 1.000_001,
                        "{rate} {} {channels}",
                        preset.name()
                    );
                }
            }
        }
    }

    #[test]
    fn sudden_loud_scene_is_contained() {
        // Quiet dialogue for a long time (leveler fully boosted), then an
        // explosion. The momentary loudness must not jump anywhere near as
        // far as it does in the source.
        let mut input = sine(300.0, 0.01, SR, 48_000 * 10, 2);
        let mut noise = Noise(1);
        for _ in 0..48_000 * 2 {
            let v = noise.next() * 0.9;
            input.push(v);
            input.push(v);
        }
        let mut p = Processor::new(SR, 2);
        p.set_params(&Params::preset(Preset::Movie));
        let mut out = input.clone();
        let mut loudest_in = f32::MIN;
        let mut loudest_out = f32::MIN;
        let mut quiet_in = 0.0;
        let mut quiet_out = 0.0;
        for (i, chunk) in out.chunks_mut(2 * 480).enumerate() {
            p.process(chunk);
            let m = p.meters();
            if i == 999 {
                quiet_in = m.input_lufs;
                quiet_out = m.output_lufs;
            }
            if i >= 1000 {
                loudest_in = loudest_in.max(m.input_lufs);
                loudest_out = loudest_out.max(m.output_lufs);
            }
        }
        let jump_in = loudest_in - quiet_in;
        let jump_out = loudest_out - quiet_out;
        assert!(jump_in > 30.0, "source jump only {jump_in}");
        assert!(jump_out < 12.0, "output still jumps {jump_out} LU");
    }

    #[test]
    fn meters_report_activity() {
        let mut p = Processor::new(SR, 2);
        assert_eq!(p.meters().leveler_gain_db, 0.0);
        let mut buf = sine(997.0, 0.9, SR, 48_000 * 3, 2);
        p.process(&mut buf);
        let m = p.meters();
        assert!((m.input_lufs - -0.9).abs() < 0.5, "{}", m.input_lufs);
        assert!((m.input_peak_db - -0.9).abs() < 0.2);
        assert!(m.leveler_gain_db < -10.0);
        assert!(m.output_lufs < m.input_lufs - 10.0);
        assert!(m.output_peak_db <= -1.0 + 1e-3);

        // Bypassed: gains read zero, output equals input.
        p.set_params(&Params {
            enabled: false,
            ..Params::default()
        });
        let mut buf = sine(997.0, 0.9, SR, 48_000 * 2, 2);
        p.process(&mut buf);
        let m = p.meters();
        assert_eq!(m.leveler_gain_db, 0.0);
        assert_eq!(m.compressor_gain_db, 0.0);
        assert!((m.output_lufs - m.input_lufs).abs() < 0.3);
    }

    #[test]
    fn latency_matches_lookahead() {
        let mut p = Processor::new(SR, 2);
        assert_eq!(p.latency_frames(), 72);
        p.set_params(&Params {
            lookahead_ms: 0.0,
            ..Params::default()
        });
        assert_eq!(p.latency_frames(), 0);
        // Zero latency: an impulse comes out in the frame it went in.
        let mut buf = vec![0.0f32; 200];
        buf[100] = 0.001;
        p.process(&mut buf);
        assert!(buf[100] != 0.0);
        assert!(buf[..100].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn partial_trailing_frame_is_left_alone() {
        let mut p = Processor::new(SR, 2);
        let mut buf = vec![0.5f32; 101];
        p.process(&mut buf);
        assert_eq!(buf[100], 0.5);
    }

    #[test]
    #[should_panic]
    fn zero_channels_is_rejected() {
        Processor::new(SR, 0);
    }
}
