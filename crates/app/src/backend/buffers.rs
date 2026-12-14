//! Processing for hosts that hand over raw lists of sample buffers.
//!
//! Core Audio gives an IO callback one list of input buffers and one list of
//! output buffers. Each buffer carries one or more interleaved channels, and a
//! device may spread its channels over several buffers. This module turns that
//! into the interleaved blocks the processor works on and back.
//!
//! It is kept free of any platform API so that the pointer handling is
//! covered by the tests on every platform.

use std::ffi::c_void;

use sounds_good_dsp::{db_to_lin, Processor};

use crate::bridge::{CaptureSide, PlaybackSide};
use crate::shared::{AudioLink, SmoothGain};

/// One buffer of interleaved 32-bit float samples. Layout-compatible with
/// Core Audio's `AudioBuffer`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawBuffer {
    /// Interleaved channels in this buffer.
    pub channels: u32,
    /// Size of the data in bytes.
    pub bytes: u32,
    /// The samples, or null when the stream is switched off.
    pub data: *mut c_void,
}

const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();

impl RawBuffer {
    fn is_usable(&self) -> bool {
        !self.data.is_null() && self.channels > 0
    }

    /// Whole frames held by the buffer.
    fn frames(&self) -> usize {
        if self.is_usable() {
            self.bytes as usize / (SAMPLE_BYTES * self.channels as usize)
        } else {
            0
        }
    }
}

/// The buffers at the end of `input` that together carry exactly `channels`
/// channels, or nothing if the end of the list does not add up to that.
///
/// A tap's audio comes after the input streams of the hardware (a headset's
/// microphone, say), so it is looked for from the back.
pub fn trailing(input: &[RawBuffer], channels: usize) -> &[RawBuffer] {
    let mut missing = channels;
    let mut first = input.len();
    while missing > 0 && first > 0 {
        let buffer = &input[first - 1];
        let n = buffer.channels as usize;
        if !buffer.is_usable() || n > missing {
            return &[];
        }
        missing -= n;
        first -= 1;
    }
    if missing == 0 {
        &input[first..]
    } else {
        &[]
    }
}

/// Frames available in every one of `buffers`.
pub fn common_frames(buffers: &[RawBuffer]) -> usize {
    buffers
        .iter()
        .filter(|b| b.is_usable())
        .map(RawBuffer::frames)
        .min()
        .unwrap_or(0)
}

/// Copies `frames` frames starting at `first_frame` from `buffers` into the
/// interleaved `block` of `channels` channels.
///
/// # Safety
/// Every usable buffer must point to at least `bytes` bytes of readable,
/// `f32`-aligned memory, and hold at least `first_frame + frames` frames.
unsafe fn gather(buffers: &[RawBuffer], first_frame: usize, frames: usize, block: &mut [f32], channels: usize) {
    let mut channel = 0;
    for buffer in buffers.iter().filter(|b| b.is_usable()) {
        let n = buffer.channels as usize;
        // SAFETY: guaranteed by the caller.
        let samples = unsafe { std::slice::from_raw_parts(buffer.data as *const f32, buffer.frames() * n) };
        let samples = &samples[first_frame * n..(first_frame + frames) * n];
        for c in 0..n {
            if channel + c >= channels {
                break;
            }
            for (frame, source) in block.chunks_exact_mut(channels).zip(samples.chunks_exact(n)) {
                frame[channel + c] = source[c];
            }
        }
        channel += n;
    }
}

/// Writes the interleaved `block` to `buffers`, channel by channel in order.
/// A mono block goes to the first two channels; channels the block does not
/// have are left alone (the caller silences everything beforehand).
///
/// # Safety
/// Every usable buffer must point to at least `bytes` bytes of writable,
/// `f32`-aligned memory that nothing else accesses during the call, and hold
/// at least `first_frame + frames` frames.
unsafe fn scatter(block: &[f32], channels: usize, buffers: &[RawBuffer], first_frame: usize, frames: usize) {
    let mut channel = 0;
    for buffer in buffers.iter().filter(|b| b.is_usable()) {
        let n = buffer.channels as usize;
        // SAFETY: guaranteed by the caller.
        let samples = unsafe { std::slice::from_raw_parts_mut(buffer.data as *mut f32, buffer.frames() * n) };
        let samples = &mut samples[first_frame * n..(first_frame + frames) * n];
        for c in 0..n {
            let source = match channel + c {
                i if i < channels => i,
                1 if channels == 1 => 0,
                _ => continue,
            };
            for (target, frame) in samples.chunks_exact_mut(n).zip(block.chunks_exact(channels)) {
                target[c] = frame[source];
            }
        }
        channel += n;
    }
}

