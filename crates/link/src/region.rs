//! The layout of the shared file, and the two sides' access to it.
//!
//! Only atomics live here, so any bit pattern is a valid [`Region`] and
//! either side can map the file and use it without trusting the other.
//! Nothing waits: settings travel under a sequence lock that the reader
//! simply tries again later when it catches the writer at work.

use std::sync::atomic::{
    fence, AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

use sounds_good_dsp::{Meters, Params};

use crate::{FILE_SIZE, LAYOUT_VERSION, MAGIC, PRESENT_FOR_MS, STALE_AFTER_MS};

/// How many output devices can report at the same time.
pub const SLOTS: usize = 16;

/// Numbers in [`Meters`].
const METER_FIELDS: usize = 9;

// The settings are part of the layout: a new setting means a new layout.
const _: () = assert!(
    Params::FIELDS == 19,
    "the settings changed: raise LAYOUT_VERSION, then update this number"
);

/// What a [`Slot`]'s flags say.
pub mod flags {
    /// The window is running and processing is switched on: the sound is
    /// being processed. Without it the sound passes through untouched.
    pub const PROCESSING: u32 = 1 << 0;
    /// An effect that was in the place the APO took (the device's own) is
    /// loaded and runs after Sounds Good's processing.
    pub const HOSTING: u32 = 1 << 1;
    /// There was an effect in that place, but it could not be loaded: the
    /// device's own effects are missing.
    pub const HOSTED_FAILED: u32 = 1 << 2;
    /// The audio arrives in a format the processing does not handle; it
    /// passes through untouched.
    pub const FORMAT_UNSUPPORTED: u32 = 1 << 3;
    /// The processing failed (a bug); the sound passes through untouched.
    pub const FAILED: u32 = 1 << 4;
}

/// The whole shared file.
#[repr(C)]
#[derive(Debug, Default)]
pub struct Region {
    magic: AtomicU32,
    version: AtomicU32,
    /// Written by the window, read by the APO.
    pub control: Control,
    /// One per output device, written by the APO instances.
    pub slots: [Slot; SLOTS],
}

const _: () = assert!(std::mem::size_of::<Region>() <= FILE_SIZE);

impl Region {
    /// Views mapped memory as a region, if it is large enough and aligned.
    ///
    /// # Safety
    /// `ptr` must point to at least `len` bytes that stay mapped, readable
    /// and writable for `'a`, and that are only ever accessed atomically
    /// (as through another [`Region`] on the same memory).
    pub unsafe fn from_raw<'a>(ptr: *mut u8, len: usize) -> Option<&'a Region> {
        let fits = len >= std::mem::size_of::<Region>();
        let aligned = (ptr as usize) % std::mem::align_of::<Region>() == 0;
        if ptr.is_null() || !fits || !aligned {
            return None;
        }
        // SAFETY: large enough, aligned, valid for 'a as the caller
        // promises; every bit pattern is a valid `Region` (atomics only).
        Some(unsafe { &*(ptr as *const Region) })
    }

    /// Whether the contents follow this layout.
    pub fn is_valid(&self) -> bool {
        self.magic.load(Acquire) == MAGIC && self.version.load(Relaxed) == LAYOUT_VERSION
    }

    /// The layout version written in the file, whatever it is.
    pub fn version(&self) -> Option<u32> {
        (self.magic.load(Acquire) == MAGIC).then(|| self.version.load(Relaxed))
    }

    /// Makes the region follow this layout, clearing it first unless it
    /// already did. For the window, which owns the file.
    pub fn initialize(&self) {
        if self.is_valid() {
            return;
        }
        self.magic.store(0, Release);
        self.control.clear();
        for slot in &self.slots {
            slot.clear();
        }
        self.version.store(LAYOUT_VERSION, Relaxed);
        self.magic.store(MAGIC, Release);
    }

    /// The slot reporting on the endpoint `key` ([`crate::endpoint_key`]).
    pub fn find(&self, key: u64) -> Option<&Slot> {
        self.slots.iter().find(|s| s.endpoint.load(Acquire) == key)
    }

    /// Takes a slot for the endpoint `key`: the one it had, a free one, or
    /// one nobody has written to for [`STALE_AFTER_MS`]. `None` when all are
    /// in use, or the region is not of this layout.
    pub fn claim(&self, key: u64, now_ms: u64, pid: u32) -> Option<&Slot> {
        if !self.is_valid() {
            return None;
        }
        if let Some(slot) = self.find(key) {
            slot.pid.store(pid, Relaxed);
            slot.updated_ms.store(now_ms, Relaxed);
            return Some(slot);
        }
        for slot in &self.slots {
            if slot.endpoint.compare_exchange(0, key, AcqRel, Relaxed).is_ok() {
                slot.reset_contents(pid, now_ms);
                return Some(slot);
            }
        }
        for slot in &self.slots {
            let held = slot.endpoint.load(Acquire);
            if slot.is_stale(now_ms) && slot.endpoint.compare_exchange(held, key, AcqRel, Relaxed).is_ok() {
                slot.reset_contents(pid, now_ms);
                return Some(slot);
            }
        }
        None
    }
}

/// What the window tells the APO.
#[repr(C)]
#[derive(Debug, Default)]
pub struct Control {
    /// Sequence lock over `enabled` and `params`: odd while being written.
    seq: AtomicU32,
    enabled: AtomicU32,
    params: [AtomicU32; Params::FIELDS],
    /// The window's volume in dB, as `f32` bits.
    volume_db: AtomicU32,
    /// `GetTickCount64` (milliseconds since boot) when the window last said
    /// it is there.
    heartbeat_ms: AtomicU64,
    /// 1 while a window is running, 0 once it has quit.
    attached: AtomicU32,
    /// The window's process id, for diagnostics.
    app_pid: AtomicU32,
}

impl Control {
    fn clear(&self) {
        self.seq.store(0, Relaxed);
        self.enabled.store(0, Relaxed);
        for p in &self.params {
            p.store(0, Relaxed);
        }
        self.volume_db.store(0, Relaxed);
        self.heartbeat_ms.store(0, Relaxed);
        self.attached.store(0, Relaxed);
        self.app_pid.store(0, Relaxed);
    }

    /// Hands new settings over. One writer at a time.
    pub fn write_params(&self, p: &Params) {
        // Odd: a write is under way. (Already odd if a writer died midway.)
        let odd = self.seq.load(Relaxed) | 1;
        self.seq.store(odd, Relaxed);
        fence(Release);
        self.enabled.store(p.enabled as u32, Relaxed);
        for (slot, v) in self.params.iter().zip(p.to_array()) {
            slot.store(v.to_bits(), Relaxed);
        }
        self.seq.store(odd.wrapping_add(1), Release);
    }

    /// The settings, or `None` if they are being written right now (try
    /// again later) or were never written. Never blocks.
    pub fn read_params(&self) -> Option<Params> {
        let before = self.seq.load(Acquire);
        if before & 1 == 1 || before == 0 {
            return None;
        }
        let enabled = self.enabled.load(Relaxed) != 0;
        let a: [f32; Params::FIELDS] = std::array::from_fn(|i| f32::from_bits(self.params[i].load(Relaxed)));
        fence(Acquire);
        if self.seq.load(Relaxed) != before {
            return None;
        }
        Some(Params::from_array(&a, enabled))
    }

    /// Changes whenever the settings do.
    pub fn generation(&self) -> u32 {
        self.seq.load(Relaxed)
    }

    /// The volume applied after processing, dB (0 or below).
    pub fn set_volume_db(&self, db: f32) {
        self.volume_db.store(db.to_bits(), Relaxed);
    }

    /// See [`Control::set_volume_db`]. Anything that is not a level
    /// between -60 and 0 dB reads as 0 dB.
    pub fn volume_db(&self) -> f32 {
        let db = f32::from_bits(self.volume_db.load(Relaxed));
        if db.is_finite() {
            db.clamp(-60.0, 0.0)
        } else {
            0.0
        }
    }

    /// The window says it is running, at `now_ms` since boot.
    pub fn beat(&self, now_ms: u64, pid: u32) {
        self.app_pid.store(pid, Relaxed);
        self.heartbeat_ms.store(now_ms, Relaxed);
        self.attached.store(1, Release);
    }

    /// The window says it has quit: process no more.
    pub fn detach(&self) {
        self.attached.store(0, Release);
    }

    /// The process id of the window that last beat.
    pub fn app_pid(&self) -> u32 {
        self.app_pid.load(Relaxed)
    }

    /// Whether a window is running, as of `now_ms`: it has not said it quit,
    /// and it beat within [`PRESENT_FOR_MS`]. A beat from the future (left
    /// in the file from before the computer was restarted, when the clock
    /// started again from zero) does not count.
    pub fn app_present(&self, now_ms: u64) -> bool {
        if self.attached.load(Acquire) == 0 {
            return false;
        }
        let beat = self.heartbeat_ms.load(Relaxed);
        beat <= now_ms.saturating_add(1_000) && now_ms.saturating_sub(beat) <= PRESENT_FOR_MS
    }
}

#[cfg(test)]
impl Control {
    /// Makes it look as if a write began, or finishes that.
    pub(crate) fn toggle_writing(&self) {
        self.seq.fetch_add(1, Relaxed);
    }
}

/// What one APO instance reports.
#[repr(C)]
#[derive(Debug, Default)]
pub struct Slot {
    /// [`crate::endpoint_key`] of the output device, 0 when free.
    endpoint: AtomicU64,
    /// `GetTickCount64` at the last report.
    updated_ms: AtomicU64,
    /// Frames processed so far (wraps around).
    frames: AtomicU64,
    sample_rate: AtomicU32,
    channels: AtomicU32,
    /// The processing's own delay, frames.
    latency_frames: AtomicU32,
    /// The delay of the effect hosted after it, microseconds.
    hosted_latency_us: AtomicU32,
    /// See [`flags`].
    flags: AtomicU32,
    /// The process id of the audio engine (`audiodg.exe`).
    pid: AtomicU32,
    /// [`Meters`], as `f32` bits.
    meters: [AtomicU32; METER_FIELDS],
    reserved: [AtomicU32; 7],
}

/// A copy of what a [`Slot`] says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlotState {
    /// `GetTickCount64` at the last report.
    pub updated_ms: u64,
    /// Frames processed so far.
    pub frames: u64,
    /// Sample rate of the device's mix.
    pub sample_rate: u32,
    /// Channels of the device's mix.
    pub channels: u32,
    /// The processing's own delay, frames.
    pub latency_frames: u32,
    /// The delay of the hosted effect, microseconds.
    pub hosted_latency_us: u32,
    /// See [`flags`].
    pub flags: u32,
    /// The audio engine's process id.
    pub pid: u32,
    /// The processing's meters.
    pub meters: Meters,
}

