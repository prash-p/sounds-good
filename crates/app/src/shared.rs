//! State shared between the audio threads and everything else.
//!
//! Audio callbacks must never block, so nothing here that they touch uses a
//! lock: settings travel to the audio thread and meter readings travel back
//! through plain atomics. A reader may see a half-updated set of settings for
//! one block (some fields new, some old); for independent gain parameters
//! that is harmless.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;

use sounds_good_dsp::{db_to_lin, Meters, Params, Processor};

/// An `f32` that can be shared between threads.
#[derive(Debug)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub const fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    #[inline]
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    #[inline]
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed);
    }
}

const PARAM_FIELDS: usize = 19;

fn params_to_array(p: &Params) -> [f32; PARAM_FIELDS] {
    [
        p.target_lufs,
        p.leveler_amount,
        p.max_boost_db,
        p.max_cut_db,
        p.leveler_attack_s,
        p.leveler_release_s,
        p.leveler_hold_s,
        p.gate_lufs,
        if p.speech_leveling { 1.0 } else { 0.0 },
        p.effects_headroom_db,
        p.dialogue_boost_db,
        p.comp_threshold_db,
        p.comp_ratio,
        p.comp_knee_db,
        p.comp_attack_ms,
        p.comp_release_ms,
        p.ceiling_db,
        p.lookahead_ms,
        p.limiter_release_ms,
    ]
}

fn params_from_array(a: &[f32; PARAM_FIELDS], enabled: bool) -> Params {
    Params {
        enabled,
        target_lufs: a[0],
        leveler_amount: a[1],
        max_boost_db: a[2],
        max_cut_db: a[3],
        leveler_attack_s: a[4],
        leveler_release_s: a[5],
        leveler_hold_s: a[6],
        gate_lufs: a[7],
        speech_leveling: a[8] != 0.0,
        effects_headroom_db: a[9],
        dialogue_boost_db: a[10],
        comp_threshold_db: a[11],
        comp_ratio: a[12],
        comp_knee_db: a[13],
        comp_attack_ms: a[14],
        comp_release_ms: a[15],
        ceiling_db: a[16],
        lookahead_ms: a[17],
        limiter_release_ms: a[18],
    }
}

/// The system volume of a device the sound went through before it reached
/// us: a virtual cable or loopback device that the system plays into, on the
/// route between two devices.
///
/// The volume keys act on that device. Left alone, turning them down would
/// make the sound arrive quieter and the leveler would turn it back up, so
/// the keys would hardly do anything. [`SourceVolume::compensation`] gives
/// the gains that make them work as a volume control again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceVolume {
    /// Linear gain, 0–1.
    pub gain: f32,
    pub muted: bool,
}

impl SourceVolume {
    /// No volume control in the way.
    pub const UNITY: Self = Self {
        gain: 1.0,
        muted: false,
    };

    /// From a level in dB, as the system reports it.
    #[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
    pub fn from_db(db: f32, muted: bool) -> Self {
        let gain = if db.is_finite() { db_to_lin(db) } else { 0.0 };
        Self {
            gain: gain.clamp(0.0, 1.0),
            muted,
        }
    }

    /// Gains to apply before and after processing.
    ///
    /// Before: divides the volume out, so the processor judges the sound by
    /// its own level. After: puts the volume back, so the result is as much
    /// quieter as the control says. The second gain is the one that counts,
    /// and it is right whether or not the device really applied its volume
    /// to the sound: if it did not, the first gain only makes the sound look
    /// louder to the processor, whose limiter still caps it before the volume
    /// is applied.
    pub fn compensation(self) -> (f32, f32) {
        if self.muted {
            return (1.0, 0.0);
        }
        // Below -60 dB there is nothing worth restoring.
        let gain = self.gain.clamp(0.0, 1.0);
        (1.0 / gain.max(0.001), gain)
    }
}

/// What the engine is doing, for display.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Status {
    /// Not routing audio.
    #[default]
    Stopped,
    /// Setting up devices.
    Starting,
    /// Audio is flowing through the processor. The text describes the route.
    Running(String),
    /// Something went wrong; the engine retries periodically.
    Error(String),
}