/// Fills every buffer with silence.
///
/// # Safety
/// Every non-null buffer must point to `bytes` writable bytes.
unsafe fn silence(buffers: &[RawBuffer]) {
    for buffer in buffers.iter().filter(|b| !b.data.is_null()) {
        // SAFETY: guaranteed by the caller.
        unsafe { std::ptr::write_bytes(buffer.data as *mut u8, 0, buffer.bytes as usize) };
    }
}

/// Something that handles one IO cycle of a device.
pub trait Cycle {
    /// # Safety
    /// Every non-null buffer must point to `bytes` bytes of `f32`-aligned
    /// memory, readable for `input` and writable for `output`, and no output
    /// buffer may overlap any other buffer.
    unsafe fn cycle(&mut self, input: &[RawBuffer], output: &[RawBuffer]);
}

/// Runs the processor between an input and an output buffer list within one
/// IO cycle. Nothing here allocates, locks or blocks.
pub struct Renderer {
    link: AudioLink,
    processor: Processor,
    volume: SmoothGain,
    block: Vec<f32>,
    channels: usize,
}

/// Frames processed per pass; larger cycles are handled in several passes.
const BLOCK_FRAMES: usize = 4096;

impl Renderer {
    pub fn new(link: AudioLink, sample_rate: f32, channels: usize) -> Self {
        Self {
            link,
            processor: Processor::new(sample_rate, channels),
            volume: SmoothGain::new(sample_rate),
            block: vec![0.0; BLOCK_FRAMES * channels],
            channels,
        }
    }

    /// Processes one IO cycle: the last buffers of `input` that carry our
    /// channel count are the source, `output` receives the result. Whatever
    /// cannot be filled is silent.
    ///
    /// # Safety
    /// Every non-null buffer must point to `bytes` bytes of `f32`-aligned
    /// memory, readable for `input` and writable for `output`, and no output
    /// buffer may overlap any other buffer.
    pub unsafe fn render(&mut self, input: &[RawBuffer], output: &[RawBuffer]) {
        // SAFETY: guaranteed by the caller.
        unsafe { silence(output) };
        let source = trailing(input, self.channels);
        let frames = common_frames(source).min(common_frames(output));
        let app_volume = db_to_lin(self.link.shared().volume_db());

        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK_FRAMES);
            let block = &mut self.block[..n * self.channels];
            // SAFETY: `done + n <= frames`, which every buffer holds.
            unsafe { gather(source, done, n, block, self.channels) };

            self.link.sync(&mut self.processor);
            self.processor.process(block);
            self.link.publish(&self.processor, 0.0);
            self.volume.apply(block, self.channels, app_volume);

            // SAFETY: as above.
            unsafe { scatter(block, self.channels, output, done, n) };
            done += n;
        }
    }

    #[cfg(test)]
    pub fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }
}

impl Cycle for Renderer {
    unsafe fn cycle(&mut self, input: &[RawBuffer], output: &[RawBuffer]) {
        // SAFETY: same contract.
        unsafe { self.render(input, output) }
    }
}

/// Capture half for hosts that deliver input and take output in separate
/// callbacks: hands the last buffers of each input cycle to a [`CaptureSide`].
pub struct Feeder {
    side: CaptureSide,
    block: Vec<f32>,
    channels: usize,
}

impl Feeder {
    pub fn new(side: CaptureSide, channels: usize) -> Self {
        Self {
            side,
            block: vec![0.0; BLOCK_FRAMES * channels],
            channels,
        }
    }
}

