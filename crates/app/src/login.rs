//! Starting with the user's session: in the background, processing, with
//! only the icon showing.
//!
//! The system's own list is the record, not the settings file: the person
//! can switch it off there too (Startup apps on Windows, Login Items on
//! macOS, the session settings on Linux).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context};

/// The argument the login item starts the program with.
pub const BACKGROUND: &str = "--background";

pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows, target_os = "macos"));

pub fn is_enabled() -> bool {
    imp::is_enabled()
}

pub fn set(enabled: bool) -> anyhow::Result<()> {
    imp::set(enabled)
}

/// What to start at login: this program.
#[cfg_attr(not(any(target_os = "linux", windows, target_os = "macos")), allow(dead_code))]
fn program() -> anyhow::Result<PathBuf> {
    // An AppImage runs from a mount that is gone after it exits.
    if let Some(image) = std::env::var_os("APPIMAGE").filter(|p| Path::new(p).is_absolute()) {
        return Ok(image.into());
    }
    std::env::current_exe().context("could not tell where the program is")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Linux: an XDG autostart entry, which GNOME, KDE, Xfce, Cinnamon and the
/// others start at login.
#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    fn entry() -> Option<PathBuf> {
        directories::BaseDirs::new().map(|d| d.config_dir().join("autostart").join("sounds-good.desktop"))
    }

    pub fn is_enabled() -> bool {
        entry()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .is_some_and(|text| entry_is_active(&text))
    }

    pub fn set(enabled: bool) -> anyhow::Result<()> {
        let Some(path) = entry() else {
            bail!("no settings directory on this system");
        };
        if !enabled {
            return remove(&path);
        }
        let program = program()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, desktop_entry(&program)).with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(program: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Sounds Good\n\
         Comment=Evens out the volume of whatever your computer is playing\n\
         Exec={} {BACKGROUND}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        exec_quote(program)
    )
}

/// Desktops switch an entry off instead of removing it.
#[cfg(any(target_os = "linux", test))]
fn entry_is_active(text: &str) -> bool {
    !text
        .lines()
        .map(|line| line.split('=').map(str::trim).collect::<Vec<_>>())
        .any(|kv| kv == ["Hidden", "true"] || kv == ["X-GNOME-Autostart-enabled", "false"])
}

/// Quotes a path for an `Exec` line. The desktop entry spec unescapes a
/// value's backslashes first, then applies its quoting rules to the result.
#[cfg(any(target_os = "linux", test))]
fn exec_quote(path: &Path) -> String {
    let mut quoted = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            '\n' => quoted.push_str("\\n"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// Windows: the per-user Run key in the registry.
#[cfg(windows)]
mod imp {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    };

    use super::*;

    const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    /// Where Windows keeps the switch of Task Manager's Startup apps.
    const APPROVED: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
    const NAME: PCWSTR = w!("Sounds Good");

    pub fn is_enabled() -> bool {
        // SAFETY: constant, NUL-terminated names; no data is asked for.
        let listed = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, None) };
        listed == ERROR_SUCCESS && !switched_off_in_task_manager()
    }

    fn switched_off_in_task_manager() -> bool {
        let mut data = [0u8; 16];
        let mut size = data.len() as u32;
        // SAFETY: `data` has room for the `size` bytes it is said to have.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                APPROVED,
                NAME,
                RRF_RT_REG_BINARY,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        // The first byte is 2 (or 6) when on, 3 (or 7) when switched off.
        read == ERROR_SUCCESS && size > 0 && data[0] & 1 == 1
    }

    pub fn set(enabled: bool) -> anyhow::Result<()> {
        if !enabled {
            // SAFETY: constant, NUL-terminated names.
            let removed = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) };
            if removed != ERROR_SUCCESS && removed != ERROR_FILE_NOT_FOUND {
                bail!("could not remove the login item from the registry ({removed:?})");
            }
            return Ok(());
        }
        let command = format!("\"{}\" {BACKGROUND}", program()?.display());
        let wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated string of the given byte length.
        let written = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                (wide.len() * 2) as u32,
            )
        };
        if written != ERROR_SUCCESS {
            bail!("could not add the login item to the registry ({written:?})");
        }
        // Switched off in Task Manager earlier? The person just asked for it.
        // SAFETY: constant, NUL-terminated names.
        let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME) };
        Ok(())
    }
}

