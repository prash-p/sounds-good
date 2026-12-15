//! User-facing settings of the processing chain.

use crate::MAX_LOOKAHEAD_MS;

/// Everything that shapes the sound. Plain data: cheap to copy and compare.
///
/// Levels are in dB, loudness in LUFS. Use [`Params::sanitized`] on values
/// that come from outside (config files, UI) before handing them to the
/// processor.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct Params {
    /// `false` bypasses all processing. The signal is still delayed by the
    /// look-ahead so that toggling does not skip or repeat audio.
    pub enabled: bool,

    /// Loudness the leveler steers towards. Also the reference for the
    /// compressor threshold, so it acts as the output level control.
    pub target_lufs: f32,

    /// How much of the distance to the target the leveler removes, 0–1.
    /// 1 brings every scene to the target loudness, 0.5 halves the dynamic
    /// range, 0 switches the leveler off.
    pub leveler_amount: f32,
    /// Most gain the leveler may add to quiet material.
    pub max_boost_db: f32,
    /// Most gain the leveler may take away from loud material.
    pub max_cut_db: f32,
    /// Time constant for turning down when things get louder, seconds.
    pub leveler_attack_s: f32,
    /// Time constant for turning back up when things get quieter, seconds.
    pub leveler_release_s: f32,
    /// How long the level must stay lower before the gain starts to rise.
    /// Bridges the pauses between words so speech does not "breathe".
    pub leveler_hold_s: f32,
    /// Below this loudness the leveler freezes instead of boosting, so
    /// silence and background hiss are not turned up.
    pub gate_lufs: f32,
    /// Let detected speech steer the leveler. Dialogue is brought to the
    /// target. Between lines the gain never rises above what the dialogue
    /// had, so quiet music, ambience and room tone are not pumped up; loud
    /// music and effects are levelled towards `effects_headroom_db` above
    /// the target. Without speech for a while, the leveler works as without
    /// this.
    pub speech_leveling: bool,
    /// How far above the target loud music and effects between lines of
    /// dialogue are levelled to, dB. Only with `speech_leveling`.
    pub effects_headroom_db: f32,

    /// Dialogue enhancement: while someone speaks, the speech range
    /// (around 1 to 4 kHz) of the centre of the stereo image, or of the
    /// centre channel, is raised by this much, and the sides are lowered by
    /// half of it. 0 switches it off. Adds no delay.
    pub dialogue_boost_db: f32,

    /// Compressor threshold in dB above `target_lufs`.
    pub comp_threshold_db: f32,
    /// Compression ratio (input dB per output dB above the threshold). 1 = off.
    pub comp_ratio: f32,
    /// Width of the soft knee in dB.
    pub comp_knee_db: f32,
    /// Compressor attack time constant, milliseconds.
    pub comp_attack_ms: f32,
    /// Compressor release time constant, milliseconds.
    pub comp_release_ms: f32,

    /// Highest output sample level, dBFS. The limiter guarantees it.
    pub ceiling_db: f32,
    /// Limiter look-ahead in milliseconds. This is the latency of the whole
    /// chain. 0 gives zero latency at the cost of harsher limiting.
    pub lookahead_ms: f32,
    /// Limiter release time constant, milliseconds.
    pub limiter_release_ms: f32,
}

/// Ready-made settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum Preset {
    /// Evens out loudness between programmes, videos, adverts and apps
    /// over seconds, without squeezing what happens within a scene or a
    /// song. For music and everyday listening.
    Leveling,
    /// Takes the edge off; dynamics stay clearly audible.
    Gentle,
    /// Balanced default for films and series.
    Movie,
    /// Everything at nearly one level, for late nights and laptop speakers.
    Night,
}

impl Preset {
    /// All presets, mildest first.
    pub const ALL: [Preset; 4] = [Preset::Leveling, Preset::Gentle, Preset::Movie, Preset::Night];

    /// Human readable name.
    pub fn name(self) -> &'static str {
        match self {
            Preset::Leveling => "Leveling",
            Preset::Gentle => "Gentle",
            Preset::Movie => "Movie",
            Preset::Night => "Night",
        }
    }

    /// One-line description for user interfaces.
    pub fn description(self) -> &'static str {
        match self {
            Preset::Leveling => "Evens out videos, adverts and apps; leaves scenes and songs alone",
            Preset::Gentle => "Takes the edge off loud scenes, keeps most of the dynamics",
            Preset::Movie => "Clear dialogue, tamed action. A good default",
            Preset::Night => "Nearly constant volume, for late nights and small speakers",
        }
    }

    /// Parses a preset name, ignoring case.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.name().eq_ignore_ascii_case(name.trim()))
    }
}

