//! Automatic presets: rules that pick a preset by what is going on.
//!
//! A rule names a preset and the conditions under which it applies: the
//! output device the sound is played on, an app that is playing, the time of
//! day. All of a rule's conditions must hold; the first rule whose conditions
//! hold wins. With none, the user's own choice applies.
//!
//! A rule's preset is applied when the rule starts to apply. The user can
//! still pick another preset or change a setting while it does; that holds
//! until the situation changes (another rule, or none, applies), and is not
//! saved. The user's own settings, which are saved, apply again when no rule
//! does.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sounds_good_dsp::{Params, Preset};

/// A time of day, to the minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeOfDay(u16);

impl TimeOfDay {
    pub fn new(hour: u16, minute: u16) -> Self {
        Self((hour % 24) * 60 + minute % 60)
    }

    pub fn hour(self) -> u16 {
        self.0 / 60
    }

    pub fn minute(self) -> u16 {
        self.0 % 60
    }

    /// The local time now, if the system can tell.
    pub fn now() -> Option<Self> {
        local_time()
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour(), self.minute())
    }
}

impl FromStr for TimeOfDay {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("\"{s}\" is not a time of day like \"22:30\"");
        let (hour, minute) = s.trim().split_once(':').ok_or_else(bad)?;
        let hour: u16 = hour.parse().map_err(|_| bad())?;
        let minute: u16 = minute.parse().map_err(|_| bad())?;
        if hour > 23 || minute > 59 {
            return Err(bad());
        }
        Ok(Self::new(hour, minute))
    }
}

impl Serialize for TimeOfDay {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for TimeOfDay {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// Whether `now` falls between `from` (included) and `to` (not included),
/// going round midnight if `to` is earlier than `from`. Equal times enclose
/// nothing.
fn is_between(now: TimeOfDay, from: TimeOfDay, to: TimeOfDay) -> bool {
    if from <= to {
        from <= now && now < to
    } else {
        now >= from || now < to
    }
}

/// Whether `name` contains `wanted`, ignoring case. Nothing wanted is never
/// found: a condition left empty must not hold everywhere.
fn names(name: &str, wanted: &str) -> bool {
    let wanted = wanted.trim();
    !wanted.is_empty() && name.to_lowercase().contains(&wanted.to_lowercase())
}

/// One rule: a preset and when to use it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub preset: Preset,
    /// While the sound is played on this output device (or one whose name
    /// contains this, ignoring case).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// While this app (or one whose name contains this) is playing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// From the first time of day to the second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub between: Option<[TimeOfDay; 2]>,
}

impl Rule {
    /// A rule that applies under no condition yet.
    pub fn new(preset: Preset) -> Self {
        Self {
            preset,
            output: None,
            app: None,
            between: None,
        }
    }

    /// Whether every condition holds. A rule without conditions never
    /// applies.
    pub fn applies(&self, situation: &Situation) -> bool {
        if self.output.is_none() && self.app.is_none() && self.between.is_none() {
            return false;
        }
        let output = self
            .output
            .as_deref()
            .is_none_or(|wanted| situation.output.as_deref().is_some_and(|output| names(output, wanted)));
        let app = self.app.as_deref().is_none_or(|wanted| {
            situation
                .apps
                .as_deref()
                .is_some_and(|apps| apps.iter().any(|app| names(app, wanted)))
        });
        let time = self
            .between
            .is_none_or(|[from, to]| situation.time.is_some_and(|now| is_between(now, from, to)));
        output && app && time
    }

    /// The conditions in words: "playing on Speakers, 22:00 to 07:00".
    pub fn conditions(&self) -> String {
        let mut parts = Vec::new();
        if let Some(output) = &self.output {
            parts.push(format!("playing on {output}"));
        }
        if let Some(app) = &self.app {
            parts.push(format!("while {app} plays"));
        }
        if let Some([from, to]) = self.between {
            parts.push(format!("{from} to {to}"));
        }
        if parts.is_empty() {
            "no conditions yet".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// The rules and whether they are followed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profiles {
    pub enabled: bool,
    /// Tried in order.
    pub rules: Vec<Rule>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
        }
    }
}

impl Profiles {
    /// The first rule that applies, if they are followed.
    pub fn pick(&self, situation: &Situation) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        self.rules.iter().position(|rule| rule.applies(situation))
    }

