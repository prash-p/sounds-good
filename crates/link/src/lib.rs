//! What Sounds Good's window and its Windows audio component share.
//!
//! On Windows the processing runs inside the system's audio engine, as an
//! audio processing object (APO): a DLL that `audiodg.exe` loads for each
//! output device it was set up on, and that processes the mix of all
//! programs on its way to the device. The window runs in the user's session;
//! the APO in a service's process. They meet in a small file that both map
//! into memory, laid out as a [`Region`]:
//!
//! * the window writes the settings, the volume, and a heartbeat that says
//!   it is running ([`Control`]);
//! * every APO instance (one per output device) writes what it is doing and
//!   its meters into a [`Slot`] of its own.
//!
//! Everything in the region is an atomic, so neither side ever waits for the
//! other and the APO's audio thread stays real-time safe. [`Engine`] is the
//! APO's processing, kept here, free of any platform API, so that it is
//! tested on every system.
//!
//! The layout is versioned ([`LAYOUT_VERSION`]). A window and an APO of
//! different layouts ignore each other: the APO passes the sound through
//! untouched, and the window offers to update the component.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

mod engine;
#[cfg(windows)]
pub mod file;
mod region;

pub use engine::Engine;
pub use region::{flags, Control, Region, Slot, SlotState, SLOTS};

/// The APO's COM class id, `{545AEFC6-2740-41FE-986F-B67FDB4C5275}`.
pub const APO_CLSID: u128 = 0x545aefc6_2740_41fe_986f_b67fdb4c5275;

/// The name the audio engine shows for the APO.
pub const APO_NAME: &str = "Sounds Good";

/// The APO's copyright line.
pub const APO_COPYRIGHT: &str = "Sounds Good contributors, MIT License";

/// The APO's major and minor version: those of this crate, which moves in
/// step with the rest.
pub fn apo_version() -> (u32, u32) {
    let mut parts = env!("CARGO_PKG_VERSION").split('.').map(|p| p.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Identifies the shared file's contents.
pub const MAGIC: u32 = u32::from_le_bytes(*b"SGlk");

/// Changes whenever the layout of [`Region`] changes.
pub const LAYOUT_VERSION: u32 = 1;

/// Size of the shared file. Larger than [`Region`], which leaves room for it
/// to grow without the file changing size.
pub const FILE_SIZE: usize = 16_384;

/// Name of the folder, under the system's program data folder
/// (`C:\ProgramData`), that holds the shared file.
pub const DATA_DIR: &str = "Sounds Good";

/// Name of the shared file in [`DATA_DIR`].
pub const FILE_NAME: &str = "link.bin";

/// Where the installer records what it set up, under `HKEY_LOCAL_MACHINE`.
pub const REGISTRY_KEY: &str = r"SOFTWARE\Sounds Good\Apo";

/// Under [`REGISTRY_KEY`]: one key per output device the APO was set up on,
/// named by the device's endpoint id.
pub const ENDPOINTS_KEY: &str = "Endpoints";

/// Under an endpoint's key: the class id of the effect that was in the slot
/// the APO took, which the APO loads and runs after its own processing.
pub const HOSTED_VALUE: &str = "Hosted";

/// How long without a heartbeat before the APO decides that the window is
/// gone and passes the sound through untouched, milliseconds.
pub const PRESENT_FOR_MS: u64 = 3_000;

/// How often the window should beat, milliseconds.
pub const BEAT_EVERY_MS: u64 = 250;

/// A slot not written for this long is free for another output device,
/// milliseconds.
pub const STALE_AFTER_MS: u64 = 60_000;

/// A number that stands for an endpoint id (`{0.0.0.00000000}.{…}`), the
/// same on both sides: FNV-1a over the id in lower case. Never zero, which
/// marks a free slot.
pub fn endpoint_key(endpoint_id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for c in endpoint_id.chars().flat_map(char::to_lowercase) {
        let mut units = [0u16; 2];
        for unit in c.encode_utf16(&mut units) {
            for byte in unit.to_le_bytes() {
                hash ^= byte as u64;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    hash.max(1)
}

/// Reads a class id written as `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`
/// (braces optional, any case), as the registry holds them.
pub fn parse_guid(text: &str) -> Option<u128> {
    let text = text.trim();
    let inner = match text.strip_prefix('{') {
        Some(rest) => rest.strip_suffix('}')?,
        None => text,
    };
    let groups: Vec<&str> = inner.split('-').collect();
    let lengths = groups.iter().map(|g| g.len()).collect::<Vec<_>>();
    if lengths != [8, 4, 4, 4, 12] || !inner.chars().all(|c| c == '-' || c.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&groups.concat(), 16).ok()
}

/// Writes a class id as the registry holds them: `{XXXXXXXX-XXXX-…}`.
pub fn format_guid(id: u128) -> String {
    let h = format!("{id:032X}");
    format!(
        "{{{}-{}-{}-{}-{}}}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_ids_are_read_and_written() {
        let id = "{545AEFC6-2740-41FE-986F-B67FDB4C5275}";
        assert_eq!(parse_guid(id), Some(APO_CLSID));
        assert_eq!(parse_guid(&id.to_lowercase()), Some(APO_CLSID));
        assert_eq!(parse_guid(" 545aefc6-2740-41fe-986f-b67fdb4c5275 "), Some(APO_CLSID));
        assert_eq!(format_guid(APO_CLSID), id);
        assert_eq!(
            format_guid(0x0000_0001_0000_0000_0000_0000_0000_00ff),
            "{00000001-0000-0000-0000-0000000000FF}"
        );
        for bad in [
            "",
            "{}",
            "{545AEFC6-2740-41FE-986F-B67FDB4C5275",
            "545AEFC6-2740-41FE-986F-B67FDB4C527",
            "545AEFC6274041FE986FB67FDB4C5275",
            "545AEFC6-2740-41FE-986F-B67FDB4C527G",
            "+45AEFC6-2740-41FE-986F-B67FDB4C5275",
        ] {
            assert_eq!(parse_guid(bad), None, "{bad}");
        }
    }

    #[test]
    fn endpoint_keys_ignore_case_and_differ() {
        let a = "{0.0.0.00000000}.{6a1b2c3d-1111-2222-3333-444455556666}";
        let b = "{0.0.0.00000000}.{6a1b2c3d-1111-2222-3333-444455556667}";
        assert_eq!(endpoint_key(a), endpoint_key(&a.to_uppercase()));
        assert_ne!(endpoint_key(a), endpoint_key(b));
        assert_ne!(endpoint_key(""), 0);
    }

    #[test]
    fn magic_reads_as_its_letters() {
        assert_eq!(&MAGIC.to_le_bytes(), b"SGlk");
    }
}
