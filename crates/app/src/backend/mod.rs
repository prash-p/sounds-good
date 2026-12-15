//! The ways of getting system audio through the processor.
//!
//! | Route      | Platform     | How                                            |
//! |------------|--------------|------------------------------------------------|
//! | `PipeWire` | Linux        | a virtual output device inside the audio graph |
//! | `Tap`      | macOS 14.2+  | a Core Audio tap on all system audio           |
//! | `Apo`      | Windows      | inside the audio engine, as a device's effect  |
//! | `Devices`  | everywhere   | capture from one device, play on another       |
//!
//! The first two run capture and playback in one callback on one clock and
//! add no buffering of their own; `Apo` does not even run here, but in
//! Windows' audio engine, which this only hands the settings to. `Devices`
//! goes through [`crate::bridge`].
//!
//! What each costs in delay was measured; see the README. In short:
//! `PipeWire` adds the 1.5 ms look-ahead and nothing else, `Devices` about
//! 26-30 ms on Linux and macOS and well over 100 ms through a virtual cable
//! on Windows (most of it the cable's), and the macOS tap, although nothing
//! of ours buffers in it, 60-100 ms, because Core Audio hands a tap's sound
//! over late. `Apo` adds the look-ahead and nothing else.

use std::sync::Arc;

use anyhow::bail;

use crate::config::{Route, Settings};
use crate::engine::Stop;
use crate::shared::Shared;

#[cfg(windows)]
pub mod apo;
pub mod apps;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod buffers;
pub mod devices;
#[cfg(target_os = "linux")]
pub mod pipewire;
#[cfg(target_os = "macos")]
pub mod tap;
pub mod volume;

/// A device the user can pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable identifier, stored in the settings.
    pub id: String,
    /// Name to show.
    pub name: String,
    /// Whether the system currently uses it by default.
    pub is_default: bool,
}

/// Devices that can be chosen for a route.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceList {
    /// Where processed audio can be played.
    pub outputs: Vec<DeviceInfo>,
    /// Where audio can be captured from (`Devices` route only).
    pub captures: Vec<DeviceInfo>,
}

/// Routes that work on this platform, best first.
#[allow(clippy::vec_init_then_push)] // the list depends on the platform
pub fn available_routes() -> Vec<Route> {
    let mut routes = Vec::new();
    #[cfg(target_os = "linux")]
    routes.push(Route::PipeWire);
    #[cfg(target_os = "macos")]
    if tap::is_supported() {
        routes.push(Route::Tap);
    }
    #[cfg(windows)]
    if crate::apo::system::architecture_problem().is_none() {
        routes.push(Route::Apo);
    }
    routes.push(Route::Devices);
    routes
}

/// Replaces [`Route::Auto`] by the best concrete route here.
pub fn resolve(route: Route) -> Route {
    match route {
        Route::Auto => automatic(),
        other => other,
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn automatic() -> Route {
    available_routes()[0]
}

/// On Windows the route inside the audio engine is the choice, once it is
/// set up, and for everyone who has not set anything up (who is asked to
/// set it up). Someone who made a virtual cable the system output, and has
/// not set up the audio engine route, has prepared the route between two
/// devices instead, which keeps working as it did.
#[cfg(windows)]
fn automatic() -> Route {
    use std::time::{Duration, Instant};

    use crate::apo::system;

    let mut last = AUTOMATIC.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, route)) = *last {
        if at.elapsed() < Duration::from_secs(1) {
            return route;
        }
    }
    let route = if system::architecture_problem().is_some() {
        Route::Devices
    } else if system::installed().is_ok_and(|i| i.is_some()) {
        Route::Apo
    } else if system::default_endpoint().is_some_and(|d| looks_virtual(&d.name)) {
        Route::Devices
    } else {
        Route::Apo
    };
    *last = Some((Instant::now(), route));
    route
}

/// On macOS the tap needs nothing installed, so it is the choice for
/// everyone who has not set anything up. Someone who made a loopback device
/// (BlackHole) the system output has prepared the faster route between two
/// devices, and a tap on a device nobody listens to would be of no use.
#[cfg(target_os = "macos")]
fn automatic() -> Route {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    // Asked for on every frame of the window; looked up once a second.
    static LAST: Mutex<Option<(Instant, Route)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, route)) = *last {
        if at.elapsed() < Duration::from_secs(1) {
            return route;
        }
    }
    let plays_into_loopback = tap::default_output_name().is_some_and(|name| looks_virtual(&name));
    let route = if tap::is_supported() && !plays_into_loopback {
        Route::Tap
    } else {
        Route::Devices
    };
    *last = Some((Instant::now(), route));
    route
}

/// The last choice of [`automatic`] and when it was made. It is asked for
/// on every frame of the window, and looked up once a second.
#[cfg(windows)]
static AUTOMATIC: std::sync::Mutex<Option<(std::time::Instant, Route)>> = std::sync::Mutex::new(None);

/// Makes [`Route::Auto`] look again at what is set up, at once: after the
/// audio engine route was set up or removed.
#[cfg(windows)]
pub fn forget_automatic() {
    *AUTOMATIC.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Lists the devices relevant to a route.
pub fn list_devices(route: Route) -> anyhow::Result<DeviceList> {
    match resolve(route) {
        #[cfg(target_os = "linux")]
        Route::PipeWire => pipewire::list_devices(),
        #[cfg(target_os = "macos")]
        Route::Tap => tap::list_devices(),
        #[cfg(windows)]
        Route::Apo => apo::list_devices(),
        Route::Devices => devices::list_devices(),
        other => bail!("{} is not available on this system", other.label()),
    }
}

/// Runs a route until `stop` is requested (returns `Ok`) or it fails.
pub fn run(settings: &Settings, shared: &Arc<Shared>, stop: &Arc<Stop>) -> anyhow::Result<()> {
    match resolve(settings.route) {
        #[cfg(target_os = "linux")]
        Route::PipeWire => pipewire::run(settings, shared, stop),
        #[cfg(target_os = "macos")]
        Route::Tap => tap::run(settings, shared, stop),
        #[cfg(windows)]
        Route::Apo => apo::run(settings, shared, stop),
        Route::Devices => devices::run(settings, shared, stop),
        other => bail!("{} is not available on this system", other.label()),
    }
}

/// True for names of devices that exist to carry audio between programs
/// rather than to make sound.
pub fn looks_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    [
        "cable",
        "vb-audio",
        "voicemeeter",
        "blackhole",
        "soundflower",
        "loopback",
        "virtual",
        "null output",
        "monitor of",
    ]
    .iter()
    .any(|k| name.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_device_names() {
        for name in [
            "CABLE Input (VB-Audio Virtual Cable)",
            "BlackHole 2ch",
            "VoiceMeeter Input",
            "Loopback Audio",
            "Monitor of Built-in Audio",
        ] {
            assert!(looks_virtual(name), "{name}");
        }
        for name in ["Speakers (Realtek(R) Audio)", "MacBook Pro Speakers", "HDA Intel PCH"] {
            assert!(!looks_virtual(name), "{name}");
        }
    }

    #[test]
    fn auto_resolves_to_something_concrete() {
        assert_ne!(resolve(Route::Auto), Route::Auto);
        assert_eq!(resolve(Route::Devices), Route::Devices);
        assert!(available_routes().contains(&Route::Devices));
    }
}
