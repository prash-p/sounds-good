//! Slow loudness-driven gain rider.

use crate::loudness::{power_to_lufs, KWeighting};
use crate::{db_to_lin, smoothing_coef, Params};

/// The gain is recomputed every this many frames and interpolated in between.
/// 32 frames is 0.67 ms at 48 kHz: far finer than any time constant here, and
/// it keeps the logarithm out of the per-sample loop.
const CONTROL_PERIOD: usize = 32;

/// Shortest length of the sliding window of the level detector that drives
/// the gain, seconds.
///
/// The window is rectangular rather than the usual exponential average on
/// purpose. An exponential average takes over a second to fall from a loud
/// scene to the gate level when playback is paused, and all that time it
/// looks like "the programme got quieter", which would turn the gain up. A
/// finite window forgets completely after its length, well within the hold
/// time.
const DETECTOR_TIME_S: f32 = 0.1;

/// Longest detector window, seconds. A slow leveler gets a longer window
/// (a quarter of its attack time): turning down whenever a 100 ms stretch
/// is loud would, over seconds, settle on the loudest moments rather than
/// on the level of the programme, and a slow leveler has the time to look
/// at more of it.
const MAX_DETECTOR_TIME_S: f32 = 0.75;

/// Integration time of the level shown on meters, seconds (EBU "momentary").
const METER_TIME_S: f32 = 0.4;

/// A level this close (in dB of gain) to what the current gain was set for
/// counts as "still the same scene" and re-arms the hold timer.
const HYSTERESIS_DB: f32 = 1.0;

/// Keeps the power estimates out of the denormal range during silence.
const POWER_FLOOR: f64 = 1e-18;

/// How long after the last words the gain the dialogue had still steers
/// the leveler, seconds. A film cuts back to dialogue well within this; a
/// concert, a playlist or a game without talking does not, and is then
/// levelled on its own terms.
const DIALOGUE_MEMORY_S: f32 = 30.0;

/// Speech heard (in all, within the memory) before the gain it had is
/// trusted to steer the leveler, seconds. A stray detection, or the first
/// words before the leveler has settled, do not count as a dialogue level.
const MIN_DIALOGUE_S: f32 = 2.0;

/// Time over which the dialogue gain is averaged while speech lasts,
/// seconds.
const DIALOGUE_AVERAGE_S: f32 = 1.0;

/// Automatic gain rider.
///
/// Measures K-weighted loudness and applies `amount * (target - loudness)` dB
/// of gain, limited to a boost/cut range. Ballistics are those of a broadcast
/// leveler:
///
/// * **attack** – getting louder turns the gain down quickly;
/// * **hold** – after the level drops, the gain waits before rising, so the
///   gaps between words do not pump the background up;
/// * **release** – then it rises slowly;
/// * **gate** – below the gate level nothing moves, so silence is not boosted.
///
/// With speech leveling ([`Params::speech_leveling`]) the leveler is told
/// whether someone is speaking ([`Leveler::set_speech`]). Dialogue is
/// levelled as above. Between lines the gain never rises above what the
/// dialogue had, so quiet music, ambience and room tone are not pumped up;
/// loud music and effects are levelled towards
/// [`Params::effects_headroom_db`] above the target.
#[derive(Clone, Debug)]
pub struct Leveler {
    kw: KWeighting,
    channels: usize,
    control_rate: f32,

    /// K-weighted energy of each of the last control periods.
    window: Vec<f64>,
    /// Entries of `window` in use.
    window_len: usize,
    window_pos: usize,
    window_sum: f64,
    period_energy: f64,
    det_power: f64,
    meter_coef: f64,
    meter_power: f64,

    gain_db: f32,
    gain_lin: f32,
    gain_step: f32,
    until_control: usize,
    hold_left: u32,

    target_lufs: f32,
    amount: f32,
    max_boost_db: f32,
    max_cut_db: f32,
    gate_lufs: f32,
    attack_coef: f32,
    release_coef: f32,
    hold_ticks: u32,

    steering: bool,
    headroom_db: f32,
    speaking: bool,
    since_speech_s: f32,
    /// The gain dialogue has had, averaged over the time it was heard.
    dialogue_gain_db: f32,
    /// Seconds of speech heard since the memory of dialogue last ran out.
    dialogue_s: f32,
    dialogue_coef: f32,
}

