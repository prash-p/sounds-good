//! Where the APO stands, and what the user has to do about it.
//!
//! Plain values, read from the system by [`super::system::status`]; the
//! decision of what to ask of the user is made here, and tested
//! everywhere.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use sounds_good_link::LAYOUT_VERSION;

use super::plan::Placement;
use crate::backend::looks_virtual;

/// An output device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    pub name: String,
    /// Plugged in and enabled (as opposed to a jack with nothing in it).
    pub active: bool,
    pub is_default: bool,
}

/// The installed component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    /// The program's version that installed it.
    pub version: String,
    /// The version of the shared file's layout it speaks.
    pub link_version: u32,
    pub dll: PathBuf,
    pub dll_present: bool,
}

impl Installed {
    /// Whether it is the one this program comes with, and complete.
    pub fn is_current(&self) -> bool {
        self.version == env!("CARGO_PKG_VERSION") && self.link_version == LAYOUT_VERSION && self.dll_present
    }
}

/// An output device, as far as the APO is concerned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceStatus {
    pub endpoint: Endpoint,
    /// Where the APO is in the device's effects, if it is.
    pub placement: Option<Placement>,
    /// Sounds Good set it up here (it may have been taken out since, by a
    /// driver update).
    pub recorded: bool,
    /// The device's own effect the APO runs after it.
    pub hosted: Option<u128>,
    /// "Audio enhancements" are off for the device: no effect loads.
    pub enhancements_off: bool,
}

impl DeviceStatus {
    /// Whether the sound played on this device goes through the APO.
    pub fn is_ready(&self) -> bool {
        self.placement.is_some() && !self.enhancements_off
    }

    /// What is the matter, in a few words, when it is not ready.
    pub fn problem(&self) -> Option<String> {
        let name = &self.endpoint.name;
        Some(match (self.placement, self.recorded, self.enhancements_off) {
            (Some(_), _, false) => return None,
            (Some(_), _, true) => format!("Audio enhancements were switched off for {name}"),
            (None, true, _) => format!("A driver update took Sounds Good out of {name}"),
            (None, false, _) => format!("Sounds Good is not set up for {name}"),
        })
    }

    /// Whether removing it here has anything to remove.
    pub fn is_removable(&self) -> bool {
        self.placement.is_some() || self.recorded
    }
}

/// Where the APO stands on this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub installed: Option<Installed>,
    /// The output devices, the default first.
    pub devices: Vec<DeviceStatus>,
}

impl Status {
    pub fn default_device(&self) -> Option<&DeviceStatus> {
        self.devices.iter().find(|d| d.endpoint.is_default)
    }
}

/// What the user has to do for the sound to be processed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    /// Nothing.
    Nothing,
    /// The component cannot go on this computer; why.
    Unsupported(String),
    /// Set it up: it is not there.
    Install,
    /// Set it up again: another version of the program set it up (or its
    /// DLL is gone).
    Update,
    /// Set it up on the device Windows plays on: it is not there, or no
    /// longer works there.
    Device { id: String, name: String, problem: String },
    /// Make another device Windows' output: it plays into a virtual cable,
    /// as set up for the route between two devices, and nobody hears that.
    Cable { name: String },
}

/// What the user has to do, given where the component stands and whether
/// it can go on this computer at all.
pub fn need(status: &Status, unsupported: Option<&str>) -> Need {
    if let Some(why) = unsupported {
        return Need::Unsupported(why.to_string());
    }
    let Some(installed) = &status.installed else {
        return Need::Install;
    };
    if !installed.is_current() {
        return Need::Update;
    }
    let Some(device) = status.default_device() else {
        return Need::Nothing;
    };
    match device.problem() {
        None => Need::Nothing,
        // Set up on purpose on a cable (to record what it does), it counts
        // as a device like any other.
        Some(_) if looks_virtual(&device.endpoint.name) && !device.is_removable() => Need::Cable {
            name: device.endpoint.name.clone(),
        },
        Some(problem) => Need::Device {
            id: device.endpoint.id.clone(),
            name: device.endpoint.name.clone(),
            problem,
        },
    }
}

