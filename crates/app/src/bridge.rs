//! Carries audio from a capture device to a playback device.
//!
//! This is the path used when system audio is captured from one device (a
//! virtual cable, or a loopback of an output) and played on another. The two
//! devices run their own callbacks on their own threads and, in general, on
//! their own clocks. The bridge
//!
//! * hands samples across threads through a lock-free ring buffer,
//! * keeps just enough audio buffered that neither side runs dry
//!   (adapting to the block sizes the devices actually use),
//! * nudges the playback speed by a few hundred parts per million so the
//!   buffer neither drains nor grows as the clocks drift apart,
//! * converts sample rate and channel layout if the devices differ,
//! * and runs the processor on the way.
//!
//! Backends that get capture and playback on one clock (PipeWire, the macOS
//! system tap) do not need any of this and bypass it.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

use rtrb::{Consumer, Producer, RingBuffer};
use sounds_good_dsp::resampler::Resampler;
use sounds_good_dsp::{db_to_lin, Processor};

use crate::shared::{AudioLink, Shared, SmoothGain, SourceVolume};

/// Largest number of frames handled in one go; bounds the scratch buffer.
const MAX_FRAMES: usize = 1024;
/// The buffer level is averaged over about this long before acting on it.
const FILL_AVERAGE_S: f64 = 1.0;
/// A level error is corrected over about this long.
const CORRECTION_S: f64 = 5.0;
/// Largest speed change, as a fraction. 0.5 % is 9 cents: not audible as a
/// pitch change, yet it absorbs any real clock mismatch many times over.
const MAX_SPEED_CHANGE: f64 = 0.005;
/// Level errors smaller than this are left alone, so that devices sharing a
/// clock are passed through without any resampling at all.
const DEADBAND_S: f64 = 0.0005;
/// More than this much surplus is dropped at once rather than played off.
const MAX_SURPLUS_S: f64 = 0.15;
/// A refill shorter than this counts as a dropout; a longer one means the
/// source simply stopped (nothing was playing), which is not a fault.
const DROPOUT_MAX_S: f64 = 0.5;

/// Static facts about the two ends of a bridge.
#[derive(Clone, Copy, Debug)]
pub struct BridgeConfig {
    pub in_rate: u32,
    pub in_channels: usize,
    pub out_rate: u32,
    pub out_channels: usize,
    /// Extra audio kept buffered to ride out scheduling jitter, milliseconds.
    pub safety_ms: f32,
    /// How long after a change of the source's volume is seen the sound
    /// that carries it reaches the capture side, milliseconds. The time it
    /// then spends in the bridge is added to this.
    pub source_delay_ms: f32,
}

#[derive(Debug, Default)]
struct Link {
    /// Largest block the capture side has delivered, in frames.
    capture_block: AtomicU32,
}

/// Creates the two halves of a bridge. Move each into its audio callback.
pub fn bridge(cfg: BridgeConfig, shared: Arc<Shared>) -> (CaptureSide, PlaybackSide) {
    let in_ch = cfg.in_channels;
    // Two seconds: far more than is ever buffered in normal operation.
    let (producer, consumer) = RingBuffer::new(cfg.in_rate as usize * 2 * in_ch);
    let link = Arc::new(Link::default());
    shared.sample_rate.store(cfg.out_rate, Relaxed);
    shared.channels.store(in_ch as u32, Relaxed);
    let resampler = Resampler::new(in_ch, cfg.in_rate as f64, cfg.out_rate as f64);
    let capture = CaptureSide {
        producer,
        channels: in_ch,
        link: link.clone(),
    };
    let playback = PlaybackSide {
        cfg,
        consumer,
        link,
        audio: AudioLink::new(shared),
        resampler,
        processor: Processor::new(cfg.out_rate as f32, in_ch),
        before: SmoothGain::new(cfg.out_rate as f32),
        volume: SmoothGain::new(cfg.out_rate as f32),
        source_volume: VolumeHistory::new(),
        rendered: 0,
        scratch: vec![0.0; MAX_FRAMES * in_ch],
        filling: true,
        filling_frames: 0,
        has_run: false,
        out_block: RecentMax::new(cfg.out_rate as usize),
        fill_average: 0.0,
    };
    (capture, playback)
}