    /// Whether any rule asks about the apps that are playing.
    pub fn need_apps(&self) -> bool {
        self.enabled && self.rules.iter().any(|r| r.app.is_some())
    }
}

/// What is going on, as far as the rules ask.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Situation {
    /// The output device the sound is played on, if known.
    pub output: Option<String>,
    /// The apps playing, or `None` where the route cannot tell.
    pub apps: Option<Vec<String>>,
    /// The local time of day.
    pub time: Option<TimeOfDay>,
}

/// The rule in force, if any, and the settings it gave.
#[derive(Clone, Debug, Default)]
pub struct Automatic {
    active: Option<Active>,
}

#[derive(Clone, Debug)]
struct Active {
    index: usize,
    rule: Rule,
    /// The rule's preset at first; then whatever the user makes of it.
    params: Params,
}

impl Automatic {
    /// Applies the rule for `situation`, if it is not the one in force
    /// already; `own` are the user's own settings, for when none applies.
    /// Returns whether the settings in force changed.
    pub fn follow(&mut self, profiles: &Profiles, situation: &Situation, own: &Params) -> bool {
        let pick = profiles.pick(situation);
        let unchanged = match (&self.active, pick) {
            (Some(active), Some(i)) => active.index == i && active.rule == profiles.rules[i],
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return false;
        }
        self.active = pick.map(|index| {
            let rule = profiles.rules[index].clone();
            let mut params = *own;
            params.apply_preset(rule.preset);
            log::info!("automatic presets: {} ({})", rule.preset.name(), rule.conditions());
            Active { index, rule, params }
        });
        if self.active.is_none() {
            log::info!("automatic presets: no rule applies; back to the chosen settings");
        }
        true
    }

    /// The rule in force and its place in the list.
    pub fn rule(&self) -> Option<(usize, &Rule)> {
        self.active.as_ref().map(|a| (a.index, &a.rule))
    }

    /// The settings in force: those of the rule, or the user's own.
    pub fn in_force<'a>(&'a self, own: &'a Params) -> &'a Params {
        self.active.as_ref().map_or(own, |a| &a.params)
    }

    pub fn in_force_mut<'a>(&'a mut self, own: &'a mut Params) -> &'a mut Params {
        self.active.as_mut().map_or(own, |a| &mut a.params)
    }

    /// After a change to the settings in force: copies what is not part of
    /// a preset (on or off, and the loudness) into the user's own settings,
    /// which keep them for when the rule stops applying, and get saved.
    pub fn keep_shared_settings(&self, own: &mut Params) {
        if let Some(active) = &self.active {
            own.enabled = active.params.enabled;
            own.target_lufs = active.params.target_lufs;
        }
    }
}

#[cfg(unix)]
fn local_time() -> Option<TimeOfDay> {
    extern "C" {
        /// POSIX; not in the `libc` crate.
        fn tzset();
    }
    // SAFETY: `tzset` takes nothing; `localtime_r` is given valid pointers,
    // and `tm` is plain data that it fills in when it succeeds.
    unsafe {
        // Picks up a change of time zone (travel) while running.
        tzset();
        let now = libc::time(std::ptr::null_mut());
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        if libc::localtime_r(&now, tm.as_mut_ptr()).is_null() {
            return None;
        }
        let tm = tm.assume_init();
        Some(TimeOfDay::new(tm.tm_hour as u16, tm.tm_min as u16))
    }
}

#[cfg(windows)]
fn local_time() -> Option<TimeOfDay> {
    // SAFETY: plain call returning a value.
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Some(TimeOfDay::new(now.wHour, now.wMinute))
}