/// Setting up without being asked, when the window opens.
///
/// On this route the program does nothing until the component is in place,
/// so opening the window is taken as the wish to set it up, and Windows'
/// administrator prompt is where the person says yes or no. The setup
/// starts once the window has been on screen for a moment, so that the
/// window explains the prompt that comes up over it, and only for what
/// needs no choosing: the component missing, or from another version. A
/// device added later, or a cable as the output, stays the window's to
/// point out.
///
/// It is not started again in this run of the program after the person
/// declined, or after the setup failed, nor while they had removed the
/// component themselves: then the window's button is the way.
#[derive(Debug, Default)]
pub struct AutoSetup {
    /// When the window was last shown, until that showing was considered.
    shown_at: Option<Instant>,
    /// Declined, or failed, in this run.
    held_back: bool,
}

/// What [`AutoSetup::step`] says to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoStep {
    /// Nothing.
    Nothing,
    /// Start in this long; until then, say it is about to start.
    Soon(Duration),
    /// Start setting up now.
    Start,
}

impl AutoSetup {
    /// How long the window is on screen before Windows' prompt comes.
    pub const DELAY: Duration = Duration::from_millis(800);

    /// The window came on screen.
    pub fn shown(&mut self, now: Instant) {
        if !self.held_back {
            self.shown_at = Some(now);
        }
    }

    /// The window went off screen, or the route is not the one that needs
    /// the component: nothing to do for this showing.
    pub fn pass(&mut self) {
        self.shown_at = None;
    }

    /// The person declined, or the setup failed: not again in this run.
    pub fn hold_back(&mut self) {
        self.held_back = true;
        self.shown_at = None;
    }

    /// What to do now, given what the component needs and whether the
    /// person removed it themselves.
    pub fn step(&mut self, need: &Need, removed_by_user: bool, now: Instant) -> AutoStep {
        let Some(at) = self.shown_at else {
            return AutoStep::Nothing;
        };
        if removed_by_user || !matches!(need, Need::Install | Need::Update) {
            self.shown_at = None;
            return AutoStep::Nothing;
        }
        let waited = now.saturating_duration_since(at);
        if waited < Self::DELAY {
            return AutoStep::Soon(Self::DELAY - waited);
        }
        self.shown_at = None;
        AutoStep::Start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, is_default: bool, placement: Option<Placement>) -> DeviceStatus {
        DeviceStatus {
            endpoint: Endpoint {
                id: format!("id of {name}"),
                name: name.into(),
                active: true,
                is_default,
            },
            placement,
            recorded: placement.is_some(),
            hosted: None,
            enhancements_off: false,
        }
    }

    fn installed() -> Installed {
        Installed {
            version: env!("CARGO_PKG_VERSION").into(),
            link_version: LAYOUT_VERSION,
            dll: PathBuf::from(r"C:\Program Files\Sounds Good\sounds_good_apo.dll"),
            dll_present: true,
        }
    }

    fn status(devices: Vec<DeviceStatus>) -> Status {
        Status {
            installed: Some(installed()),
            devices,
        }
    }

    #[test]
    fn nothing_to_do_once_the_default_device_is_set_up() {
        let s = status(vec![
            device("Speakers", true, Some(Placement::Mode)),
            device("Headphones", false, None),
        ]);
        assert_eq!(need(&s, None), Need::Nothing);
        // No output device at all: nothing to ask.
        assert_eq!(need(&status(vec![]), None), Need::Nothing);
    }

    #[test]
    fn first_the_component_then_the_device() {
        assert_eq!(need(&Status::default(), Some("ARM")), Need::Unsupported("ARM".into()));
        assert_eq!(need(&Status::default(), None), Need::Install);
        let mut s = status(vec![device("Speakers", true, None)]);
        s.installed.as_mut().unwrap().version = "0.0.1".into();
        assert_eq!(need(&s, None), Need::Update);
        s.installed = Some(Installed {
            dll_present: false,
            ..installed()
        });
        assert_eq!(need(&s, None), Need::Update);
        s.installed = Some(installed());
        assert_eq!(
            need(&s, None),
            Need::Device {
                id: "id of Speakers".into(),
                name: "Speakers".into(),
                problem: "Sounds Good is not set up for Speakers".into()
            }
        );
    }