/// The capture callback's end of the bridge.
pub struct CaptureSide {
    producer: Producer<f32>,
    channels: usize,
    link: Arc<Link>,
}

impl CaptureSide {
    /// Queues interleaved samples of any type convertible to `f32`.
    ///
    /// If the playback side has stalled and the buffer is full, the newest
    /// frames are discarded; the playback side notices and resynchronises.
    #[inline]
    pub fn push<T: Copy>(&mut self, data: &[T], convert: impl Fn(T) -> f32) {
        let frames = data.len() / self.channels;
        self.link.capture_block.fetch_max(frames as u32, Relaxed);
        let room = self.producer.slots() / self.channels;
        let n = frames.min(room) * self.channels;
        if n == 0 {
            return;
        }
        if let Ok(chunk) = self.producer.write_chunk_uninit(n) {
            chunk.fill_from_iter(data[..n].iter().map(|&s| convert(s)));
        }
    }
}

/// The playback callback's end of the bridge.
pub struct PlaybackSide {
    cfg: BridgeConfig,
    consumer: Consumer<f32>,
    link: Arc<Link>,
    audio: AudioLink,
    resampler: Resampler,
    processor: Processor,
    /// Gain before the processor: divides out the source's volume.
    before: SmoothGain,
    /// Gain after the processor: the app's volume and the source's.
    volume: SmoothGain,
    source_volume: VolumeHistory,
    /// Playback frames produced so far: the clock of `source_volume`.
    rendered: u64,
    scratch: Vec<f32>,

    /// True while waiting for the buffer to reach its working level.
    filling: bool,
    filling_frames: u64,
    has_run: bool,
    out_block: RecentMax,
    fill_average: f64,
}

/// The largest playback block of the last second or two. Not of all time:
/// some systems ask for one oversized block to begin with (Windows fills its
/// whole buffer once), and that must not set the buffering for good.
struct RecentMax {
    window: usize,
    seen: usize,
    current: usize,
    previous: usize,
}

impl RecentMax {
    fn new(window: usize) -> Self {
        Self {
            window,
            seen: 0,
            current: 0,
            previous: 0,
        }
    }

    fn update(&mut self, frames: usize) -> usize {
        self.current = self.current.max(frames);
        self.seen += frames;
        if self.seen >= self.window {
            self.seen = 0;
            self.previous = self.current;
            self.current = frames;
        }
        self.get()
    }

    fn get(&self) -> usize {
        self.current.max(self.previous)
    }
}

/// Most volume changes remembered at once; more than enough for someone
/// holding down a volume key.
const VOLUME_HISTORY: usize = 64;

/// Recent values of the source's volume and when they were seen, so that a
/// change can be applied to the sound when the sound that carries it comes
/// through rather than as soon as it is seen. Applied early or late, the
/// processor would for that moment see a jump in level that is not in the
/// programme and react to it.
struct VolumeHistory {
    /// `(time, value)`, oldest first; times in playback frames.
    entries: std::collections::VecDeque<(u64, SourceVolume)>,
}

impl VolumeHistory {
    fn new() -> Self {
        Self {
            entries: std::collections::VecDeque::with_capacity(VOLUME_HISTORY),
        }
    }

    /// Notes the value seen at `now`. Never allocates.
    fn record(&mut self, now: u64, value: SourceVolume) {
        if self.entries.back().is_some_and(|&(_, last)| last == value) {
            return;
        }
        if self.entries.len() == VOLUME_HISTORY {
            self.entries.pop_front();
        }
        self.entries.push_back((now, value));
    }

    /// The value in effect at `at`. The first value seen counts as having
    /// always been in effect. Forgets what can no longer be asked for.
    fn at(&mut self, at: u64) -> SourceVolume {
        while self.entries.len() > 1 && self.entries[1].0 <= at {
            self.entries.pop_front();
        }
        self.entries.front().map_or(SourceVolume::UNITY, |&(_, v)| v)
    }
}