/// Everything the UI and the audio threads exchange.
#[derive(Debug)]
pub struct Shared {
    params: [AtomicF32; PARAM_FIELDS],
    enabled: AtomicBool,
    /// Bumped on every settings change so audio threads notice cheaply.
    generation: AtomicU32,
    /// Output volume in dB (≤ 0), applied after the processor.
    volume_db: AtomicF32,
    /// See [`SourceVolume`]. Written by the route, read by the audio thread.
    source_gain: AtomicF32,
    source_muted: AtomicBool,

    meters: [AtomicF32; 9],
    /// Sample rate of the running stream, 0 when stopped.
    pub sample_rate: AtomicU32,
    /// Channel count of the running stream.
    pub channels: AtomicU32,
    /// Delay added by Sounds Good itself, in microseconds: look-ahead plus
    /// any buffering between capture and playback. Device buffers that would
    /// exist without the app are not included.
    pub latency_us: AtomicU32,
    /// Whether `latency_us` is the whole added delay (true where the route
    /// runs inside the audio system's own cycle and this was measured) or
    /// only the part the app can see, with the audio system adding more.
    pub latency_exact: AtomicBool,
    /// Number of audible interruptions (buffer under- or overruns).
    pub dropouts: AtomicU32,
    /// Counts processed blocks; lets the UI see that audio is alive.
    pub blocks: AtomicU64,
    status: Mutex<Status>,
    /// Where the sound goes and where it comes from, for automatic presets.
    whereabouts: Mutex<Whereabouts>,
    /// Whether anyone wants to know which apps are playing. Routes that
    /// have to poll for them only do so while this is set.
    pub apps_wanted: AtomicBool,
}

/// What the route knows about where the sound goes and where it comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Whereabouts {
    /// The name of the output device the sound was last played on. Kept
    /// while the route sets itself up again, so that the presets do not
    /// switch back and forth meanwhile.
    pub output: Option<String>,
    /// The apps playing into the route, or `None` where it cannot tell.
    pub apps: Option<Vec<String>>,
}

impl Shared {
    pub fn new(params: &Params, volume_db: f32) -> Self {
        let s = Self {
            params: std::array::from_fn(|_| AtomicF32::new(0.0)),
            enabled: AtomicBool::new(true),
            generation: AtomicU32::new(0),
            volume_db: AtomicF32::new(volume_db.min(0.0)),
            source_gain: AtomicF32::new(1.0),
            source_muted: AtomicBool::new(false),
            meters: std::array::from_fn(|_| AtomicF32::new(0.0)),
            sample_rate: AtomicU32::new(0),
            channels: AtomicU32::new(0),
            latency_us: AtomicU32::new(0),
            latency_exact: AtomicBool::new(false),
            dropouts: AtomicU32::new(0),
            blocks: AtomicU64::new(0),
            status: Mutex::new(Status::Stopped),
            whereabouts: Mutex::new(Whereabouts::default()),
            apps_wanted: AtomicBool::new(false),
        };
        s.set_params(params);
        s.publish_meters(&Meters::default());
        s
    }

    /// The added delay as shown to the user: "1.5 ms", or "at least 12.0 ms"
    /// where the audio system adds an amount the app cannot see.
    pub fn delay_text(&self) -> String {
        let ms = self.latency_us.load(Relaxed) as f32 / 1000.0;
        if self.latency_exact.load(Relaxed) {
            format!("{ms:.1} ms")
        } else {
            format!("at least {ms:.1} ms")
        }
    }

    /// Hands new settings to the audio thread.
    pub fn set_params(&self, p: &Params) {
        for (slot, v) in self.params.iter().zip(params_to_array(p)) {
            slot.set(v);
        }
        self.enabled.store(p.enabled, Relaxed);
        self.generation.fetch_add(1, Relaxed);
    }

    pub fn params(&self) -> Params {
        let a: [f32; PARAM_FIELDS] = std::array::from_fn(|i| self.params[i].get());
        params_from_array(&a, self.enabled.load(Relaxed))
    }

    pub fn set_volume_db(&self, db: f32) {
        self.volume_db.set(db.min(0.0));
    }

    pub fn volume_db(&self) -> f32 {
        self.volume_db.get()
    }