    #[test]
    fn what_went_wrong_on_a_device_is_said() {
        let mut d = device("Speakers", true, Some(Placement::Mode));
        d.enhancements_off = true;
        assert!(!d.is_ready());
        assert!(matches!(need(&status(vec![d.clone()]), None),
            Need::Device { problem, .. } if problem.starts_with("Audio enhancements were switched off")));
        d.enhancements_off = false;
        d.placement = None;
        assert!(d.is_removable());
        assert!(matches!(need(&status(vec![d]), None),
            Need::Device { problem, .. } if problem.starts_with("A driver update")));
    }

    #[test]
    fn a_cable_as_default_output_is_pointed_out() {
        let s = status(vec![
            device("CABLE Input (VB-Audio Virtual Cable)", true, None),
            device("Speakers", false, Some(Placement::Mode)),
        ]);
        assert_eq!(
            need(&s, None),
            Need::Cable {
                name: "CABLE Input (VB-Audio Virtual Cable)".into()
            }
        );
        // Unless it was set up there on purpose.
        let s = status(vec![device(
            "CABLE Input (VB-Audio Virtual Cable)",
            true,
            Some(Placement::Mode),
        )]);
        assert_eq!(need(&s, None), Need::Nothing);
    }

    #[test]
    fn opening_the_window_sets_it_up_after_a_moment() {
        let t0 = Instant::now();
        let mut auto = AutoSetup::default();
        // Not before the window is shown.
        assert_eq!(auto.step(&Need::Install, false, t0), AutoStep::Nothing);
        auto.shown(t0);
        let half = AutoSetup::DELAY / 2;
        assert_eq!(
            auto.step(&Need::Install, false, t0 + half),
            AutoStep::Soon(AutoSetup::DELAY - half)
        );
        assert_eq!(auto.step(&Need::Install, false, t0 + AutoSetup::DELAY), AutoStep::Start);
        // Once for each showing.
        assert_eq!(
            auto.step(&Need::Install, false, t0 + 2 * AutoSetup::DELAY),
            AutoStep::Nothing
        );
        let t1 = t0 + 10 * AutoSetup::DELAY;
        auto.shown(t1);
        assert_eq!(auto.step(&Need::Update, false, t1 + AutoSetup::DELAY), AutoStep::Start);
    }

    #[test]
    fn only_what_needs_no_choosing_is_set_up_by_itself() {
        let t0 = Instant::now();
        let later = t0 + AutoSetup::DELAY;
        for need in [
            Need::Nothing,
            Need::Unsupported("ARM".into()),
            Need::Device {
                id: "id".into(),
                name: "Headset".into(),
                problem: "Sounds Good is not set up for Headset".into(),
            },
            Need::Cable {
                name: "CABLE Input".into(),
            },
        ] {
            let mut auto = AutoSetup::default();
            auto.shown(t0);
            assert_eq!(auto.step(&need, false, later), AutoStep::Nothing, "{need:?}");
            // Considered once: the component going missing later in this
            // showing (removed from Windows' settings, say) brings no prompt.
            assert_eq!(auto.step(&Need::Install, false, later), AutoStep::Nothing);
        }
    }

    #[test]
    fn a_no_is_respected() {
        let t0 = Instant::now();
        let later = t0 + AutoSetup::DELAY;
        // Removed by the person: they set it up again themselves.
        let mut auto = AutoSetup::default();
        auto.shown(t0);
        assert_eq!(auto.step(&Need::Install, true, later), AutoStep::Nothing);
        // Declined: not again in this run, however often the window opens.
        let mut auto = AutoSetup::default();
        auto.shown(t0);
        assert_eq!(auto.step(&Need::Install, false, later), AutoStep::Start);
        auto.hold_back();
        auto.shown(later);
        assert_eq!(
            auto.step(&Need::Install, false, later + AutoSetup::DELAY),
            AutoStep::Nothing
        );
        // Another route, or the window closed before the moment passed.
        let mut auto = AutoSetup::default();
        auto.shown(t0);
        auto.pass();
        assert_eq!(auto.step(&Need::Install, false, later), AutoStep::Nothing);
    }
}