/// macOS: a launch agent of the user's.
#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    fn agent() -> Option<PathBuf> {
        directories::BaseDirs::new().map(|d| d.home_dir().join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
    }

    pub fn is_enabled() -> bool {
        agent().is_some_and(|path| path.exists())
    }

    pub fn set(enabled: bool) -> anyhow::Result<()> {
        let Some(path) = agent() else {
            bail!("no home folder");
        };
        if !enabled {
            return remove(&path);
        }
        let program = program()?;
        let text = program.to_string_lossy();
        // Opened from the Downloads folder or the disk image, macOS runs a
        // copy from a place that is gone at the next login.
        if text.contains("/AppTranslocation/") || text.starts_with("/Volumes/") {
            bail!("move Sounds Good to the Applications folder first, and open it from there");
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, launch_agent(&program)).with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(any(target_os = "macos", test))]
const LABEL: &str = "io.github.sounds-good";

/// The app bundle a program is the main executable of.
#[cfg(any(target_os = "macos", test))]
fn bundle_of(program: &Path) -> Option<&Path> {
    let macos = program.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension().is_some_and(|e| e == "app");
    is_bundle.then_some(bundle)
}

#[cfg(any(target_os = "macos", test))]
fn launch_agent(program: &Path) -> String {
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    }
    // An app is started through `open`, so that macOS starts it as the app
    // it is; a bare program (a build of your own) directly.
    let arguments: Vec<String> = match bundle_of(program) {
        Some(bundle) => vec![
            "/usr/bin/open".into(),
            "-g".into(),
            "-a".into(),
            bundle.to_string_lossy().into_owned(),
            "--args".into(),
            BACKGROUND.into(),
        ],
        None => vec![program.to_string_lossy().into_owned(), BACKGROUND.into()],
    };
    let arguments: String = arguments
        .iter()
        .map(|a| format!("        <string>{}</string>\n", escape(a)))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20   <key>Label</key>\n\
         \x20   <string>{LABEL}</string>\n\
         \x20   <key>ProgramArguments</key>\n\
         \x20   <array>\n\
         {arguments}\
         \x20   </array>\n\
         \x20   <key>RunAtLoad</key>\n\
         \x20   <true/>\n\
         \x20   <key>ProcessType</key>\n\
         \x20   <string>Interactive</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub fn is_enabled() -> bool {
        false
    }

    pub fn set(_: bool) -> anyhow::Result<()> {
        bail!("not available on this system")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_lines_quote_the_path() {
        assert_eq!(
            exec_quote(Path::new("/usr/bin/sounds-good")),
            "\"/usr/bin/sounds-good\""
        );
        assert_eq!(
            exec_quote(Path::new("/home/a b/Sounds Good/sounds-good")),
            "\"/home/a b/Sounds Good/sounds-good\""
        );
        // `$` needs one backslash for the quoting, which needs another for
        // the value; a backslash needs four.
        assert_eq!(exec_quote(Path::new("/x/$y")), r#""/x/\\$y""#);
        assert_eq!(exec_quote(Path::new(r"/x/a\b")), r#""/x/a\\\\b""#);
        assert_eq!(exec_quote(Path::new("/x/100%")), "\"/x/100%%\"");
    }

    #[test]
    fn a_desktop_entry_starts_in_the_background() {
        let entry = desktop_entry(Path::new("/opt/sounds good/sounds-good"));
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=\"/opt/sounds good/sounds-good\" --background\n"));
        assert!(entry_is_active(&entry));
    }

    #[test]
    fn a_desktop_entry_switched_off_by_the_desktop() {
        let entry = desktop_entry(Path::new("/usr/bin/sounds-good"));
        assert!(!entry_is_active(&entry.replace("enabled=true", "enabled=false")));
        assert!(!entry_is_active(&format!("{entry}Hidden=true\n")));
        assert!(entry_is_active(&format!("{entry}Hidden=false\n")));
    }

    #[test]
    fn a_launch_agent_opens_the_app_bundle() {
        let program = Path::new("/Applications/Sounds Good.app/Contents/MacOS/sounds-good");
        assert_eq!(bundle_of(program), Some(Path::new("/Applications/Sounds Good.app")));
        let agent = launch_agent(program);
        assert!(agent.contains("<string>io.github.sounds-good</string>"));
        assert!(agent.contains(
            "<string>/usr/bin/open</string>\n        <string>-g</string>\n        <string>-a</string>\n        \
             <string>/Applications/Sounds Good.app</string>\n        <string>--args</string>\n        \
             <string>--background</string>\n"
        ));
        assert!(agent.contains("<key>RunAtLoad</key>\n    <true/>"));
    }

    #[test]
    fn a_launch_agent_runs_a_bare_program_directly() {
        let program = Path::new("/Users/me/src/sounds-good/target/release/sounds-good");
        assert_eq!(bundle_of(program), None);
        let agent = launch_agent(program);
        assert!(agent.contains(
            "<array>\n        <string>/Users/me/src/sounds-good/target/release/sounds-good</string>\n        \
             <string>--background</string>\n    </array>"
        ));
        assert!(launch_agent(Path::new("/A&B/x")).contains("<string>/A&amp;B/x</string>"));
    }
}