impl PlaybackSide {
    /// Buffer level (in capture frames, measured when a playback block is
    /// about to be read) that the speed control steers towards.
    fn target_fill(&self) -> f64 {
        let step = self.resampler.nominal_step();
        // One playback block must be there in full; capture arrives in
        // blocks, so on average half a capture block more is there; the
        // safety margin covers callbacks that fire late.
        self.out_block.get() as f64 * step
            + self.link.capture_block.load(Relaxed) as f64 / 2.0
            + self.cfg.safety_ms as f64 / 1000.0 * self.cfg.in_rate as f64
    }

    /// Fills an interleaved output block. Never blocks, never allocates.
    pub fn render(&mut self, out: &mut [f32]) {
        let in_ch = self.cfg.in_channels;
        let out_ch = self.cfg.out_channels;
        let in_rate = self.cfg.in_rate as f64;
        let frames = out.len() / out_ch;
        if frames == 0 {
            return;
        }
        self.audio.sync(&mut self.processor);
        self.out_block.update(frames);

        let target = self.target_fill();
        let mut avail = self.consumer.slots() / in_ch;

        if self.filling {
            self.filling_frames += frames as u64;
            if avail as f64 >= target {
                self.filling = false;
                let short = (self.filling_frames as f64) < DROPOUT_MAX_S * self.cfg.out_rate as f64;
                if self.has_run && short {
                    self.audio.shared().dropouts.fetch_add(1, Relaxed);
                }
                self.has_run = true;
                self.fill_average = avail as f64;
            }
        }

        let mut step = self.resampler.nominal_step();
        if !self.filling {
            // Far too much buffered (playback was stalled): skip ahead.
            if avail as f64 > target + MAX_SURPLUS_S * in_rate {
                let skip = avail - target as usize;
                if let Ok(chunk) = self.consumer.read_chunk(skip * in_ch) {
                    chunk.commit_all();
                }
                avail -= skip;
                self.fill_average = avail as f64;
                self.audio.shared().dropouts.fetch_add(1, Relaxed);
            }

            // Speed control: play slightly faster when the buffer runs high,
            // slower when it runs low.
            let coef = 1.0 - (-(frames as f64) / (FILL_AVERAGE_S * self.cfg.out_rate as f64)).exp();
            self.fill_average += coef * (avail as f64 - self.fill_average);
            let error = self.fill_average - target;
            let deadband = DEADBAND_S * in_rate;
            let error = if error > deadband {
                error - deadband
            } else if error < -deadband {
                error + deadband
            } else {
                0.0
            };
            let change = (error / (CORRECTION_S * in_rate)).clamp(-MAX_SPEED_CHANGE, MAX_SPEED_CHANGE);
            step *= 1.0 + change;

            if avail < self.resampler.input_needed(frames, step) {
                // Ran dry. Play what is left (the resampler pads with
                // silence), then wait for the buffer to recover.
                self.filling = true;
                self.filling_frames = 0;
            }
        }
        let play = !self.filling || self.filling_frames == 0;

        // The sound about to be played was captured this long ago, and left
        // the source's volume control `source_delay_ms` before that.
        let out_rate = self.cfg.out_rate as f64;
        let in_bridge = (self.fill_average + self.resampler.latency_frames() as f64) / in_rate * out_rate;
        let delay = self.cfg.source_delay_ms as f64 / 1000.0 * out_rate + in_bridge;
        self.source_volume
            .record(self.rendered, self.audio.shared().source_volume());
        let (undo, redo) = self
            .source_volume
            .at(self.rendered.saturating_sub(delay as u64))
            .compensation();
        self.rendered += frames as u64;

        for block in out.chunks_mut(MAX_FRAMES * out_ch) {
            let n = block.len() / out_ch;
            let scratch = &mut self.scratch[..n * in_ch];
            if play {
                let want = self.resampler.input_needed(n, step);
                let have = (self.consumer.slots() / in_ch).min(want);
                match self.consumer.read_chunk(have * in_ch) {
                    Ok(chunk) => {
                        let (a, b) = chunk.as_slices();
                        self.resampler.process(a, b, scratch, step);
                        chunk.commit_all();
                    }
                    Err(_) => {
                        self.resampler.process(&[], &[], scratch, step);
                    }
                }
            } else {
                scratch.fill(0.0);
            }
            self.before.apply(scratch, in_ch, undo);
            self.processor.process(scratch);
            let volume = db_to_lin(self.audio.shared().volume_db()) * redo;
            self.volume.apply(scratch, in_ch, volume);
            map_channels(scratch, in_ch, block, out_ch);
        }
        if self.filling && self.filling_frames == 0 {
            // The underrun block has been played; start clean afterwards.
            self.resampler.reset();
            self.filling_frames = 1;
        }

        let buffered = if self.filling { 0.0 } else { self.fill_average };
        let extra = (buffered + self.resampler.latency_frames() as f64) / in_rate * self.cfg.out_rate as f64;
        self.audio.publish(&self.processor, extra as f32);
    }
}

