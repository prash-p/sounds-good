//! Persistent settings.

use std::path::PathBuf;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sounds_good_dsp::{Params, Preset};

use crate::profiles::Profiles;

/// How system audio is routed through the processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    /// The best method for the platform.
    #[default]
    Auto,
    /// Linux: appear as a virtual output device in PipeWire.
    PipeWire,
    /// macOS 14.2+: tap all system audio directly, no virtual device needed.
    Tap,
    /// Any platform: capture from one device, play on another.
    Devices,
    /// Windows: inside the audio engine, as an effect of the output devices.
    Apo,
}

impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Route::Auto => "Automatic",
            Route::PipeWire => "PipeWire virtual device",
            Route::Tap => "System audio tap",
            Route::Devices => "Between two devices",
            Route::Apo => "Inside Windows' audio engine",
        }
    }
}

/// What the PipeWire route's device offers players, and what becomes of
/// surround sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Surround {
    /// A stereo device: players mix surround sound down themselves, with
    /// the centre (dialogue) 3 dB down like everything else.
    #[default]
    Off,
    /// A 7.1 device. Surround sound is mixed down to stereo here, with the
    /// centre at full level, and then processed.
    MixDown,
    /// A 7.1 device whose channels are processed and kept, for a surround
    /// system.
    Keep,
}

impl Surround {
    pub const ALL: [Surround; 3] = [Surround::Off, Surround::MixDown, Surround::Keep];

    pub fn label(self) -> &'static str {
        match self {
            Surround::Off => "Stereo only",
            Surround::MixDown => "Mix it down to stereo, dialogue first",
            Surround::Keep => "Keep it, for a surround system",
        }
    }
}

/// Everything that is remembered between runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Sound settings.
    pub params: Params,
    /// Output volume in dB, 0 or below. Applied after processing.
    pub volume_db: f32,
    /// Routing method.
    pub route: Route,
    /// Device to capture from (`Devices` route). `None` picks one.
    pub capture_device: Option<String>,
    /// Device to play on. `None` follows the system.
    pub output_device: Option<String>,
    /// `Devices` route: extra buffering against scheduling jitter, ms.
    pub safety_ms: f32,
    /// `Devices` route: requested device buffer in frames; 0 = device default.
    pub buffer_frames: u32,
    /// PipeWire route: make the virtual device the default output while the
    /// app runs, and restore the previous default afterwards.
    pub make_default: bool,
    /// PipeWire route: whether the virtual device takes surround sound.
    pub surround: Surround,
    /// Whether routing starts as soon as the app does.
    pub autostart: bool,
    /// Whether closing the window leaves the processing running, with the
    /// app in the tray (or, without one, reachable by opening it again).
    pub keep_running: bool,
    /// Presets picked automatically by output device, app and time of day.
    pub profiles: Profiles,
    /// Windows: the person took Sounds Good out of Windows' audio engine
    /// with the window's button. Opening the window then no longer sets it
    /// up by itself, until they set it up again.
    pub apo_removed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            params: Params::default(),
            volume_db: 0.0,
            route: Route::Auto,
            capture_device: None,
            output_device: None,
            safety_ms: 5.0,
            buffer_frames: 0,
            make_default: true,
            surround: Surround::Off,
            autostart: true,
            keep_running: true,
            profiles: Profiles::default(),
            apo_removed: false,
        }
    }
}

/// Sound settings added after the settings file format was first used.
const NEWER_PARAMS: [&str; 3] = ["speech_leveling", "effects_headroom_db", "dialogue_boost_db"];

/// Fills in the settings a file from an older version did not have, from
/// the preset the rest of them match, so that someone who chose Night still
/// has Night after an update rather than a "Custom" mix of Night and the
/// defaults. Settings that match no preset keep the defaults.
fn complete_params(params: Params, missing: &[&str]) -> Params {
    if missing.is_empty() {
        return params;
    }
    for preset in Preset::ALL {
        let p = Params::preset(preset);
        let mut candidate = params;
        for key in missing {
            match *key {
                "speech_leveling" => candidate.speech_leveling = p.speech_leveling,
                "effects_headroom_db" => candidate.effects_headroom_db = p.effects_headroom_db,
                "dialogue_boost_db" => candidate.dialogue_boost_db = p.dialogue_boost_db,
                _ => {}
            }
        }
        if candidate.matching_preset() == Some(preset) {
            return candidate;
        }
    }
    params
}

