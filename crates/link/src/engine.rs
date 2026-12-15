//! The APO's processing, apart from the COM plumbing around it.

use sounds_good_dsp::{db_to_lin, Meters, Params, Processor, SmoothGain};

use crate::region::{flags, Region, Slot};

/// Processes one output device's mix, as the window's settings say.
///
/// While no window is running (or the shared file cannot be read, or is of
/// another layout) the processing is bypassed and the sound passes through
/// untouched, only delayed by the constant look-ahead, so that it never
/// skips or repeats when the window comes and goes. Switching between the
/// two fades over 30 ms.
///
/// Like [`Processor`], it allocates only when created; everything else is
/// real-time safe.
#[derive(Debug)]
pub struct Engine {
    processor: Processor,
    volume: SmoothGain,
    channels: usize,
    /// The settings generation last read from the window.
    seen: Option<u32>,
    /// The window's settings, as last read.
    wanted: Params,
    /// What the processor has now.
    applied: Params,
    /// The window was there at the last block.
    present: bool,
}

impl Engine {
    /// An engine for interleaved audio of `channels` channels at
    /// `sample_rate`, bypassed until a window says otherwise.
    ///
    /// # Panics
    /// If the processor does not take the format (see [`Processor::new`]).
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let mut processor = Processor::new(sample_rate, channels);
        let wanted = Params::default();
        let applied = Params {
            enabled: false,
            ..wanted
        };
        processor.set_params(&applied);
        // Start out bypassed, rather than fading out of the processing.
        processor.reset();
        Self {
            processor,
            volume: SmoothGain::new(sample_rate),
            channels,
            seen: None,
            wanted,
            applied,
            present: false,
        }
    }

    /// Whether `channels` channels at `sample_rate` can be processed.
    pub fn supports(sample_rate: f32, channels: usize) -> bool {
        (1..=sounds_good_dsp::MAX_CHANNELS).contains(&channels) && (8_000.0..=768_000.0).contains(&sample_rate)
    }

    /// Delay from input to output, frames.
    pub fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }

    /// Channel count this engine was made for.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Whether the sound is being processed, rather than passed through.
    pub fn is_processing(&self) -> bool {
        self.present && self.applied.enabled
    }

    /// Forgets the audio heard so far (the stream was stopped and started).
    pub fn reset(&mut self) {
        self.processor.reset();
    }

    /// The processor's meters.
    pub fn meters(&self) -> Meters {
        self.processor.meters()
    }

    /// Processes an interleaved block in place. `region` is the shared file,
    /// if it could be mapped; `now_ms` the time since boot in milliseconds.
    pub fn process(&mut self, region: Option<&Region>, now_ms: u64, buf: &mut [f32]) {
        let control = region
            .filter(|r| r.is_valid())
            .map(|r| &r.control)
            .filter(|c| c.app_present(now_ms));
        if let Some(control) = control {
            let generation = control.generation();
            if self.seen != Some(generation) {
                // Caught mid-write: keep the old settings, look again at
                // the next block.
                if let Some(p) = control.read_params() {
                    self.wanted = p.sanitized();
                    self.seen = Some(generation);
                }
            }
        }
        // Only a window whose settings were read counts.
        self.present = control.is_some() && self.seen.is_some();
        let (params, volume) = match control.filter(|_| self.present) {
            Some(control) => (self.wanted, db_to_lin(control.volume_db())),
            None => (
                Params {
                    enabled: false,
                    ..self.wanted
                },
                1.0,
            ),
        };
        if params != self.applied {
            self.processor.set_params(&params);
            self.applied = params;
        }
        self.processor.process(buf);
        self.volume.apply(buf, self.channels, volume);
    }

    /// Writes what the engine is doing into its slot: meters, delay, and
    /// the [`flags::PROCESSING`] flag on top of `other_flags`.
    pub fn report(&self, slot: &Slot, other_flags: u32, hosted_latency_us: u32) {
        let processing = if self.is_processing() { flags::PROCESSING } else { 0 };
        slot.set_flags(other_flags | processing);
        slot.set_latency(self.latency_frames() as u32, hosted_latency_us);
        slot.set_meters(&self.meters());
    }
}

#[cfg(test)]
mod tests {
    use sounds_good_dsp::{lin_to_db, Preset};

    use super::*;

    const SR: f32 = 48_000.0;

    fn region_with_window(preset: Preset, now_ms: u64) -> Box<Region> {
        let r = Box::<Region>::default();
        r.initialize();
        r.control.write_params(&Params::preset(preset));
        r.control.beat(now_ms, 1);
        r
    }

    /// A quiet stereo tone, 10 ms blocks of it at a time.
    fn tone(amp: f32, seconds: f32) -> Vec<f32> {
        let frames = (SR * seconds) as usize;
        (0..frames)
            .flat_map(|i| {
                let v = amp * (std::f32::consts::TAU * 440.0 * i as f32 / SR).sin();
                [v, v]
            })
            .collect()
    }

    fn peak(buf: &[f32]) -> f32 {
        buf.iter().fold(0.0f32, |m, v| m.max(v.abs()))
    }

    /// Runs `audio` through the engine in 10 ms blocks; `now` gives the
    /// clock for each block, `region` the shared file.
    fn run(engine: &mut Engine, region: Option<&Region>, audio: &mut [f32], now: impl Fn(usize) -> u64) {
        for (i, block) in audio.chunks_mut(2 * 480).enumerate() {
            engine.process(region, now(i), block);
        }
    }