#[cfg(not(any(unix, windows)))]
fn local_time() -> Option<TimeOfDay> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> TimeOfDay {
        text.parse().unwrap()
    }

    fn situation(output: Option<&str>, apps: Option<&[&str]>, time: Option<&str>) -> Situation {
        Situation {
            output: output.map(str::to_string),
            apps: apps.map(|a| a.iter().map(|s| s.to_string()).collect()),
            time: time.map(at),
        }
    }

    #[test]
    fn times_of_day() {
        assert_eq!(at("7:05").to_string(), "07:05");
        assert_eq!(at(" 23:59 "), TimeOfDay::new(23, 59));
        for bad in ["24:00", "12:60", "12", "noon", "-1:00", ""] {
            assert!(bad.parse::<TimeOfDay>().is_err(), "{bad}");
        }
        assert!(is_between(at("23:00"), at("22:00"), at("07:00")));
        assert!(is_between(at("06:59"), at("22:00"), at("07:00")));
        assert!(!is_between(at("07:00"), at("22:00"), at("07:00")));
        assert!(!is_between(at("12:00"), at("22:00"), at("07:00")));
        assert!(is_between(at("09:00"), at("09:00"), at("17:00")));
        assert!(!is_between(at("17:00"), at("09:00"), at("17:00")));
        assert!(!is_between(at("09:00"), at("09:00"), at("09:00")));
        let now = TimeOfDay::now().expect("the local time");
        assert!(now.hour() < 24 && now.minute() < 60);
    }

    #[test]
    fn every_condition_must_hold() {
        let rule = Rule {
            output: Some("headphones".into()),
            app: Some("spotify".into()),
            between: Some([at("22:00"), at("07:00")]),
            ..Rule::new(Preset::Night)
        };
        let all = situation(
            Some("WH-1000XM4 Headphones"),
            Some(&["Firefox", "Spotify"]),
            Some("23:30"),
        );
        assert!(rule.applies(&all));
        let mut s = all.clone();
        s.output = Some("Speakers".into());
        assert!(!rule.applies(&s));
        let mut s = all.clone();
        s.apps = Some(vec!["Firefox".into()]);
        assert!(!rule.applies(&s));
        let mut s = all.clone();
        s.apps = None;
        assert!(!rule.applies(&s), "unknown apps do not count as playing");
        let mut s = all.clone();
        s.time = Some(at("12:00"));
        assert!(!rule.applies(&s));
        let mut s = all;
        s.output = None;
        assert!(!rule.applies(&s), "an unknown output is not the one wanted");

        // Conditions that are not set do not matter.
        let rule = Rule {
            output: Some("Speakers".into()),
            ..Rule::new(Preset::Night)
        };
        assert!(rule.applies(&situation(Some("MacBook Pro Speakers"), None, None)));
        // No conditions, or empty ones, apply nowhere.
        assert!(!Rule::new(Preset::Night).applies(&situation(Some("x"), Some(&["y"]), Some("12:00"))));
        let rule = Rule {
            app: Some(" ".into()),
            ..Rule::new(Preset::Night)
        };
        assert!(!rule.applies(&situation(None, Some(&["Spotify"]), None)));
    }

    #[test]
    fn the_first_rule_that_applies_wins() {
        let mut profiles = Profiles {
            enabled: true,
            rules: vec![
                Rule {
                    output: Some("Headphones".into()),
                    ..Rule::new(Preset::Gentle)
                },
                Rule {
                    between: Some([at("22:00"), at("07:00")]),
                    ..Rule::new(Preset::Night)
                },
                Rule {
                    output: Some("Speakers".into()),
                    ..Rule::new(Preset::Movie)
                },
            ],
        };
        let late_on_headphones = situation(Some("Headphones"), None, Some("23:00"));
        assert_eq!(profiles.pick(&late_on_headphones), Some(0));
        assert_eq!(
            profiles.pick(&situation(Some("Speakers"), None, Some("23:00"))),
            Some(1)
        );
        assert_eq!(
            profiles.pick(&situation(Some("Speakers"), None, Some("12:00"))),
            Some(2)
        );
        assert_eq!(profiles.pick(&situation(Some("HDMI"), None, Some("12:00"))), None);
        profiles.enabled = false;
        assert_eq!(profiles.pick(&late_on_headphones), None);
    }

    #[test]
    fn a_rule_applies_its_preset_until_the_situation_changes() {
        let profiles = Profiles {
            enabled: true,
            rules: vec![Rule {
                output: Some("Speakers".into()),
                ..Rule::new(Preset::Night)
            }],
        };
        let mut own = Params {
            target_lufs: -20.0,
            ..Params::preset(Preset::Gentle)
        };
        let speakers = situation(Some("Speakers"), None, None);
        let headphones = situation(Some("Headphones"), None, None);
        let mut auto = Automatic::default();

        assert!(!auto.follow(&profiles, &headphones, &own));
        assert_eq!(auto.in_force(&own), &own);

        assert!(auto.follow(&profiles, &speakers, &own));
        assert_eq!(auto.rule().map(|(i, _)| i), Some(0));
        let night = *auto.in_force(&own);
        assert_eq!(night.matching_preset(), Some(Preset::Night));
        assert_eq!(night.target_lufs, -20.0, "the loudness setting is the user's");

        // The user picks another preset meanwhile: it holds while the rule
        // applies, and is not taken for their own settings.
        auto.in_force_mut(&mut own).apply_preset(Preset::Movie);
        assert!(!auto.follow(&profiles, &speakers, &own));
        assert_eq!(auto.in_force(&own).matching_preset(), Some(Preset::Movie));
        assert_eq!(own.matching_preset(), Some(Preset::Gentle));

        // Switching off and the loudness are not part of a preset: they
        // stay as set when the rule stops applying.
        auto.in_force_mut(&mut own).enabled = false;
        auto.in_force_mut(&mut own).target_lufs = -18.0;
        auto.keep_shared_settings(&mut own);
        assert!(auto.follow(&profiles, &headphones, &own));
        assert_eq!(auto.rule(), None);
        let back = auto.in_force(&own);
        assert_eq!(back.matching_preset(), Some(Preset::Gentle));
        assert!(!back.enabled);
        assert_eq!(back.target_lufs, -18.0);

        // Changing the rule in force applies it afresh.
        assert!(auto.follow(&profiles, &speakers, &own));
        auto.in_force_mut(&mut own).apply_preset(Preset::Movie);
        let mut changed = profiles.clone();
        changed.rules[0].preset = Preset::Leveling;
        assert!(auto.follow(&changed, &speakers, &own));
        assert_eq!(auto.in_force(&own).matching_preset(), Some(Preset::Leveling));
    }

    #[test]
    fn rules_read_and_write_as_toml() {
        let profiles = Profiles {
            enabled: true,
            rules: vec![
                Rule {
                    output: Some("Speakers".into()),
                    between: Some([at("22:00"), at("07:30")]),
                    ..Rule::new(Preset::Night)
                },
                Rule {
                    app: Some("Spotify".into()),
                    ..Rule::new(Preset::Leveling)
                },
            ],
        };
        let text = toml::to_string(&profiles).unwrap();
        assert!(text.contains("between = [\"22:00\", \"07:30\"]"), "{text}");
        assert_eq!(
            text.matches("app = ").count(),
            1,
            "unset conditions are left out:\n{text}"
        );
        assert_eq!(text.matches("output = ").count(), 1, "{text}");
        assert_eq!(toml::from_str::<Profiles>(&text).unwrap(), profiles);

        let written_by_hand = "[[rules]]\npreset = \"night\"\nbetween = [\"23:00\", \"6:00\"]\n";
        let p: Profiles = toml::from_str(written_by_hand).unwrap();
        assert!(p.enabled);
        assert_eq!(p.rules[0].between, Some([at("23:00"), at("06:00")]));
        assert!(toml::from_str::<Profiles>("[[rules]]\npreset = \"night\"\nbetween = [\"late\", \"6:00\"]\n").is_err());
    }
}
