//! The ways of getting system audio through the processor.
//!
//! | Route      | Platform     | How                                            |
//! |------------|--------------|------------------------------------------------|
//! | `PipeWire` | Linux        | a virtual output device inside the audio graph |
//! | `Tap`      | macOS 14.2+  | a Core Audio tap on all system audio           |
//! | `Devices`  | everywhere   | capture from one device, play on another       |
//!
//! The first two run capture and playback in one callback on one clock and
//! add no buffering at all. `Devices` goes through [`crate::bridge`].

use std::sync::Arc;

use anyhow::bail;

use crate::config::{Route, Settings};
use crate::engine::Stop;
use crate::shared::Shared;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub mod buffers;
pub mod devices;
#[cfg(target_os = "linux")]
pub mod pipewire;
#[cfg(target_os = "macos")]
pub mod tap;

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
    routes.push(Route::Devices);
    routes
}

/// Replaces [`Route::Auto`] by the best concrete route here.
pub fn resolve(route: Route) -> Route {
    match route {
        Route::Auto => available_routes()[0],
        other => other,
    }
}

/// Lists the devices relevant to a route.
pub fn list_devices(route: Route) -> anyhow::Result<DeviceList> {
    match resolve(route) {
        #[cfg(target_os = "linux")]
        Route::PipeWire => pipewire::list_devices(),
        #[cfg(target_os = "macos")]
        Route::Tap => tap::list_devices(),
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