    #[test]
    fn without_a_window_the_sound_passes_untouched() {
        let mut engine = Engine::new(SR, 2);
        let input = tone(0.01, 1.0);
        let mut out = input.clone();
        run(&mut engine, None, &mut out, |_| 0);
        let d = 2 * engine.latency_frames();
        assert_eq!(d, 2 * 72);
        assert!(out[d..] == input[..input.len() - d], "not a pure delay");
        assert!(!engine.is_processing());

        // A file of another layout is no window either.
        let foreign = Box::<Region>::default();
        let mut out = input.clone();
        let mut engine = Engine::new(SR, 2);
        run(&mut engine, Some(&foreign), &mut out, |_| 0);
        assert!(out[d..] == input[..input.len() - d]);
    }

    #[test]
    fn with_a_window_the_sound_is_processed() {
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Night, 1_000);
        let mut out = tone(0.01, 6.0);
        run(&mut engine, Some(&region), &mut out, |_| 1_000);
        assert!(engine.is_processing());
        // Night lifts a -43 dBFS tone a lot within seconds.
        let gain = lin_to_db(peak(&out[out.len() - 9600..]) / 0.01);
        assert!(gain > 12.0, "gain {gain} dB");
        let slot = region.claim(1, 1_000, 1).unwrap();
        engine.report(slot, flags::HOSTING, 250);
        let state = slot.read();
        assert_eq!(state.flags, flags::PROCESSING | flags::HOSTING);
        assert_eq!(state.latency_frames, 72);
        assert_eq!(state.hosted_latency_us, 250);
        assert!(state.meters.leveler_gain_db > 10.0);
    }

    #[test]
    fn processing_stops_when_the_window_goes_away() {
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Night, 0);
        let mut out = tone(0.01, 5.0);
        // The window beats at 0 ms and then no more; each block is 10 ms.
        // It counts as there for 3 s.
        run(&mut engine, Some(&region), &mut out, |i| i as u64 * 10);
        assert!(!engine.is_processing());
        let d = 2 * engine.latency_frames();
        let input = tone(0.01, 5.0);
        // The last second is the input again, delayed.
        let last = out.len() - 96_000;
        assert!(out[last..] == input[last - d..input.len() - d]);

        // Quitting says so at once.
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Night, 0);
        let mut out = tone(0.01, 1.0);
        region.control.detach();
        run(&mut engine, Some(&region), &mut out, |_| 0);
        assert!(!engine.is_processing());
        assert!(out[d..] == input[..96_000 - d]);
        // So does a window that never wrote its settings.
        let mut engine = Engine::new(SR, 2);
        let region = Box::<Region>::default();
        region.initialize();
        region.control.beat(0, 1);
        let mut out = tone(0.01, 1.0);
        run(&mut engine, Some(&region), &mut out, |_| 0);
        assert!(out[d..] == input[..96_000 - d]);
    }

    #[test]
    fn switching_off_in_the_window_bypasses() {
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Night, 0);
        region.control.write_params(&Params {
            enabled: false,
            ..Params::preset(Preset::Night)
        });
        let input = tone(0.01, 1.0);
        let mut out = input.clone();
        run(&mut engine, Some(&region), &mut out, |_| 0);
        assert!(!engine.is_processing());
        let d = 2 * 72;
        assert!(out[d..] == input[..input.len() - d]);
    }

    #[test]
    fn new_settings_and_the_volume_are_followed() {
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Night, 0);
        let mut out = tone(0.2, 1.0);
        run(&mut engine, Some(&region), &mut out, |_| 0);
        assert_eq!(engine.applied.matching_preset(), Some(Preset::Night));

        region.control.write_params(&Params::preset(Preset::Gentle));
        region.control.set_volume_db(-20.0);
        let mut out = tone(0.2, 2.0);
        run(&mut engine, Some(&region), &mut out, |_| 0);
        assert_eq!(engine.applied.matching_preset(), Some(Preset::Gentle));
        // The limiter keeps the output at -1 dBFS at most; the volume takes
        // 20 dB more off after it.
        let top = lin_to_db(peak(&out[out.len() - 9600..]));
        assert!(top < -20.5, "peak {top} dBFS");
    }

    #[test]
    fn settings_caught_mid_write_wait_for_the_next_block() {
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Night, 0);
        let mut block = vec![0.0f32; 960];
        engine.process(Some(&region), 0, &mut block);
        assert_eq!(engine.applied.matching_preset(), Some(Preset::Night));
        // The window is writing new settings right now.
        region.control.write_params(&Params::preset(Preset::Gentle));
        region.control.toggle_writing();
        engine.process(Some(&region), 0, &mut block);
        assert_eq!(engine.applied.matching_preset(), Some(Preset::Night));
        // Done writing: taken at the next block.
        region.control.toggle_writing();
        engine.process(Some(&region), 0, &mut block);
        assert_eq!(engine.applied.matching_preset(), Some(Preset::Gentle));
    }

    #[test]
    fn bad_settings_from_the_file_are_repaired() {
        let mut engine = Engine::new(SR, 2);
        let region = region_with_window(Preset::Movie, 0);
        region.control.write_params(&Params {
            comp_ratio: f32::NAN,
            lookahead_ms: 1e9,
            ..Params::default()
        });
        let mut out = tone(0.5, 1.0);
        run(&mut engine, Some(&region), &mut out, |_| 0);
        assert!(out.iter().all(|v| v.is_finite()));
        assert_eq!(engine.applied, engine.applied.sanitized());
    }

    #[test]
    fn formats_are_checked() {
        assert!(Engine::supports(48_000.0, 2));
        assert!(Engine::supports(44_100.0, 8));
        assert!(!Engine::supports(48_000.0, 0));
        assert!(!Engine::supports(48_000.0, sounds_good_dsp::MAX_CHANNELS + 1));
        assert!(!Engine::supports(0.0, 2));
        assert!(!Engine::supports(f32::NAN, 2));
    }
}