impl Slot {
    fn clear(&self) {
        self.endpoint.store(0, Relaxed);
        self.reset_contents(0, 0);
    }

    fn reset_contents(&self, pid: u32, now_ms: u64) {
        self.updated_ms.store(now_ms, Relaxed);
        self.frames.store(0, Relaxed);
        self.sample_rate.store(0, Relaxed);
        self.channels.store(0, Relaxed);
        self.latency_frames.store(0, Relaxed);
        self.hosted_latency_us.store(0, Relaxed);
        self.flags.store(0, Relaxed);
        self.pid.store(pid, Relaxed);
        self.set_meters(&Meters::default());
    }

    fn is_stale(&self, now_ms: u64) -> bool {
        let updated = self.updated_ms.load(Relaxed);
        updated > now_ms || now_ms - updated > STALE_AFTER_MS
    }

    /// The [`crate::endpoint_key`] this slot reports on, 0 when free. A
    /// window that found the file of another layout clears every slot, so
    /// an APO checks that its slot is still its own.
    pub fn endpoint(&self) -> u64 {
        self.endpoint.load(Acquire)
    }

    /// The format of the device's mix.
    pub fn set_format(&self, sample_rate: u32, channels: u32) {
        self.sample_rate.store(sample_rate, Relaxed);
        self.channels.store(channels, Relaxed);
    }