impl Default for Params {
    fn default() -> Self {
        Self::preset(Preset::Movie)
    }
}

impl Params {
    /// The settings of a preset.
    pub fn preset(preset: Preset) -> Self {
        let base = Self {
            enabled: true,
            target_lufs: -20.0,
            leveler_amount: 0.8,
            max_boost_db: 18.0,
            max_cut_db: 24.0,
            leveler_attack_s: 0.25,
            leveler_release_s: 1.5,
            leveler_hold_s: 0.4,
            gate_lufs: -55.0,
            speech_leveling: true,
            effects_headroom_db: 0.0,
            dialogue_boost_db: 4.0,
            comp_threshold_db: 6.0,
            comp_ratio: 3.0,
            comp_knee_db: 6.0,
            comp_attack_ms: 8.0,
            comp_release_ms: 200.0,
            ceiling_db: -1.0,
            lookahead_ms: 1.5,
            limiter_release_ms: 80.0,
        };
        match preset {
            Preset::Movie => base,
            // Slow enough to leave the dynamics of a scene or a song alone,
            // with no compressor: only the overall level is corrected.
            Preset::Leveling => Self {
                leveler_amount: 1.0,
                max_boost_db: 12.0,
                max_cut_db: 20.0,
                leveler_attack_s: 3.0,
                leveler_release_s: 8.0,
                leveler_hold_s: 3.0,
                effects_headroom_db: 6.0,
                dialogue_boost_db: 0.0,
                comp_ratio: 1.0,
                ..base
            },
            Preset::Gentle => Self {
                leveler_amount: 0.5,
                max_boost_db: 12.0,
                leveler_attack_s: 0.4,
                leveler_release_s: 2.5,
                leveler_hold_s: 0.6,
                effects_headroom_db: 4.0,
                dialogue_boost_db: 2.5,
                comp_threshold_db: 8.0,
                comp_ratio: 2.0,
                comp_release_ms: 300.0,
                ..base
            },
            Preset::Night => Self {
                leveler_amount: 1.0,
                max_boost_db: 24.0,
                leveler_attack_s: 0.12,
                leveler_release_s: 1.0,
                leveler_hold_s: 0.3,
                effects_headroom_db: 0.0,
                dialogue_boost_db: 6.0,
                comp_threshold_db: 4.0,
                comp_ratio: 5.0,
                comp_attack_ms: 4.0,
                comp_release_ms: 150.0,
                ..base
            },
        }
    }

    /// The preset these settings correspond to, if any. `enabled` and
    /// `target_lufs` are ignored: they are level/bypass controls, not part of
    /// a preset's character.
    pub fn matching_preset(&self) -> Option<Preset> {
        Preset::ALL.into_iter().find(|&p| {
            let reference = Self {
                enabled: self.enabled,
                target_lufs: self.target_lufs,
                ..Self::preset(p)
            };
            reference == *self
        })
    }

    /// Applies a preset, keeping the bypass state and the output level.
    pub fn apply_preset(&mut self, preset: Preset) {
        *self = Self {
            enabled: self.enabled,
            target_lufs: self.target_lufs,
            ..Self::preset(preset)
        };
    }

    /// Number of numbers [`Params::to_array`] turns the settings into.
    pub const FIELDS: usize = 19;

    /// The settings as plain numbers, `enabled` left out: for passing them
    /// between threads or processes through atomics. Switches become 0 or 1.
    /// [`Params::from_array`] reverses it.
    pub fn to_array(&self) -> [f32; Self::FIELDS] {
        [
            self.target_lufs,
            self.leveler_amount,
            self.max_boost_db,
            self.max_cut_db,
            self.leveler_attack_s,
            self.leveler_release_s,
            self.leveler_hold_s,
            self.gate_lufs,
            if self.speech_leveling { 1.0 } else { 0.0 },
            self.effects_headroom_db,
            self.dialogue_boost_db,
            self.comp_threshold_db,
            self.comp_ratio,
            self.comp_knee_db,
            self.comp_attack_ms,
            self.comp_release_ms,
            self.ceiling_db,
            self.lookahead_ms,
            self.limiter_release_ms,
        ]
    }