impl Leveler {
    /// Creates a leveler with default settings.
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let control_rate = sample_rate / CONTROL_PERIOD as f32;
        let window_len = ((MAX_DETECTOR_TIME_S * control_rate).round() as usize).max(1);
        let mut l = Self {
            kw: KWeighting::new(sample_rate, channels),
            channels: channels.max(1),
            control_rate,
            window: vec![0.0; window_len],
            window_len: 1,
            window_pos: 0,
            window_sum: 0.0,
            period_energy: 0.0,
            det_power: POWER_FLOOR,
            meter_coef: smoothing_coef(METER_TIME_S, sample_rate) as f64,
            meter_power: POWER_FLOOR,
            gain_db: 0.0,
            gain_lin: 1.0,
            gain_step: 0.0,
            until_control: 0,
            hold_left: 0,
            target_lufs: 0.0,
            amount: 0.0,
            max_boost_db: 0.0,
            max_cut_db: 0.0,
            gate_lufs: 0.0,
            attack_coef: 1.0,
            release_coef: 1.0,
            hold_ticks: 0,
            steering: false,
            headroom_db: 0.0,
            speaking: false,
            since_speech_s: f32::INFINITY,
            dialogue_gain_db: 0.0,
            dialogue_s: 0.0,
            dialogue_coef: smoothing_coef(DIALOGUE_AVERAGE_S, control_rate),
        };
        l.set_params(&Params::default());
        l
    }

    /// Takes over the leveler-related settings.
    pub fn set_params(&mut self, p: &Params) {
        self.target_lufs = p.target_lufs;
        self.amount = p.leveler_amount;
        self.max_boost_db = p.max_boost_db;
        self.max_cut_db = p.max_cut_db;
        self.gate_lufs = p.gate_lufs;
        self.attack_coef = smoothing_coef(p.leveler_attack_s, self.control_rate);
        self.release_coef = smoothing_coef(p.leveler_release_s, self.control_rate);
        self.hold_ticks = (p.leveler_hold_s * self.control_rate).round() as u32;
        self.hold_left = self.hold_left.min(self.hold_ticks);
        self.steering = p.speech_leveling;
        self.headroom_db = p.effects_headroom_db;
        let seconds = (p.leveler_attack_s / 4.0).clamp(DETECTOR_TIME_S, MAX_DETECTOR_TIME_S);
        let len = ((seconds * self.control_rate).round() as usize).clamp(1, self.window.len());
        if len != self.window_len {
            // Start the new window full of the current average level, so
            // the gain does not jump.
            let average = self.window_sum / self.window_len as f64;
            self.window[..len].fill(average.max(0.0));
            self.window_len = len;
            self.window_pos = 0;
            self.window_sum = average.max(0.0) * len as f64;
        }
    }

    /// Tells the leveler whether someone is speaking, and if not, for how
    /// many seconds nobody has (infinity: never). Call before each block.
    pub fn set_speech(&mut self, speaking: bool, since_s: f32) {
        self.speaking = speaking;
        self.since_speech_s = if speaking { 0.0 } else { since_s };
    }

    /// The gain the level asks for, in dB.
    fn desired_gain(&self, level: f32) -> f32 {
        let leveled = self.amount * (self.target_lufs - level);
        let following_dialogue = self.steering
            && !self.speaking
            && self.since_speech_s < DIALOGUE_MEMORY_S
            && self.dialogue_s >= MIN_DIALOGUE_S;
        let desired = if following_dialogue {
            // Between lines: never more gain than the dialogue had, so quiet
            // music, ambience and room tone are not pumped up. Loud music and
            // effects are levelled as usual, but towards the headroom above
            // the target, which keeps a little of their weight.
            let towards_headroom = self.amount * (self.target_lufs + self.headroom_db - level);
            self.dialogue_gain_db.min(towards_headroom)
        } else {
            leveled
        };
        desired.clamp(-self.max_cut_db, self.max_boost_db)
    }

    /// Applies the gain to an interleaved block in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for frame in buf.chunks_exact_mut(self.channels) {
            if self.until_control == 0 {
                self.control_tick();
                self.until_control = CONTROL_PERIOD;
            }
            self.until_control -= 1;

            let p = self.kw.frame_power(frame) + POWER_FLOOR;
            self.period_energy += p;
            self.meter_power += self.meter_coef * (p - self.meter_power);

            self.gain_lin += self.gain_step;
            for s in frame {
                *s *= self.gain_lin;
            }
        }
        self.kw.flush_denormals();
    }

    /// One step of the gain computer, at control rate.
    fn control_tick(&mut self) {
        // Slide the detector window forward by one control period.
        self.window_sum += self.period_energy - self.window[self.window_pos];
        self.window[self.window_pos] = self.period_energy;
        self.period_energy = 0.0;
        self.window_pos += 1;
        if self.window_pos == self.window_len {
            self.window_pos = 0;
            // Recompute from scratch once per lap so that rounding errors of
            // the running sum cannot accumulate.
            self.window_sum = self.window[..self.window_len].iter().sum();
        }
        self.det_power = self.window_sum.max(0.0) / (self.window_len * CONTROL_PERIOD) as f64;

        let level = power_to_lufs(self.det_power) as f32;
        if level >= self.gate_lufs {
            let desired = self.desired_gain(level);
            if desired < self.gain_db {
                self.gain_db += (desired - self.gain_db) * self.attack_coef;
                self.hold_left = self.hold_ticks;
            } else if desired <= self.gain_db + HYSTERESIS_DB {
                self.hold_left = self.hold_ticks;
            } else if self.hold_left > 0 {
                self.hold_left -= 1;
            } else {
                self.gain_db += (desired - self.gain_db) * self.release_coef;
            }
        }
        // Below the gate: freeze. The limits still apply, so a change of
        // settings takes effect even during silence.
        self.gain_db = self.gain_db.clamp(-self.max_cut_db, self.max_boost_db);
        if self.speaking {
            if self.dialogue_s == 0.0 {
                self.dialogue_gain_db = self.gain_db;
            } else {
                self.dialogue_gain_db += (self.gain_db - self.dialogue_gain_db) * self.dialogue_coef;
            }
            self.dialogue_s += 1.0 / self.control_rate;
        } else if self.since_speech_s >= DIALOGUE_MEMORY_S {
            self.dialogue_s = 0.0;
        }

        let target = db_to_lin(self.gain_db);
        self.gain_step = (target - self.gain_lin) / CONTROL_PERIOD as f32;
    }

    /// Gain currently applied, in dB. Positive means boosting.
    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Momentary loudness of the input in LUFS.
    pub fn input_lufs(&self) -> f32 {
        power_to_lufs(self.meter_power) as f32
    }

    /// Forgets all history and returns to unity gain.
    pub fn reset(&mut self) {
        self.kw.reset();
        self.window.fill(0.0);
        self.window_pos = 0;
        self.window_sum = 0.0;
        self.period_energy = 0.0;
        self.det_power = POWER_FLOOR;
        self.meter_power = POWER_FLOOR;
        self.gain_db = 0.0;
        self.gain_lin = 1.0;
        self.gain_step = 0.0;
        self.until_control = 0;
        self.hold_left = 0;
        self.speaking = false;
        self.since_speech_s = f32::INFINITY;
        self.dialogue_gain_db = 0.0;
        self.dialogue_s = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loudness::analyze;
    use crate::test_util::sine;
    use crate::Preset;

    const SR: f32 = 48_000.0;

    fn run(l: &mut Leveler, amp: f32, seconds: f32) -> Vec<f32> {
        let mut s = sine(997.0, amp, SR, (SR * seconds) as usize, 2);
        l.process(&mut s);
        s
    }

    fn full_leveling() -> Params {
        Params {
            leveler_amount: 1.0,
            ..Params::preset(Preset::Night)
        }
    }

    #[test]
    fn quiet_input_is_raised_to_target() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&full_leveling());
        // -40 dBFS stereo sine is about -40 LUFS; target is -20.
        let out = run(&mut l, 0.01, 12.0);
        let tail = &out[out.len() - 2 * 96_000..];
        let r = analyze(tail, 2, SR);
        assert!((r.integrated_lufs - -20.0).abs() < 1.5, "{}", r.integrated_lufs);
        assert!(l.gain_db() > 15.0);
    }

    #[test]
    fn loud_input_is_lowered_to_target() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&full_leveling());
        let out = run(&mut l, 0.9, 6.0);
        let tail = &out[out.len() - 2 * 96_000..];
        let r = analyze(tail, 2, SR);
        assert!((r.integrated_lufs - -20.0).abs() < 1.0, "{}", r.integrated_lufs);
        assert!(l.gain_db() < -15.0);
    }

    #[test]
    fn amount_scales_the_correction() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params {
            leveler_amount: 0.5,
            ..full_leveling()
        });
        run(&mut l, 0.01, 15.0);
        let half = l.gain_db();
        assert!((half - 10.0).abs() < 1.5, "{half}");
    }

    #[test]
    fn boost_is_capped() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params {
            max_boost_db: 6.0,
            ..full_leveling()
        });
        run(&mut l, 0.01, 10.0);
        assert!(l.gain_db() <= 6.0 + 1e-3);
        assert!(l.gain_db() > 5.0);
    }

    #[test]
    fn silence_does_not_change_the_gain() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&full_leveling());
        run(&mut l, 0.9, 5.0);
        let before = l.gain_db();
        run(&mut l, 0.0, 20.0);
        assert!((l.gain_db() - before).abs() < 0.5, "{} -> {}", before, l.gain_db());
    }

    #[test]
    fn noise_below_the_gate_is_not_boosted() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&full_leveling());
        // -70 dBFS: under the -55 LUFS gate.
        run(&mut l, 0.0003, 10.0);
        assert!(l.gain_db().abs() < 0.1, "{}", l.gain_db());
    }

    #[test]
    fn attack_is_much_faster_than_release() {
        let p = Params::preset(Preset::Movie);
        let mut l = Leveler::new(SR, 2);
        l.set_params(&p);
        run(&mut l, 0.05, 10.0);
        let settled_quiet = l.gain_db();
        // Loud passage: half a second must already bring most of the cut.
        run(&mut l, 0.9, 0.5);
        let after_attack = l.gain_db();
        run(&mut l, 0.9, 5.0);
        let settled_loud = l.gain_db();
        let done = (settled_quiet - after_attack) / (settled_quiet - settled_loud);
        assert!(done > 0.6, "attack only {done} done after 0.5 s");

        // Back to quiet: after the same half second the gain has barely moved
        // (hold), and it has not fully recovered after two.
        run(&mut l, 0.05, 0.5);
        let early = (l.gain_db() - settled_loud) / (settled_quiet - settled_loud);
        assert!(early < 0.15, "release already {early} done after 0.5 s");
        run(&mut l, 0.05, 10.0);
        assert!((l.gain_db() - settled_quiet).abs() < 1.5);
    }

    #[test]
    fn gaps_between_words_do_not_pump() {
        // 250 ms bursts with 250 ms of low-level room tone between them.
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params::preset(Preset::Movie));
        for _ in 0..20 {
            run(&mut l, 0.1, 0.25);
            run(&mut l, 0.004, 0.25);
        }
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        for _ in 0..8 {
            run(&mut l, 0.1, 0.25);
            lo = lo.min(l.gain_db());
            hi = hi.max(l.gain_db());
            run(&mut l, 0.004, 0.25);
            lo = lo.min(l.gain_db());
            hi = hi.max(l.gain_db());
        }
        assert!(hi - lo < 1.5, "gain moved {} dB across word gaps", hi - lo);
    }

    /// Plays `seconds` of a sine at `amp` with the speech state given.
    fn run_as(l: &mut Leveler, amp: f32, seconds: f32, speaking: bool, since: f32) {
        let mut s = sine(997.0, amp, SR, (SR * seconds) as usize, 2);
        for (i, block) in s.chunks_mut(2 * 480).enumerate() {
            let since = if speaking { 0.0 } else { since + i as f32 * 0.01 };
            l.set_speech(speaking, since);
            l.process(block);
        }
    }

    #[test]
    fn music_between_lines_keeps_the_dialogue_gain() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params::preset(Preset::Movie));
        // Quiet dialogue at about -35 LUFS gets 0.8 x 15 = 12 dB (less the
        // 1 dB within which the gain stops rising).
        run_as(&mut l, 0.018, 10.0, true, 0.0);
        let dialogue = l.gain_db();
        assert!((10.5..12.5).contains(&dialogue), "{dialogue}");
        // Quieter music after it is not pumped up towards the target…
        run_as(&mut l, 0.006, 10.0, false, 0.0);
        assert!((l.gain_db() - dialogue).abs() < 0.5, "{} vs {dialogue}", l.gain_db());
        // …which it is without speech leveling.
        let mut plain = Leveler::new(SR, 2);
        plain.set_params(&Params {
            speech_leveling: false,
            ..Params::preset(Preset::Movie)
        });
        run_as(&mut plain, 0.018, 10.0, true, 0.0);
        run_as(&mut plain, 0.006, 10.0, false, 0.0);
        assert!(plain.gain_db() > dialogue + 5.0, "{}", plain.gain_db());
    }

    #[test]
    fn loud_effects_are_levelled_towards_the_headroom() {
        let p = Params {
            effects_headroom_db: 6.0,
            ..Params::preset(Preset::Movie)
        };
        // Dialogue right at the target (no gain), then an effect 18 dB
        // louder: 12 dB above the headroom, of which the leveler takes away
        // `amount`.
        let mut l = Leveler::new(SR, 2);
        l.set_params(&p);
        run_as(&mut l, 0.1, 6.0, true, 0.0);
        assert!(l.gain_db().abs() < 1.0, "{}", l.gain_db());
        run_as(&mut l, 0.8, 6.0, false, 0.0);
        let want = -(18.0 - p.effects_headroom_db) * p.leveler_amount;
        assert!((l.gain_db() - want).abs() < 1.0, "{} vs {want}", l.gain_db());
        // An effect within the headroom is left alone.
        let mut l = Leveler::new(SR, 2);
        l.set_params(&p);
        run_as(&mut l, 0.1, 6.0, true, 0.0);
        run_as(&mut l, 0.18, 6.0, false, 0.0);
        assert!(l.gain_db().abs() < 1.0, "{}", l.gain_db());
        // After quiet, boosted dialogue a loud effect is cut as it would be
        // without speech leveling, apart from the headroom: the boost the
        // dialogue needed does not carry over to it.
        let mut l = Leveler::new(SR, 2);
        l.set_params(&p);
        run_as(&mut l, 0.018, 10.0, true, 0.0);
        assert!(l.gain_db() > 10.0);
        run_as(&mut l, 0.8, 6.0, false, 0.0);
        assert!((l.gain_db() - want).abs() < 1.0, "{} vs {want}", l.gain_db());
    }

    #[test]
    fn a_moment_of_speech_does_not_steer() {
        // Half a second of "speech" at the start, before the leveler has
        // settled, then quiet material: levelled as usual.
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params::preset(Preset::Movie));
        run_as(&mut l, 0.006, 0.5, true, 0.0);
        run_as(&mut l, 0.006, 15.0, false, 0.0);
        assert!(l.gain_db() > 18.0 * 0.8 - 1.5, "{}", l.gain_db());
    }

    #[test]
    fn long_without_speech_is_levelled_as_usual() {
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params::preset(Preset::Movie));
        run_as(&mut l, 0.018, 10.0, true, 0.0);
        // Music for minutes after the last words: levelled to the target.
        run_as(&mut l, 0.006, 10.0, false, DIALOGUE_MEMORY_S + 1.0);
        assert!(l.gain_db() > 18.0 * 0.8 - 1.0, "{}", l.gain_db());
        // Never any speech at all: likewise.
        let mut l = Leveler::new(SR, 2);
        l.set_params(&Params::preset(Preset::Movie));
        run_as(&mut l, 0.006, 15.0, false, f32::INFINITY);
        assert!(l.gain_db() > 18.0 * 0.8 - 1.0, "{}", l.gain_db());
    }

    #[test]
    fn gain_changes_are_smooth() {
        // A level jump must not produce a step in the applied gain.
        let mut l = Leveler::new(SR, 1);
        l.set_params(&full_leveling());
        let mut dc = vec![0.001f32; 48_000];
        dc.extend(vec![0.9f32; 48_000]);
        let input = dc.clone();
        l.process(&mut dc);
        let mut prev = dc[0] / input[0];
        for (o, i) in dc.iter().zip(&input).skip(1) {
            let g = o / i;
            assert!((g / prev - 1.0).abs() < 0.01, "gain jumped {prev} -> {g}");
            prev = g;
        }
    }
}