impl Settings {
    /// Forces every value into its valid range.
    pub fn sanitized(mut self) -> Self {
        self.params = self.params.sanitized();
        self.volume_db = if self.volume_db.is_finite() {
            self.volume_db.clamp(-60.0, 0.0)
        } else {
            0.0
        };
        self.safety_ms = if self.safety_ms.is_finite() {
            self.safety_ms.clamp(0.0, 100.0)
        } else {
            5.0
        };
        self.buffer_frames = self.buffer_frames.min(8192);
        self
    }

    /// Where the settings file lives on this system.
    pub fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "sounds-good").map(|d| d.config_dir().join("config.toml"))
    }

    /// Loads the settings, falling back to defaults if there is no file. A
    /// file that cannot be parsed is reported, not silently replaced.
    pub fn load() -> anyhow::Result<Self> {
        let Some(path) = Self::path() else {
            return Ok(Self::default());
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &std::path::Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("in {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let table: toml::Table = toml::from_str(text)?;
        let missing: Vec<&str> = NEWER_PARAMS
            .iter()
            .copied()
            .filter(|key| {
                !table
                    .get("params")
                    .and_then(|p| p.as_table())
                    .is_some_and(|p| p.contains_key(*key))
            })
            .collect();
        let mut settings: Self = table.try_into()?;
        settings.params = complete_params(settings.params, &missing);
        Ok(settings.sanitized())
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let Some(path) = Self::path() else {
            return Ok(());
        };
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let text = toml::to_string_pretty(self)?;
        // Write next to the target and rename, so a crash cannot leave a
        // half-written file behind.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_toml() {
        let s = Settings {
            params: Params {
                target_lufs: -16.0,
                ..Params::preset(Preset::Night)
            },
            volume_db: -6.0,
            route: Route::Devices,
            capture_device: Some("WASAPI:{abc}".into()),
            surround: Surround::MixDown,
            profiles: Profiles {
                enabled: true,
                rules: vec![crate::profiles::Rule {
                    output: Some("Headphones".into()),
                    between: Some(["22:00".parse().unwrap(), "07:00".parse().unwrap()]),
                    ..crate::profiles::Rule::new(Preset::Night)
                }],
            },
            ..Settings::default()
        };
        let text = toml::to_string_pretty(&s).unwrap();
        assert_eq!(Settings::parse(&text).unwrap(), s);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s = Settings::parse("volume_db = -3.0\n[params]\ncomp_ratio = 5.0\n").unwrap();
        assert_eq!(s.volume_db, -3.0);
        assert_eq!(s.params.comp_ratio, 5.0);
        assert_eq!(s.params.target_lufs, Params::default().target_lufs);
        assert_eq!(s.route, Route::Auto);
        assert_eq!(Settings::parse("").unwrap(), Settings::default());
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let s = Settings::parse("volume_db = 12.0\nsafety_ms = -1.0\n[params]\ncomp_ratio = 0.1\n").unwrap();
        assert_eq!(s.volume_db, 0.0);
        assert_eq!(s.safety_ms, 0.0);
        assert_eq!(s.params.comp_ratio, 1.0);
    }

    /// The `[params]` table a version without speech leveling and dialogue
    /// enhancement wrote for a preset.
    fn old_params_table(preset: Preset) -> String {
        let mut text = toml::to_string(&Settings {
            params: Params {
                target_lufs: -18.0,
                ..Params::preset(preset)
            },
            ..Settings::default()
        })
        .unwrap();
        text = text
            .lines()
            .filter(|l| !NEWER_PARAMS.iter().any(|k| l.starts_with(k)))
            .collect::<Vec<_>>()
            .join("\n");
        text
    }

    #[test]
    fn older_files_keep_their_preset() {
        for preset in [Preset::Gentle, Preset::Movie, Preset::Night] {
            let s = Settings::parse(&old_params_table(preset)).unwrap();
            assert_eq!(s.params.matching_preset(), Some(preset));
            assert_eq!(s.params.target_lufs, -18.0);
        }
        // A setting that is written down is kept, even if it now means that
        // no preset matches.
        let text = old_params_table(Preset::Night).replace("[params]", "[params]\ndialogue_boost_db = 1.0");
        let s = Settings::parse(&text).unwrap();
        assert_eq!(s.params.dialogue_boost_db, 1.0);
        assert_eq!(s.params.matching_preset(), None);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(Settings::parse("volume_db = \"loud\"").is_err());
        assert!(Settings::parse("not toml at all [").is_err());
    }

    #[test]
    fn save_and_load_file() {
        let dir = std::env::temp_dir().join(format!("sounds-good-test-{}", std::process::id()));
        let path = dir.join("nested").join("config.toml");
        let s = Settings {
            volume_db: -9.0,
            ..Settings::default()
        };
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path).unwrap(), s);
        assert_eq!(
            Settings::load_from(&dir.join("absent.toml")).unwrap(),
            Settings::default()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
