//! Windows: Sounds Good inside Windows' audio engine, as an audio
//! processing object (APO), set up on the output devices.
//!
//! The APO itself is the `sounds-good-apo` crate (a DLL the audio engine
//! loads); this sets it up, takes it away again, and tells where it stands.
//! [`plan`] decides, from a device's registry values, what to change, and is
//! tested everywhere; the rest is Windows only.

// Used on Windows; tested everywhere.
#[cfg_attr(not(windows), allow(dead_code))]
pub mod plan;
#[cfg(windows)]
pub mod registry;
#[cfg(windows)]
pub mod system;