impl Cycle for Feeder {
    unsafe fn cycle(&mut self, input: &[RawBuffer], output: &[RawBuffer]) {
        // SAFETY: guaranteed by the caller.
        unsafe { silence(output) };
        let source = trailing(input, self.channels);
        let frames = common_frames(source);
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK_FRAMES);
            let block = &mut self.block[..n * self.channels];
            // SAFETY: `done + n <= frames`, which every buffer holds.
            unsafe { gather(source, done, n, block, self.channels) };
            self.side.push(block, |s| s);
            done += n;
        }
    }
}

/// Playback half: fills each output cycle from a [`PlaybackSide`], which
/// does the processing.
pub struct Drain {
    side: PlaybackSide,
    block: Vec<f32>,
    channels: usize,
}

impl Drain {
    pub fn new(side: PlaybackSide, channels: usize) -> Self {
        Self {
            side,
            block: vec![0.0; BLOCK_FRAMES * channels],
            channels,
        }
    }
}

impl Cycle for Drain {
    unsafe fn cycle(&mut self, _input: &[RawBuffer], output: &[RawBuffer]) {
        // SAFETY: guaranteed by the caller.
        unsafe { silence(output) };
        let frames = common_frames(output);
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK_FRAMES);
            let block = &mut self.block[..n * self.channels];
            self.side.render(block);
            // SAFETY: `done + n <= frames`, which every buffer holds.
            unsafe { scatter(block, self.channels, output, done, n) };
            done += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sounds_good_dsp::Params;

    use super::*;
    use crate::shared::Shared;

    /// Owns sample memory and describes it as a [`RawBuffer`].
    struct Owned {
        samples: Vec<f32>,
        channels: u32,
    }

    impl Owned {
        fn new(channels: u32, frames: usize) -> Self {
            Self {
                samples: vec![0.0; channels as usize * frames],
                channels,
            }
        }

        fn filled(channels: u32, frames: usize, f: impl Fn(usize, usize) -> f32) -> Self {
            let mut me = Self::new(channels, frames);
            for (i, frame) in me.samples.chunks_exact_mut(channels as usize).enumerate() {
                for (c, s) in frame.iter_mut().enumerate() {
                    *s = f(i, c);
                }
            }
            me
        }

        fn raw(&mut self) -> RawBuffer {
            RawBuffer {
                channels: self.channels,
                bytes: (self.samples.len() * SAMPLE_BYTES) as u32,
                data: self.samples.as_mut_ptr().cast(),
            }
        }
    }

    const OFF: RawBuffer = RawBuffer {
        channels: 2,
        bytes: 0,
        data: std::ptr::null_mut(),
    };

    fn renderer(channels: usize, enabled: bool) -> Renderer {
        let params = Params {
            enabled,
            ..Params::default()
        };
        let shared = Arc::new(Shared::new(&params, 0.0));
        let mut r = Renderer::new(AudioLink::new(shared), 48_000.0, channels);
        // Let the switch to bypass finish fading before a test looks.
        let mut quiet_in = Owned::new(channels as u32, 4800);
        let mut quiet_out = Owned::new(channels as u32, 4800);
        unsafe { r.render(&[quiet_in.raw()], &[quiet_out.raw()]) };
        r
    }

    /// A value that identifies its frame and channel.
    fn mark(frame: usize, channel: usize) -> f32 {
        (frame as f32 + 1.0) * 1e-4 * if channel == 0 { 1.0 } else { -1.0 }
    }