    /// Sets the volume of the device ahead of us; `None` when there is none
    /// to account for.
    pub fn set_source_volume(&self, volume: Option<SourceVolume>) {
        let v = volume.unwrap_or(SourceVolume::UNITY);
        self.source_gain.set(v.gain);
        self.source_muted.store(v.muted, Relaxed);
    }

    pub fn source_volume(&self) -> SourceVolume {
        SourceVolume {
            gain: self.source_gain.get(),
            muted: self.source_muted.load(Relaxed),
        }
    }

    pub fn meters(&self) -> Meters {
        Meters {
            input_lufs: self.meters[0].get(),
            output_lufs: self.meters[1].get(),
            input_peak_db: self.meters[2].get(),
            output_peak_db: self.meters[3].get(),
            leveler_gain_db: self.meters[4].get(),
            compressor_gain_db: self.meters[5].get(),
            limiter_gain_db: self.meters[6].get(),
            speech: self.meters[7].get() != 0.0,
            dialogue_boost_db: self.meters[8].get(),
        }
    }

    fn publish_meters(&self, m: &Meters) {
        let values = [
            m.input_lufs,
            m.output_lufs,
            m.input_peak_db,
            m.output_peak_db,
            m.leveler_gain_db,
            m.compressor_gain_db,
            m.limiter_gain_db,
            if m.speech { 1.0 } else { 0.0 },
            m.dialogue_boost_db,
        ];
        for (slot, v) in self.meters.iter().zip(values) {
            slot.set(v);
        }
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Not for audio threads (takes a lock).
    pub fn set_status(&self, status: Status) {
        if let Ok(mut s) = self.status.lock() {
            *s = status;
        }
    }

    pub fn whereabouts(&self) -> Whereabouts {
        self.whereabouts.lock().map(|w| w.clone()).unwrap_or_default()
    }

    /// Not for audio threads (takes a lock).
    pub fn set_output_name(&self, name: &str) {
        if let Ok(mut w) = self.whereabouts.lock() {
            if w.output.as_deref() != Some(name) {
                log::info!("playing on \"{name}\"");
                w.output = Some(name.to_string());
            }
        }
    }

    /// Not for audio threads (takes a lock). `None`: the route cannot tell.
    pub fn set_playing_apps(&self, apps: Option<Vec<String>>) {
        if let Ok(mut w) = self.whereabouts.lock() {
            w.apps = apps;
        }
    }

    /// Marks the stream as gone: clears meters and stream facts.
    pub fn clear_stream(&self) {
        self.sample_rate.store(0, Relaxed);
        self.channels.store(0, Relaxed);
        self.latency_us.store(0, Relaxed);
        self.set_source_volume(None);
        self.publish_meters(&Meters::default());
    }
}

/// The audio thread's end of [`Shared`]: applies pending settings to a
/// processor and publishes its meters. Lock-free.
#[derive(Debug)]
pub struct AudioLink {
    shared: std::sync::Arc<Shared>,
    seen_generation: u32,
}

impl AudioLink {
    pub fn new(shared: std::sync::Arc<Shared>) -> Self {
        Self {
            shared,
            // One behind, so the first sync always applies the settings.
            seen_generation: u32::MAX,
        }
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// Call at the start of every block.
    #[inline]
    pub fn sync(&mut self, processor: &mut Processor) {
        let generation = self.shared.generation.load(Relaxed);
        if generation != self.seen_generation {
            self.seen_generation = generation;
            processor.set_params(&self.shared.params());
        }
    }

    /// Call at the end of every block.
    #[inline]
    pub fn publish(&self, processor: &Processor, extra_latency_frames: f32) {
        self.shared.publish_meters(&processor.meters());
        let frames = processor.latency_frames() as f32 + extra_latency_frames;
        let us = frames / processor.sample_rate() * 1e6;
        self.shared.latency_us.store(us as u32, Relaxed);
        self.shared.blocks.fetch_add(1, Relaxed);
    }
}

/// A gain that moves to its target over a few milliseconds instead of
/// jumping, so volume changes do not click.
#[derive(Clone, Copy, Debug)]
pub struct SmoothGain {
    current: f32,
    coef: f32,
}

impl SmoothGain {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            current: 1.0,
            coef: 1.0 - (-1.0 / (0.01 * sample_rate)).exp(),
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
        for frame in buf.chunks_exact_mut(channels) {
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
    use sounds_good_dsp::Preset;
    use std::sync::Arc;

    #[test]
    fn params_round_trip_through_atomics() {
        for preset in Preset::ALL {
            let mut p = Params::preset(preset);
            p.enabled = preset != Preset::Night;
            p.target_lufs = -17.5;
            let shared = Shared::new(&p, -3.0);
            assert_eq!(shared.params(), p);
            assert_eq!(shared.volume_db(), -3.0);
        }
    }

    #[test]
    fn every_param_field_is_carried() {
        // Give each field a distinct value; a field missing from the array
        // conversion would come back as the default.
        let mut a = [0.0f32; PARAM_FIELDS];
        for (i, v) in a.iter_mut().enumerate() {
            *v = i as f32 + 0.5;
        }
        // The one switch among them travels as 0 or 1.
        a[8] = 1.0;
        let p = params_from_array(&a, false);
        assert_eq!(params_to_array(&p), a);
        assert!(!p.enabled);
        assert!(p.speech_leveling);
        let off = Params {
            speech_leveling: false,
            ..p
        };
        assert!(!params_from_array(&params_to_array(&off), false).speech_leveling);
    }

    #[test]
    fn audio_link_applies_changes_once() {
        let shared = Arc::new(Shared::new(&Params::preset(Preset::Night), 0.0));
        let mut link = AudioLink::new(shared.clone());
        let mut proc = Processor::new(48_000.0, 2);
        link.sync(&mut proc);
        assert_eq!(proc.params().matching_preset(), Some(Preset::Night));
        shared.set_params(&Params::preset(Preset::Gentle));
        link.sync(&mut proc);
        assert_eq!(proc.params().matching_preset(), Some(Preset::Gentle));
        link.publish(&proc, 48.0);
        // 72 frames look-ahead + 48 extra at 48 kHz = 2.5 ms.
        assert_eq!(shared.latency_us.load(Relaxed), 2500);
        assert_eq!(shared.blocks.load(Relaxed), 1);
    }

    #[test]
    fn source_volume_is_divided_out_and_put_back() {
        let half = SourceVolume::from_db(-6.0206, false);
        let (undo, redo) = half.compensation();
        assert!((undo - 2.0).abs() < 1e-3, "{undo}");
        assert!((redo - 0.5).abs() < 1e-3, "{redo}");
        // Full volume and no volume control are the same: nothing to do.
        assert_eq!(SourceVolume::from_db(0.0, false).compensation(), (1.0, 1.0));
        assert_eq!(SourceVolume::UNITY.compensation(), (1.0, 1.0));
        // Muted: silence, whatever the device did to the sound.
        assert_eq!(SourceVolume::from_db(-6.0, true).compensation(), (1.0, 0.0));
    }

    #[test]
    fn source_volume_never_boosts_beyond_reason() {
        // A device that reports more than 0 dB is treated as full volume, so
        // the gain after the limiter can never exceed unity.
        assert_eq!(SourceVolume::from_db(12.0, false).compensation(), (1.0, 1.0));
        // Near silence and minus infinity: the undo is capped at +60 dB and
        // the result stays (nearly) silent.
        for db in [-90.0, f32::NEG_INFINITY, f32::NAN] {
            let (undo, redo) = SourceVolume::from_db(db, false).compensation();
            assert!(undo <= 1000.0 + 1e-3, "{db}: {undo}");
            assert!(redo < 1e-4, "{db}: {redo}");
        }
    }

    #[test]
    fn source_volume_travels_and_clears() {
        let shared = Shared::new(&Params::default(), 0.0);
        assert_eq!(shared.source_volume(), SourceVolume::UNITY);
        let v = SourceVolume {
            gain: 0.25,
            muted: true,
        };
        shared.set_source_volume(Some(v));
        assert_eq!(shared.source_volume(), v);
        shared.clear_stream();
        assert_eq!(shared.source_volume(), SourceVolume::UNITY);
    }

    #[test]
    fn volume_never_exceeds_unity() {
        let shared = Shared::new(&Params::default(), 6.0);
        assert_eq!(shared.volume_db(), 0.0);
        shared.set_volume_db(3.0);
        assert_eq!(shared.volume_db(), 0.0);
    }

    #[test]
    fn smooth_gain_glides_and_settles() {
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