    /// The delays on the way through: the processing's in frames, the
    /// hosted effect's in microseconds.
    pub fn set_latency(&self, latency_frames: u32, hosted_latency_us: u32) {
        self.latency_frames.store(latency_frames, Relaxed);
        self.hosted_latency_us.store(hosted_latency_us, Relaxed);
    }

    /// Replaces the [`flags`].
    pub fn set_flags(&self, flags: u32) {
        self.flags.store(flags, Relaxed);
    }

    /// Publishes the meters.
    pub fn set_meters(&self, m: &Meters) {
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
            slot.store(v.to_bits(), Relaxed);
        }
    }

    /// Counts `frames` more frames as processed, at `now_ms`.
    pub fn advance(&self, frames: u64, now_ms: u64) {
        self.frames.fetch_add(frames, Relaxed);
        self.updated_ms.store(now_ms, Release);
    }

    /// What the slot says now. Fields written at different moments may be
    /// from consecutive reports; for display that does not matter.
    pub fn read(&self) -> SlotState {
        let m: [f32; METER_FIELDS] = std::array::from_fn(|i| f32::from_bits(self.meters[i].load(Relaxed)));
        SlotState {
            updated_ms: self.updated_ms.load(Acquire),
            frames: self.frames.load(Relaxed),
            sample_rate: self.sample_rate.load(Relaxed),
            channels: self.channels.load(Relaxed),
            latency_frames: self.latency_frames.load(Relaxed),
            hosted_latency_us: self.hosted_latency_us.load(Relaxed),
            flags: self.flags.load(Relaxed),
            pid: self.pid.load(Relaxed),
            meters: Meters {
                input_lufs: m[0],
                output_lufs: m[1],
                input_peak_db: m[2],
                output_peak_db: m[3],
                leveler_gain_db: m[4],
                compressor_gain_db: m[5],
                limiter_gain_db: m[6],
                speech: m[7] != 0.0,
                dialogue_boost_db: m[8],
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use sounds_good_dsp::Preset;

    use super::*;

    fn region() -> Box<Region> {
        let r = Box::<Region>::default();
        r.initialize();
        r
    }

    #[test]
    fn layout_is_what_both_sides_expect() {
        // A change here is a change of layout: raise LAYOUT_VERSION.
        assert_eq!(std::mem::size_of::<Control>(), 104);
        assert_eq!(std::mem::size_of::<Slot>(), 108 + 4);
        assert_eq!(std::mem::size_of::<Region>(), 8 + 104 + SLOTS * 112);
        assert_eq!(std::mem::align_of::<Region>(), 8);
    }

    #[test]
    fn raw_memory_is_checked() {
        let mut words = vec![0u64; FILE_SIZE / 8];
        let ptr = words.as_mut_ptr().cast::<u8>();
        // SAFETY: the vector outlives the views and is only used through them.
        unsafe {
            assert!(Region::from_raw(ptr, FILE_SIZE).is_some());
            assert!(Region::from_raw(ptr, 64).is_none());
            assert!(Region::from_raw(ptr.add(4), FILE_SIZE - 8).is_none());
            assert!(Region::from_raw(std::ptr::null_mut(), FILE_SIZE).is_none());
            let r = Region::from_raw(ptr, FILE_SIZE).unwrap();
            assert!(!r.is_valid());
            assert_eq!(r.version(), None);
            r.initialize();
            assert!(r.is_valid());
            assert_eq!(r.version(), Some(LAYOUT_VERSION));
        }
    }

    #[test]
    fn initialize_clears_a_foreign_layout_and_keeps_its_own() {
        let r = region();
        r.control.write_params(&Params::preset(Preset::Night));
        r.initialize();
        assert_eq!(r.control.read_params(), Some(Params::preset(Preset::Night)));
        // Pretend it was written by another version.
        r.version.store(LAYOUT_VERSION + 1, Relaxed);
        assert!(!r.is_valid());
        assert_eq!(r.version(), Some(LAYOUT_VERSION + 1));
        r.initialize();
        assert!(r.is_valid());
        assert_eq!(r.control.generation(), 0);
    }

    #[test]
    fn settings_round_trip() {
        let r = region();
        assert_eq!(r.control.read_params(), None, "never written");
        for preset in Preset::ALL {
            let p = Params {
                enabled: preset != Preset::Gentle,
                target_lufs: -17.0,
                ..Params::preset(preset)
            };
            let before = r.control.generation();
            r.control.write_params(&p);
            assert_ne!(r.control.generation(), before);
            assert_eq!(r.control.read_params(), Some(p));
        }
    }

    #[test]
    fn settings_caught_mid_write_are_not_read() {
        let r = region();
        r.control.write_params(&Params::default());
        r.control.toggle_writing();
        assert_eq!(r.control.read_params(), None);
        // A writer that died midway does not stop the next one.
        r.control.write_params(&Params::preset(Preset::Night));
        assert_eq!(r.control.read_params(), Some(Params::preset(Preset::Night)));
    }

    #[test]
    fn settings_are_never_read_half_written() {
        let r: Arc<Region> = Arc::new(Region::default());
        r.initialize();
        let a = Params::preset(Preset::Leveling);
        let b = Params::preset(Preset::Night);
        r.control.write_params(&a);
        let done = Arc::new(AtomicBool::new(false));
        let writer = {
            let (r, done) = (r.clone(), done.clone());
            std::thread::spawn(move || {
                for i in 0..200_000 {
                    r.control.write_params(if i % 2 == 0 { &a } else { &b });
                }
                done.store(true, Relaxed);
            })
        };
        let mut seen = 0;
        while !done.load(Relaxed) {
            if let Some(p) = r.control.read_params() {
                assert!(p == a || p == b, "a mix of two settings: {p:?}");
                seen += 1;
            }
        }
        writer.join().unwrap();
        assert!(seen > 0);
    }

    #[test]
    fn the_window_is_present_while_it_beats() {
        let r = region();
        let c = &r.control;
        assert!(!c.app_present(10_000));
        c.beat(10_000, 42);
        assert_eq!(c.app_pid(), 42);
        assert!(c.app_present(10_000));
        assert!(c.app_present(10_000 + PRESENT_FOR_MS));
        assert!(!c.app_present(10_001 + PRESENT_FOR_MS));
        // A beat from before a restart of the computer.
        c.beat(5_000_000, 42);
        assert!(!c.app_present(1_000));
        c.beat(20_000, 42);
        c.detach();
        assert!(!c.app_present(20_000));
    }

    #[test]
    fn volume_is_kept_in_range() {
        let r = region();
        r.control.set_volume_db(-12.0);
        assert_eq!(r.control.volume_db(), -12.0);
        for (wild, sane) in [(6.0, 0.0), (-90.0, -60.0), (f32::NAN, 0.0), (f32::NEG_INFINITY, 0.0)] {
            r.control.set_volume_db(wild);
            assert_eq!(r.control.volume_db(), sane, "{wild}");
        }
    }

    #[test]
    fn slots_are_claimed_found_and_reclaimed() {
        let r = region();
        let first = r.claim(11, 1_000, 7).unwrap() as *const Slot;
        assert!(std::ptr::eq(r.claim(11, 2_000, 7).unwrap(), first));
        assert!(std::ptr::eq(r.find(11).unwrap(), first));
        let second = r.claim(22, 2_000, 7).unwrap() as *const Slot;
        assert!(!std::ptr::eq(first, second));
        assert!(r.find(33).is_none());

        // Fill the rest; then there is no room until one goes stale.
        for key in 100..100 + SLOTS as u64 - 2 {
            r.claim(key, 2_000, 7).unwrap();
        }
        assert!(r.claim(999, 3_000, 7).is_none());
        r.find(22).unwrap().advance(480, 3_000);
        let later = 2_001 + STALE_AFTER_MS;
        // Endpoint 11 last reported at 2 000 and is stale by now; 22 is not.
        let taken = r.claim(999, later, 7).unwrap();
        assert!(std::ptr::eq(taken, first));
        assert!(r.find(11).is_none());
        assert_eq!(taken.read().frames, 0);
        assert!(r.find(22).is_some());
    }

    #[test]
    fn a_foreign_layout_gets_no_slot() {
        let r = Box::<Region>::default();
        assert!(r.claim(11, 0, 1).is_none());
    }

    #[test]
    fn slots_report_what_was_written() {
        let r = region();
        let slot = r.claim(5, 100, 1234).unwrap();
        slot.set_format(48_000, 6);
        slot.set_latency(72, 500);
        slot.set_flags(flags::PROCESSING | flags::HOSTING);
        let m = Meters {
            input_lufs: -30.0,
            output_lufs: -20.0,
            input_peak_db: -12.0,
            output_peak_db: -3.0,
            leveler_gain_db: 8.5,
            compressor_gain_db: -1.0,
            limiter_gain_db: -0.5,
            speech: true,
            dialogue_boost_db: 2.0,
        };
        slot.set_meters(&m);
        slot.advance(480, 150);
        slot.advance(480, 160);
        assert_eq!(
            slot.read(),
            SlotState {
                updated_ms: 160,
                frames: 960,
                sample_rate: 48_000,
                channels: 6,
                latency_frames: 72,
                hosted_latency_us: 500,
                flags: flags::PROCESSING | flags::HOSTING,
                pid: 1234,
                meters: m,
            }
        );
    }
}