    #[test]
    fn finds_the_tap_behind_hardware_inputs() {
        let mut mic = Owned::new(1, 8);
        let mut tap = Owned::new(2, 8);
        let list = [mic.raw(), tap.raw()];
        let found = trailing(&list, 2);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].data, list[1].data);

        // Switched-off hardware streams arrive without data.
        let list = [OFF, tap.raw()];
        assert_eq!(trailing(&list, 2).len(), 1);

        // One buffer per channel.
        let mut left = Owned::new(1, 8);
        let mut right = Owned::new(1, 8);
        let list = [mic.raw(), left.raw(), right.raw()];
        let found = trailing(&list, 2);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].data, list[1].data);
    }

    #[test]
    fn refuses_layouts_that_do_not_add_up() {
        let mut wide = Owned::new(4, 8);
        let mut mono = Owned::new(1, 8);
        assert!(trailing(&[wide.raw()], 2).is_empty());
        assert!(trailing(&[mono.raw()], 2).is_empty());
        assert!(trailing(&[], 2).is_empty());
        assert!(trailing(&[OFF], 2).is_empty());
        let mut tap = Owned::new(2, 8);
        assert!(trailing(&[tap.raw(), OFF], 2).is_empty());
    }

    #[test]
    fn bypass_is_the_input_delayed_by_the_look_ahead() {
        let frames = 512;
        let mut r = renderer(2, false);
        let delay = r.latency_frames();
        assert!(delay > 0 && delay < frames);
        let mut tap = Owned::filled(2, frames, mark);
        let mut out = Owned::new(2, frames);
        unsafe { r.render(&[tap.raw()], &[out.raw()]) };
        for (i, frame) in out.samples.chunks_exact(2).enumerate() {
            for (c, &s) in frame.iter().enumerate() {
                let expected = if i < delay { 0.0 } else { mark(i - delay, c) };
                assert_eq!(s, expected, "frame {i} channel {c}");
            }
        }
    }

    #[test]
    fn microphone_never_reaches_the_output() {
        let frames = 256;
        let mut r = renderer(2, false);
        let mut mic = Owned::filled(2, frames, |_, _| 0.9);
        let mut tap = Owned::new(2, frames);
        let mut out = Owned::filled(2, frames, |_, _| 0.5);
        unsafe { r.render(&[mic.raw(), tap.raw()], &[out.raw()]) };
        assert!(out.samples.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn missing_tap_gives_silence_not_stale_data() {
        let mut r = renderer(2, false);
        let mut out = Owned::filled(2, 64, |_, _| 0.5);
        unsafe { r.render(&[], &[out.raw()]) };
        assert!(out.samples.iter().all(|&s| s == 0.0));

        let mut out = Owned::filled(2, 64, |_, _| 0.5);
        unsafe { r.render(&[OFF], &[out.raw(), OFF]) };
        assert!(out.samples.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn split_and_interleaved_layouts_are_equivalent() {
        let frames = 300;
        let mut together = renderer(2, false);
        let mut tap = Owned::filled(2, frames, mark);
        let mut out = Owned::new(2, frames);
        unsafe { together.render(&[tap.raw()], &[out.raw()]) };

        let mut split = renderer(2, false);
        let mut left = Owned::filled(1, frames, |i, _| mark(i, 0));
        let mut right = Owned::filled(1, frames, |i, _| mark(i, 1));
        let mut out_left = Owned::new(1, frames);
        let mut out_right = Owned::new(1, frames);
        unsafe { split.render(&[left.raw(), right.raw()], &[out_left.raw(), out_right.raw()]) };

        for i in 0..frames {
            assert_eq!(out.samples[2 * i], out_left.samples[i]);
            assert_eq!(out.samples[2 * i + 1], out_right.samples[i]);
        }
    }

    #[test]
    fn extra_output_channels_stay_silent_and_mono_is_doubled() {
        let frames = 256;
        let mut r = renderer(2, false);
        let delay = r.latency_frames();
        let mut tap = Owned::filled(2, frames, mark);
        let mut out = Owned::filled(4, frames, |_, _| 0.5);
        unsafe { r.render(&[tap.raw()], &[out.raw()]) };
        let last = &out.samples[4 * (frames - 1)..];
        assert_eq!(last[0], mark(frames - 1 - delay, 0));
        assert_eq!(last[1], mark(frames - 1 - delay, 1));
        assert_eq!(&last[2..], &[0.0, 0.0]);

        let mut r = renderer(1, false);
        let mut tap = Owned::filled(1, frames, mark);
        let mut out = Owned::new(2, frames);
        unsafe { r.render(&[tap.raw()], &[out.raw()]) };
        let last = &out.samples[2 * (frames - 1)..];
        assert_eq!(last[0], mark(frames - 1 - delay, 0));
        assert_eq!(last[1], last[0]);
    }

    #[test]
    fn cycles_larger_than_a_block_are_processed_whole() {
        let frames = BLOCK_FRAMES * 2 + 123;
        let mut r = renderer(2, false);
        let delay = r.latency_frames();
        let mut tap = Owned::filled(2, frames, mark);
        let mut out = Owned::new(2, frames);
        unsafe { r.render(&[tap.raw()], &[out.raw()]) };
        for i in [
            delay,
            BLOCK_FRAMES - 1,
            BLOCK_FRAMES,
            2 * BLOCK_FRAMES + 100,
            frames - 1,
        ] {
            assert_eq!(out.samples[2 * i], mark(i - delay, 0), "frame {i}");
        }
    }

    #[test]
    fn shorter_input_fills_what_it_can() {
        let mut r = renderer(2, false);
        let mut tap = Owned::filled(2, 100, |_, _| 0.25);
        let mut out = Owned::filled(2, 160, |_, _| 0.5);
        unsafe { r.render(&[tap.raw()], &[out.raw()]) };
        assert!(out.samples[2 * 100..].iter().all(|&s| s == 0.0));
        assert!(out.samples[2 * 99] != 0.0);
    }

    #[test]
    fn processing_and_volume_are_applied() {
        let frames = 480;
        let params = Params::default();
        let shared = Arc::new(Shared::new(&params, -6.0));
        let mut r = Renderer::new(AudioLink::new(shared.clone()), 48_000.0, 2);
        let ceiling = db_to_lin(params.ceiling_db) * db_to_lin(-6.0);
        let mut peak = 0.0f32;
        for cycle in 0..200 {
            let mut tap = Owned::filled(2, frames, |i, _| {
                let t = (cycle * frames + i) as f32 / 48_000.0;
                (t * 440.0 * std::f32::consts::TAU).sin()
            });
            let mut out = Owned::new(2, frames);
            unsafe { r.render(&[tap.raw()], &[out.raw()]) };
            if cycle > 20 {
                peak = out.samples.iter().fold(peak, |m, s| m.max(s.abs()));
            }
        }
        assert!(peak > 0.0 && peak <= ceiling * 1.001, "peak {peak}, limit {ceiling}");
        assert!(shared.blocks.load(std::sync::atomic::Ordering::Relaxed) >= 200);
        assert!(shared.meters().leveler_gain_db < -1.0);
    }

    #[test]
    fn separate_capture_and_playback_carry_the_sound_across() {
        use crate::bridge::{bridge, BridgeConfig};

        let params = Params {
            enabled: false,
            ..Params::default()
        };
        let shared = Arc::new(Shared::new(&params, 0.0));
        let (capture, playback) = bridge(
            BridgeConfig {
                in_rate: 48_000,
                in_channels: 2,
                out_rate: 48_000,
                out_channels: 2,
                safety_ms: 2.0,
            },
            shared.clone(),
        );
        let mut feeder = Feeder::new(capture, 2);
        let mut drain = Drain::new(playback, 2);

        // A ramp in, behind a microphone buffer that must be ignored.
        let frames = 256;
        let step = 1e-5;
        let mut heard = Vec::new();
        for cycle in 0..400 {
            let mut mic = Owned::filled(1, frames, |_, _| 0.9);
            let mut tap = Owned::filled(2, frames, |i, c| {
                let v = (cycle * frames + i) as f32 * step;
                if c == 0 {
                    v
                } else {
                    -v
                }
            });
            unsafe { feeder.cycle(&[mic.raw(), tap.raw()], &[]) };
            let mut out = Owned::filled(2, frames, |_, _| 0.5);
            unsafe { drain.cycle(&[], &[out.raw()]) };
            heard.extend_from_slice(&out.samples);
        }
        // Once it flows, the output is the ramp itself, some frames late:
        // every frame continues the previous one, and left mirrors right.
        let tail = &heard[heard.len() - 2 * 20_000..];
        for pair in tail.chunks_exact(2).collect::<Vec<_>>().windows(2) {
            assert!((pair[1][0] - pair[0][0] - step).abs() < step * 0.05, "{pair:?}");
            assert_eq!(pair[0][0], -pair[0][1]);
        }
        assert!(tail[0] > 0.0 && tail[0] < 0.9);
        assert_eq!(shared.dropouts.load(std::sync::atomic::Ordering::Relaxed), 0);
        // The delay it reports is the look-ahead plus a few milliseconds of
        // buffer, not more.
        let delay_ms = shared.latency_us.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0;
        assert!((1.5..25.0).contains(&delay_ms), "{delay_ms} ms");
    }
}