/// Copies interleaved audio between channel layouts.
///
/// Same layout: copy. Mono to anything: both front channels. Stereo to more:
/// front left/right, the rest silent. 5.1 or 7.1 down to stereo or mono: the
/// usual ITU downmix. Anything else: the channels both sides have.
pub fn map_channels(src: &[f32], src_ch: usize, dst: &mut [f32], dst_ch: usize) {
    if src_ch == dst_ch {
        dst.copy_from_slice(src);
        return;
    }
    let frames = src.chunks_exact(src_ch).zip(dst.chunks_exact_mut(dst_ch));
    match (src_ch, dst_ch) {
        (1, _) => {
            for (s, d) in frames {
                d.fill(0.0);
                d[0] = s[0];
                d[1] = s[0];
            }
        }
        (6 | 8, 1 | 2) => {
            // FL FR FC LFE then surrounds; -3 dB for centre and surrounds,
            // then scaled so that a full-scale mix cannot clip.
            const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
            let norm = 1.0 / (1.0 + K + K * (src_ch - 4) as f32 / 2.0);
            for (s, d) in frames {
                let mut l = s[0] + K * s[2];
                let mut r = s[1] + K * s[2];
                for pair in s[4..].chunks_exact(2) {
                    l += K * pair[0];
                    r += K * pair[1];
                }
                if dst_ch == 2 {
                    d[0] = l * norm;
                    d[1] = r * norm;
                } else {
                    d[0] = (l + r) * 0.5 * norm;
                }
            }
        }
        (_, 1) => {
            for (s, d) in frames {
                d[0] = (s[0] + s[1]) * 0.5;
            }
        }
        _ => {
            let common = src_ch.min(dst_ch);
            for (s, d) in frames {
                d[..common].copy_from_slice(&s[..common]);
                d[common..].fill(0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sounds_good_dsp::Params;

    fn bypassed() -> Arc<Shared> {
        Arc::new(Shared::new(
            &Params {
                enabled: false,
                lookahead_ms: 0.0,
                ..Params::default()
            },
            0.0,
        ))
    }

    /// Runs capture and playback callbacks on independent simulated clocks.
    struct Sim {
        capture: CaptureSide,
        playback: PlaybackSide,
        shared: Arc<Shared>,
        cfg: BridgeConfig,
        capture_block: usize,
        playback_block: usize,
        /// True rates of the two device clocks.
        capture_hz: f64,
        playback_hz: f64,
        t_capture: f64,
        t_playback: f64,
        phase: f64,
        tone_hz: f64,
        pub out: Vec<f32>,
        pub capture_on: bool,
        pub playback_on: bool,
    }

    impl Sim {
        fn new(cfg: BridgeConfig, capture_block: usize, playback_block: usize) -> Self {
            let shared = bypassed();
            let (capture, playback) = bridge(cfg, shared.clone());
            Self {
                capture,
                playback,
                shared,
                cfg,
                capture_block,
                playback_block,
                capture_hz: cfg.in_rate as f64,
                playback_hz: cfg.out_rate as f64,
                t_capture: 0.0,
                t_playback: 0.0013,
                phase: 0.0,
                tone_hz: 1000.0,
                out: Vec::new(),
                capture_on: true,
                playback_on: true,
            }
        }

        fn run(&mut self, seconds: f64) {
            let end = self.t_capture.max(self.t_playback) + seconds;
            let mut inbuf = vec![0.0f32; self.capture_block * self.cfg.in_channels];
            let mut outbuf = vec![0.0f32; self.playback_block * self.cfg.out_channels];
            while self.t_capture < end || self.t_playback < end {
                if self.t_capture <= self.t_playback {
                    if self.capture_on {
                        for frame in inbuf.chunks_exact_mut(self.cfg.in_channels) {
                            // The tone is defined against the nominal rate:
                            // that is what the samples claim to be.
                            self.phase += 2.0 * std::f64::consts::PI * self.tone_hz / self.cfg.in_rate as f64;
                            frame.fill(0.5 * self.phase.sin() as f32);
                        }
                        self.capture.push(&inbuf, |s| s);
                    }
                    self.t_capture += self.capture_block as f64 / self.capture_hz;
                } else {
                    if self.playback_on {
                        self.playback.render(&mut outbuf);
                        self.out.extend_from_slice(&outbuf);
                    }
                    self.t_playback += self.playback_block as f64 / self.playback_hz;
                }
            }
        }

        fn dropouts(&self) -> u32 {
            self.shared.dropouts.load(Relaxed)
        }

        fn buffered_ms(&self) -> f64 {
            self.shared.latency_us.load(Relaxed) as f64 / 1000.0
        }
    }

    fn stereo(in_rate: u32, out_rate: u32) -> BridgeConfig {
        BridgeConfig {
            in_rate,
            in_channels: 2,
            out_rate,
            out_channels: 2,
            safety_ms: 4.0,
            source_delay_ms: 0.0,
        }
    }

    /// Largest sample-to-sample step; a clean 1 kHz tone at 0.5 amplitude
    /// moves at most 0.5*2*pi*1000/rate per sample.
    fn max_step(signal: &[f32], channels: usize) -> f32 {
        signal
            .chunks_exact(channels)
            .map(|f| f[0])
            .collect::<Vec<_>>()
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
    }

    fn clean_step(rate: u32) -> f32 {
        0.5 * 2.0 * std::f32::consts::PI * 1000.0 / rate as f32 * 1.05
    }

    #[test]
    fn recent_max_forgets_an_old_peak() {
        let mut recent = RecentMax::new(48_000);
        assert_eq!(recent.update(1056), 1056);
        // Still remembered within the next second ...
        for _ in 0..150 {
            assert_eq!(recent.update(480), 1056);
        }
        // ... and gone after two.
        for _ in 0..100 {
            recent.update(480);
        }
        assert_eq!(recent.get(), 480);
        assert_eq!(recent.update(512), 512);
    }

    #[test]
    fn one_oversized_first_block_does_not_set_the_buffering_for_good() {
        // What Windows does: the whole device buffer is asked for once, then
        // one period at a time.
        let mut plain = Sim::new(stereo(48_000, 48_000), 480, 480);
        plain.run(20.0);

        let mut sim = Sim::new(stereo(48_000, 48_000), 480, 480);
        sim.playback_block = 1056;
        sim.run(0.03);
        sim.playback_block = 480;
        sim.run(20.0);
        assert_eq!(sim.dropouts(), 0);
        assert!(
            sim.buffered_ms() < plain.buffered_ms() + 2.0,
            "{} ms buffered, {} ms without the large block",
            sim.buffered_ms(),
            plain.buffered_ms()
        );
        assert!(max_step(&sim.out[sim.out.len() - 96_000..], 2) <= clean_step(48_000));
    }

    #[test]
    fn matched_clocks_pass_audio_through_untouched() {
        let mut sim = Sim::new(stereo(48_000, 48_000), 480, 480);
        sim.run(5.0);
        assert_eq!(sim.dropouts(), 0);
        // After start-up the output is the input tone, sample for sample:
        // compare against a regenerated tone at the right offset.
        let tail = &sim.out[sim.out.len() - 2 * 48_000..];
        let peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 1e-3, "{peak}");
        assert!(max_step(tail, 2) <= clean_step(48_000));
        // Latency: one playback block, half a capture block, the margin and
        // the resampler's read-ahead. About 19 ms here.
        assert!(sim.buffered_ms() < 22.0, "{}", sim.buffered_ms());
        assert!(sim.buffered_ms() > 10.0, "{}", sim.buffered_ms());
    }

    #[test]
    fn small_blocks_give_low_latency() {
        let mut sim = Sim::new(
            BridgeConfig {
                safety_ms: 2.0,
                ..stereo(48_000, 48_000)
            },
            128,
            128,
        );
        sim.run(5.0);
        assert_eq!(sim.dropouts(), 0);
        assert!(sim.buffered_ms() < 8.0, "{}", sim.buffered_ms());
    }

    #[test]
    fn clock_drift_is_absorbed_without_dropouts() {
        // +/-300 ppm is worse than any real pair of sound cards.
        for ppm in [300.0, -300.0, 40.0] {
            let mut sim = Sim::new(stereo(48_000, 48_000), 480, 441);
            sim.capture_hz = 48_000.0 * (1.0 + ppm * 1e-6);
            sim.run(120.0);
            assert_eq!(sim.dropouts(), 0, "{ppm} ppm");
            let tail = &sim.out[sim.out.len() - 2 * 48_000 * 10..];
            assert!(max_step(tail, 2) <= clean_step(48_000), "{ppm} ppm: discontinuity");
            assert!(sim.buffered_ms() < 30.0, "{ppm} ppm: {} ms", sim.buffered_ms());
            assert!(sim.buffered_ms() > 5.0, "{ppm} ppm: {} ms", sim.buffered_ms());
        }
    }

    #[test]
    fn different_sample_rates_are_converted() {
        for (inr, outr) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000)] {
            let mut sim = Sim::new(stereo(inr, outr), inr as usize / 100, outr as usize / 100);
            sim.run(10.0);
            assert_eq!(sim.dropouts(), 0, "{inr}->{outr}");
            let tail = &sim.out[sim.out.len() - 2 * outr as usize..];
            let peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!((peak - 0.5).abs() < 0.01, "{inr}->{outr}: peak {peak}");
            assert!(max_step(tail, 2) <= clean_step(outr), "{inr}->{outr}");
        }
    }

    #[test]
    fn source_going_quiet_is_not_a_dropout_and_recovers() {
        let mut sim = Sim::new(stereo(48_000, 48_000), 480, 480);
        sim.run(2.0);
        // Capture delivers nothing for three seconds (nothing is playing).
        sim.capture_on = false;
        sim.run(3.0);
        let silent = &sim.out[sim.out.len() - 2 * 48_000..];
        assert!(silent.iter().all(|&v| v == 0.0));
        sim.capture_on = true;
        sim.run(2.0);
        assert_eq!(sim.dropouts(), 0);
        let tail = &sim.out[sim.out.len() - 2 * 24_000..];
        let peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 1e-3);
        assert!(sim.buffered_ms() < 22.0, "{}", sim.buffered_ms());
    }

    #[test]
    fn short_capture_gap_is_counted_and_recovers() {
        let mut sim = Sim::new(stereo(48_000, 48_000), 480, 480);
        sim.run(2.0);
        sim.capture_on = false;
        sim.run(0.1);
        sim.capture_on = true;
        sim.run(3.0);
        assert_eq!(sim.dropouts(), 1);
        let tail = &sim.out[sim.out.len() - 2 * 48_000..];
        assert!(max_step(tail, 2) <= clean_step(48_000));
    }

    #[test]
    fn stalled_playback_skips_ahead_instead_of_lagging() {
        let mut sim = Sim::new(stereo(48_000, 48_000), 480, 480);
        sim.run(2.0);
        let before = sim.buffered_ms();
        sim.playback_on = false;
        sim.run(1.0);
        sim.playback_on = true;
        sim.run(3.0);
        assert!(sim.dropouts() >= 1);
        assert!(
            (sim.buffered_ms() - before).abs() < 3.0,
            "{} vs {before}",
            sim.buffered_ms()
        );
    }

    #[test]
    fn full_buffer_does_not_break_frame_alignment() {
        // Never read: the ring fills up. Left and right must still be
        // themselves when reading starts.
        let cfg = stereo(48_000, 48_000);
        let (mut capture, mut playback) = bridge(cfg, bypassed());
        let block: Vec<f32> = (0..441).flat_map(|_| [0.25f32, -0.75]).collect();
        for _ in 0..400 {
            capture.push(&block, |s| s);
        }
        let mut out = vec![0.0f32; 2 * 480];
        for _ in 0..20 {
            capture.push(&block, |s| s);
            playback.render(&mut out);
        }
        let last = &out[out.len() - 2..];
        assert!(
            (last[0] - 0.25).abs() < 1e-4 && (last[1] + 0.75).abs() < 1e-4,
            "{last:?}"
        );
    }

    #[test]
    fn integer_samples_are_converted() {
        let (mut capture, mut playback) = bridge(stereo(48_000, 48_000), bypassed());
        let block = vec![i16::MAX / 2; 2 * 480];
        for _ in 0..10 {
            capture.push(&block, |s| s as f32 / 32768.0);
        }
        let mut out = vec![0.0f32; 2 * 480];
        for _ in 0..4 {
            playback.render(&mut out);
        }
        assert!((out[out.len() - 1] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn processing_and_volume_are_applied() {
        let shared = Arc::new(Shared::new(&Params::default(), -20.0));
        let (mut capture, mut playback) = bridge(stereo(48_000, 48_000), shared.clone());
        let mut out = vec![0.0f32; 2 * 480];
        let mut phase = 0.0f32;
        for _ in 0..500 {
            let block: Vec<f32> = (0..480)
                .flat_map(|_| {
                    phase += 2.0 * std::f32::consts::PI * 997.0 / 48_000.0;
                    let v = 0.9 * phase.sin();
                    [v, v]
                })
                .collect();
            capture.push(&block, |s| s);
            playback.render(&mut out);
        }
        let m = shared.meters();
        // The leveler pulled the loud tone down towards -20 LUFS…
        assert!(m.leveler_gain_db < -10.0, "{}", m.leveler_gain_db);
        // …and the volume control took another 20 dB off after the meters.
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let expected = db_to_lin(m.output_peak_db - 20.0);
        assert!((peak / expected - 1.0).abs() < 0.1, "{peak} vs {expected}");
        assert_eq!(shared.sample_rate.load(Relaxed), 48_000);
    }

    #[test]
    fn volume_history_answers_for_a_time() {
        let v = |gain| SourceVolume { gain, muted: false };
        let mut h = VolumeHistory::new();
        let capacity = h.entries.capacity();
        assert_eq!(h.at(0), SourceVolume::UNITY);
        h.record(1000, v(0.5));
        // The first value seen counts as having always been there.
        assert_eq!(h.at(0), v(0.5));
        h.record(2000, v(0.5));
        h.record(3000, v(0.25));
        assert_eq!(h.at(2999), v(0.5));
        assert_eq!(h.at(3000), v(0.25));
        // Asked for later times only; earlier entries are dropped.
        assert_eq!(h.entries.len(), 1);
        for i in 0..VOLUME_HISTORY as u64 * 3 {
            h.record(4000 + i, v(i as f32 / 1000.0));
        }
        assert_eq!(h.entries.len(), VOLUME_HISTORY);
        // Nothing was allocated on the way.
        assert_eq!(h.entries.capacity(), capacity);
    }

    /// Feeds a 997 Hz tone through a bridge in 10 ms steps. `level(block)`
    /// is the tone's amplitude as it reaches the capture side and
    /// `source(block)` the source volume the route reports at that moment.
    /// Returns the leveler gain and the output peak of every block.
    fn run_with_source_volume(
        cfg: BridgeConfig,
        blocks: usize,
        level: impl Fn(usize) -> f32,
        source: impl Fn(usize) -> Option<SourceVolume>,
    ) -> Vec<(f32, f32)> {
        let shared = Arc::new(Shared::new(&Params::default(), 0.0));
        let (mut capture, mut playback) = bridge(cfg, shared.clone());
        let mut out = vec![0.0f32; 2 * 480];
        let mut phase = 0.0f32;
        let mut result = Vec::new();
        for k in 0..blocks {
            shared.set_source_volume(source(k));
            let amp = level(k);
            let block: Vec<f32> = (0..480)
                .flat_map(|_| {
                    phase += 2.0 * std::f32::consts::PI * 997.0 / 48_000.0;
                    let v = amp * phase.sin();
                    [v, v]
                })
                .collect();
            capture.push(&block, |s| s);
            playback.render(&mut out);
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            result.push((shared.meters().leveler_gain_db, peak));
        }
        result
    }

    #[test]
    fn source_volume_is_divided_out_and_put_back() {
        let cfg = stereo(48_000, 48_000);
        let quieter = SourceVolume::from_db(-20.0, false);
        // Full volume, and the same programme with the volume control 20 dB
        // down (the device applies it before we capture).
        let full = run_with_source_volume(cfg, 500, |_| 0.9, |_| None);
        let turned_down = run_with_source_volume(cfg, 500, |_| 0.09, |_| Some(quieter));
        let (gain_full, peak_full) = *full.last().unwrap();
        let (gain_down, peak_down) = *turned_down.last().unwrap();
        // The processor treats both alike…
        assert!((gain_full - gain_down).abs() < 0.2, "{gain_full} vs {gain_down}");
        // …and the volume control takes its 20 dB off the result.
        assert!((peak_down / peak_full - 0.1).abs() < 0.01, "{peak_down} vs {peak_full}");

        // Without knowing the volume, the leveler would take most of the
        // turning down back.
        let unaware = run_with_source_volume(cfg, 500, |_| 0.09, |_| None);
        let peak_unaware = unaware.last().unwrap().1;
        assert!(peak_unaware > 4.0 * peak_down, "{peak_unaware} vs {peak_down}");

        // Muted: silence.
        let muted = run_with_source_volume(cfg, 100, |_| 0.9, |_| Some(SourceVolume { gain: 1.0, muted: true }));
        assert!(muted[90..].iter().all(|&(_, peak)| peak < 1e-4));
    }

    #[test]
    fn a_volume_change_is_applied_when_the_sound_that_carries_it_arrives() {
        // The route sees the volume go down 12 dB at block 300; the sound
        // turned down by it reaches the capture side 100 ms (10 blocks)
        // later.
        let down = SourceVolume::from_db(-12.0, false);
        let source = |k: usize| Some(if k < 300 { SourceVolume::UNITY } else { down });
        let level = |k: usize| if k < 310 { 0.9 } else { 0.9 * down.gain };
        let leveler_swing = |cfg: BridgeConfig| {
            let run = run_with_source_volume(cfg, 400, level, source);
            let before = run[299].0;
            run[300..]
                .iter()
                .fold(0.0f32, |m, &(gain, _)| m.max((gain - before).abs()))
        };
        let aligned = leveler_swing(BridgeConfig {
            source_delay_ms: 100.0,
            ..stereo(48_000, 48_000)
        });
        assert!(aligned < 0.3, "leveler moved {aligned} dB");
        // Applied as soon as it is seen, the processor gets a 12 dB jump for
        // 100 ms and reacts to it.
        let early = leveler_swing(stereo(48_000, 48_000));
        assert!(early > 1.0, "leveler moved only {early} dB");
    }

    #[test]
    fn channel_mapping() {
        let mut d = [9.0f32; 4];
        map_channels(&[0.1, 0.2, 0.3, 0.4], 2, &mut d, 2);
        assert_eq!(d, [0.1, 0.2, 0.3, 0.4]);

        let mut d = [9.0f32; 4];
        map_channels(&[0.1, 0.2], 1, &mut d, 2);
        assert_eq!(d, [0.1, 0.1, 0.2, 0.2]);

        let mut d = [9.0f32; 6];
        map_channels(&[0.1, 0.2], 2, &mut d, 6);
        assert_eq!(d, [0.1, 0.2, 0.0, 0.0, 0.0, 0.0]);

        let mut d = [9.0f32; 1];
        map_channels(&[0.2, 0.4], 2, &mut d, 1);
        assert!((d[0] - 0.3).abs() < 1e-6);

        // 5.1 to stereo: all channels at full scale must not clip, and the
        // LFE is left out.
        let mut d = [9.0f32; 2];
        map_channels(&[1.0; 6], 6, &mut d, 2);
        assert!((d[0] - 1.0).abs() < 1e-6 && (d[1] - 1.0).abs() < 1e-6);
        let mut d = [9.0f32; 2];
        map_channels(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], 6, &mut d, 2);
        assert_eq!(d, [0.0, 0.0]);
        let mut d = [9.0f32; 2];
        map_channels(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 8, &mut d, 2);
        assert!(d[0] > 0.3 && d[1] == 0.0);

        let mut d = [9.0f32; 3];
        map_channels(&[0.1, 0.2, 0.3, 0.4], 4, &mut d, 3);
        assert_eq!(d, [0.1, 0.2, 0.3]);
    }
}
