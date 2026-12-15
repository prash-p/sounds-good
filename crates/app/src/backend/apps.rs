//! Which apps are playing sound, for automatic presets.
//!
//! Asked by polling from a route's own thread, never from an audio thread,
//! and only while a rule asks about apps. The PipeWire route does not poll:
//! it follows the streams that play into its device as they come and go.

/// The names of the apps playing sound now, leaving out this one, or `None`
/// where there is no way to tell.
pub fn playing() -> Option<Vec<String>> {
    imp::playing()
}

/// Adds `name` unless it is there already.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub(super) fn add(apps: &mut Vec<String>, name: String) {
    let name = name.trim().to_string();
    if !name.is_empty() && !apps.contains(&name) {
        apps.push(name);
    }
}

#[cfg(windows)]
mod imp {
    use windows::core::{Interface, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, S_OK};
    use windows::Win32::Media::Audio::{
        eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
        MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// Every audio session that is playing on any output device: a session
    /// is a process's sound on one device.
    pub fn playing() -> Option<Vec<String>> {
        super::super::volume::init_com();
        let me = std::process::id();
        let mut apps = Vec::new();
        // SAFETY: COM is initialised on this thread; every interface is used
        // on the thread that obtained it and released when dropped.
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
            for i in 0..outputs.GetCount().ok()? {
                let Ok(device) = outputs.Item(i) else { continue };
                let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                    continue;
                };
                let Ok(sessions) = manager.GetSessionEnumerator() else {
                    continue;
                };
                for j in 0..sessions.GetCount().unwrap_or(0) {
                    let Ok(session) = sessions.GetSession(j) else { continue };
                    if session.GetState() != Ok(AudioSessionStateActive) {
                        continue;
                    }
                    let Ok(session) = session.cast::<IAudioSessionControl2>() else {
                        continue;
                    };
                    if session.IsSystemSoundsSession() == S_OK {
                        continue;
                    }
                    match session.GetProcessId() {
                        Ok(pid) if pid != 0 && pid != me => {
                            if let Some(name) = process_name(pid) {
                                super::add(&mut apps, name);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Some(apps)
    }

    /// The name of a process's program file, without ".exe".
    fn process_name(pid: u32) -> Option<String> {
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        // SAFETY: the buffer and its length match; the handle is closed
        // before returning.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
            let _ = CloseHandle(process);
            named.ok()?;
        }
        let path = String::from_utf16_lossy(&path[..len as usize]);
        let file = path.rsplit(['\\', '/']).next()?;
        let stem = file
            .strip_suffix(".exe")
            .or_else(|| file.strip_suffix(".EXE"))
            .unwrap_or(file);
        Some(stem.to_string())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    pub use super::super::tap::playing_apps as playing;
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn playing() -> Option<Vec<String>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_listed_once() {
        let mut apps = Vec::new();
        add(&mut apps, "Spotify".into());
        add(&mut apps, " Spotify ".into());
        add(&mut apps, "".into());
        add(&mut apps, "firefox".into());
        assert_eq!(apps, ["Spotify", "firefox"]);
    }

    #[test]
    fn asking_does_not_fail() {
        if let Some(apps) = playing() {
            assert!(apps.iter().all(|a| !a.is_empty()));
        }
    }
}