    /// The settings [`Params::to_array`] made `a` from.
    pub fn from_array(a: &[f32; Self::FIELDS], enabled: bool) -> Self {
        Self {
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

    /// Returns a copy with every field forced into its valid range and
    /// non-finite values replaced by the defaults.
    pub fn sanitized(&self) -> Self {
        let d = Self::default();
        let fix = |v: f32, lo: f32, hi: f32, default: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                default
            }
        };
        Self {
            enabled: self.enabled,
            target_lufs: fix(self.target_lufs, -40.0, -6.0, d.target_lufs),
            leveler_amount: fix(self.leveler_amount, 0.0, 1.0, d.leveler_amount),
            max_boost_db: fix(self.max_boost_db, 0.0, 36.0, d.max_boost_db),
            max_cut_db: fix(self.max_cut_db, 0.0, 36.0, d.max_cut_db),
            leveler_attack_s: fix(self.leveler_attack_s, 0.02, 5.0, d.leveler_attack_s),
            leveler_release_s: fix(self.leveler_release_s, 0.1, 20.0, d.leveler_release_s),
            leveler_hold_s: fix(self.leveler_hold_s, 0.0, 5.0, d.leveler_hold_s),
            gate_lufs: fix(self.gate_lufs, -90.0, -30.0, d.gate_lufs),
            speech_leveling: self.speech_leveling,
            effects_headroom_db: fix(self.effects_headroom_db, 0.0, 24.0, d.effects_headroom_db),
            dialogue_boost_db: fix(self.dialogue_boost_db, 0.0, 12.0, d.dialogue_boost_db),
            comp_threshold_db: fix(self.comp_threshold_db, -12.0, 24.0, d.comp_threshold_db),
            comp_ratio: fix(self.comp_ratio, 1.0, 20.0, d.comp_ratio),
            comp_knee_db: fix(self.comp_knee_db, 0.0, 24.0, d.comp_knee_db),
            comp_attack_ms: fix(self.comp_attack_ms, 0.1, 200.0, d.comp_attack_ms),
            comp_release_ms: fix(self.comp_release_ms, 10.0, 2000.0, d.comp_release_ms),
            ceiling_db: fix(self.ceiling_db, -20.0, 0.0, d.ceiling_db),
            lookahead_ms: fix(self.lookahead_ms, 0.0, MAX_LOOKAHEAD_MS, d.lookahead_ms),
            limiter_release_ms: fix(self.limiter_release_ms, 5.0, 1000.0, d.limiter_release_ms),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_recognised() {
        for p in Preset::ALL {
            assert_eq!(Params::preset(p).matching_preset(), Some(p));
            assert_eq!(Preset::from_name(&p.name().to_uppercase()), Some(p));
            assert_eq!(Params::preset(p), Params::preset(p).sanitized());
        }
        assert_eq!(Preset::from_name("nope"), None);
    }

    #[test]
    fn level_and_bypass_do_not_break_preset_match() {
        let mut p = Params::preset(Preset::Night);
        p.enabled = false;
        p.target_lufs = -16.0;
        assert_eq!(p.matching_preset(), Some(Preset::Night));
        p.comp_ratio = 7.0;
        assert_eq!(p.matching_preset(), None);
        p.apply_preset(Preset::Gentle);
        assert_eq!(p.matching_preset(), Some(Preset::Gentle));
        assert_eq!(p.target_lufs, -16.0);
        assert!(!p.enabled);
    }

    #[test]
    fn every_field_is_carried_by_the_array() {
        // Give each field a distinct value; a field missing from the array
        // conversion would come back as the default.
        let mut a = [0.0f32; Params::FIELDS];
        for (i, v) in a.iter_mut().enumerate() {
            *v = i as f32 + 0.5;
        }
        // The one switch among them travels as 0 or 1.
        a[8] = 1.0;
        let p = Params::from_array(&a, false);
        assert_eq!(p.to_array(), a);
        assert!(!p.enabled);
        assert!(p.speech_leveling);
        let off = Params {
            speech_leveling: false,
            ..p
        };
        assert!(!Params::from_array(&off.to_array(), false).speech_leveling);
        for preset in Preset::ALL {
            let p = Params::preset(preset);
            assert_eq!(Params::from_array(&p.to_array(), true), p);
        }
    }

    #[test]
    fn sanitize_repairs_bad_values() {
        let p = Params {
            target_lufs: f32::NAN,
            comp_ratio: 0.0,
            lookahead_ms: 1e9,
            leveler_amount: -3.0,
            ceiling_db: f32::INFINITY,
            dialogue_boost_db: 40.0,
            effects_headroom_db: f32::NAN,
            ..Params::default()
        }
        .sanitized();
        assert_eq!(p.dialogue_boost_db, 12.0);
        assert_eq!(p.effects_headroom_db, Params::default().effects_headroom_db);
        assert_eq!(p.target_lufs, Params::default().target_lufs);
        assert_eq!(p.comp_ratio, 1.0);
        assert_eq!(p.lookahead_ms, MAX_LOOKAHEAD_MS);
        assert_eq!(p.leveler_amount, 0.0);
        assert_eq!(p.ceiling_db, Params::default().ceiling_db);
    }
}
