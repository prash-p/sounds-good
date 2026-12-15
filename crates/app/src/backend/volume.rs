//! The system volume of the default output device.
//!
//! On the route between two devices the system plays into a virtual device
//! (a cable on Windows, BlackHole on macOS), so that is what the volume keys
//! act on, before the sound reaches us. The route reads it here and lets the
//! processing account for it; see [`SourceVolume`].
//!
//! Read by polling from the route's own thread, never from an audio thread.

use crate::shared::SourceVolume;

/// Whether this system can tell us the volume at all.
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

/// Volume and mute of the device the system plays on by default, or `None`
/// if it has no volume control (or there is no way to ask).
pub fn default_output() -> Option<SourceVolume> {
    imp::default_output()
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    use crate::shared::SourceVolume;

    /// COM, initialised once on each thread that asks and released when the
    /// thread ends. If the thread already uses COM in another mode (the
    /// audio library initialises it too), that is used as it is.
    struct Com {
        initialised: bool,
    }

    impl Com {
        fn new() -> Self {
            // SAFETY: plain call; balanced by `CoUninitialize` in `drop`
            // when it succeeded.
            let initialised = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            Self { initialised }
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.initialised {
                // SAFETY: balances the successful `CoInitializeEx` above, on
                // the same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    thread_local! {
        static COM: Com = Com::new();
    }

    /// Makes sure COM can be used on this thread.
    pub fn init_com() {
        COM.with(|_| ());
    }

    pub fn default_output() -> Option<SourceVolume> {
        init_com();
        // SAFETY: COM is initialised on this thread; every interface is
        // used on the thread that obtained it and released when dropped.
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            // The level in dB is what is applied to the sound; the "scalar"
            // is the position of the slider, on a curve.
            let db = volume.GetMasterVolumeLevel().ok()?;
            let muted = volume.GetMute().ok()?.as_bool();
            Some(SourceVolume::from_db(db, muted))
        }
    }
}

#[cfg(windows)]
pub(super) use imp::init_com;

#[cfg(target_os = "macos")]
mod imp {
    pub use super::super::tap::default_output_volume as default_output;
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use crate::shared::SourceVolume;

    pub fn default_output() -> Option<SourceVolume> {
        None
    }
}
