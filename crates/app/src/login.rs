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

/// Points the login item, if there is one, at this program: after an update
/// unpacked into another folder, it would still start the old copy. Leaves
/// it switched on or off as it was, and returns whether it changed it. A
/// login item edited to start something else is left alone, and so is
/// everything while this program runs from a place that is gone by the
/// next login.
pub fn follow_this_program() -> anyhow::Result<bool> {
    let program = program()?;
    if !lasting(&program) {
        return Ok(false);
    }
    imp::follow(&program)
}

/// Whether a program will still be where it is at the next login: not in
/// the temporary folder (where Windows runs a program opened inside a zip
/// file), nor, on macOS, moved by the system.
fn lasting(program: &Path) -> bool {
    if real(program).starts_with(real(&std::env::temp_dir())) {
        return false;
    }
    !(cfg!(target_os = "macos") && moved_by_macos(program))
}

/// A path with its links (and on Windows its short names, as in
/// `C:\Users\RUNNER~1`) resolved as far as it exists, and the rest as it is,
/// so that two paths to one place compare equal whether or not they exist.
fn real(path: &Path) -> PathBuf {
    for known in path.ancestors() {
        if let Ok(resolved) = std::fs::canonicalize(known) {
            return resolved.join(path.strip_prefix(known).unwrap_or(Path::new("")));
        }
    }
    path.to_path_buf()
}

/// Opened from the Downloads folder or a disk image, macOS runs a copy of
/// an app from a place that is gone at the next login.
fn moved_by_macos(program: &Path) -> bool {
    let text = program.to_string_lossy();
    text.contains("/AppTranslocation/") || text.starts_with("/Volumes/")
}

/// This program, as it is started again: what to start at login, and what
/// tells this copy from another (see [`crate::background`]).
pub fn program() -> anyhow::Result<PathBuf> {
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

    pub fn follow(program: &Path) -> anyhow::Result<bool> {
        let Some(path) = entry() else {
            return Ok(false);
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(false); // none
        };
        let Some(text) = repoint_desktop_entry(&text, program) else {
            return Ok(false);
        };
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(true)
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

/// The desktop entry `text` starting `program`, if it starts another copy
/// of this program the way [`desktop_entry`] wrote it. Only the `Exec` line
/// changes: whether the desktop switched the entry off stays as it was.
#[cfg(any(target_os = "linux", test))]
fn repoint_desktop_entry(text: &str, program: &Path) -> Option<String> {
    let exec = format!("Exec={} {BACKGROUND}", exec_quote(program));
    let end = format!("\" {BACKGROUND}");
    let mut out = String::with_capacity(text.len() + exec.len());
    let mut seen = false;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if seen || !bare.starts_with("Exec=") {
            out.push_str(line);
            continue;
        }
        seen = true;
        let ours = bare.starts_with("Exec=\"") && bare.ends_with(&end) && bare.len() > "Exec=\"".len() + end.len();
        if !ours || bare == exec {
            return None;
        }
        out.push_str(&exec);
        out.push_str(&line[bare.len()..]);
    }
    seen.then_some(out)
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
        write(&run_command(&program()?))?;
        // Switched off in Task Manager earlier? The person just asked for it.
        // SAFETY: constant, NUL-terminated names.
        let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, NAME) };
        Ok(())
    }

    /// Leaves Task Manager's switch as it is.
    pub fn follow(program: &Path) -> anyhow::Result<bool> {
        let Some(command) = read() else {
            return Ok(false);
        };
        let Some(command) = repoint_run_command(&command, program) else {
            return Ok(false);
        };
        write(&command)?;
        Ok(true)
    }

    /// The command the login item runs, if there is one.
    fn read() -> Option<String> {
        let mut size = 0u32;
        // SAFETY: constant, NUL-terminated names; only the size is asked for.
        let probe = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, Some(&mut size)) };
        if probe != ERROR_SUCCESS {
            return None;
        }
        let mut wide = vec![0u16; size as usize / 2 + 1];
        let mut size = (wide.len() * 2) as u32;
        // SAFETY: `wide` has room for the `size` bytes it is said to have.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                RRF_RT_REG_SZ,
                None,
                Some(wide.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if read != ERROR_SUCCESS {
            return None;
        }
        let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        Some(String::from_utf16_lossy(&wide[..len]))
    }

    fn write(command: &str) -> anyhow::Result<()> {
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
        Ok(())
    }
}

/// Windows: what the Run key holds to start `program`.
#[cfg(any(windows, test))]
fn run_command(program: &Path) -> String {
    format!("\"{}\" {BACKGROUND}", program.display())
}

/// The Run key's `command` changed to start `program`, if it starts another
/// copy of this program the way [`run_command`] wrote it. Windows' paths
/// ignore case.
#[cfg(any(windows, test))]
fn repoint_run_command(command: &str, program: &Path) -> Option<String> {
    let new = run_command(program);
    let end = format!("\" {BACKGROUND}");
    let path = command.strip_prefix('"').and_then(|c| c.strip_suffix(&end))?;
    let ours = !path.is_empty() && !path.contains('"');
    (ours && command.to_lowercase() != new.to_lowercase()).then_some(new)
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
        if moved_by_macos(&program) {
            bail!("move Sounds Good to the Applications folder first, and open it from there");
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, launch_agent(&program)).with_context(|| format!("writing {}", path.display()))
    }

    /// Takes effect at the next login, when launchd reads the agent again.
    pub fn follow(program: &Path) -> anyhow::Result<bool> {
        let Some(path) = agent() else {
            return Ok(false);
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(false); // none
        };
        let Some(text) = repoint_launch_agent(&text, program) else {
            return Ok(false);
        };
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(true)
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

/// The launch agent `text` starting `program`, if it starts another copy of
/// this program the way [`launch_agent`] wrote it.
#[cfg(any(target_os = "macos", test))]
fn repoint_launch_agent(text: &str, program: &Path) -> Option<String> {
    let new = launch_agent(program);
    if text == new {
        return None;
    }
    // Which program it starts, as far as `launch_agent` would have said it.
    let before = match agent_arguments(text)?.as_slice() {
        [open, g, a, bundle, args, background]
            if open == "/usr/bin/open" && g == "-g" && a == "-a" && args == "--args" && background == BACKGROUND =>
        {
            Path::new(bundle).join("Contents/MacOS/sounds-good")
        }
        [program, background] if background == BACKGROUND => PathBuf::from(program),
        _ => return None,
    };
    (launch_agent(&before) == text).then_some(new)
}

/// The strings of a launch agent's `ProgramArguments`.
#[cfg(any(target_os = "macos", test))]
fn agent_arguments(text: &str) -> Option<Vec<String>> {
    let rest = &text[text.find("<key>ProgramArguments</key>")?..];
    let array = &rest[rest.find("<array>")? + "<array>".len()..rest.find("</array>")?];
    let unescape = |s: &str| s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    Some(
        array
            .split("<string>")
            .skip(1)
            .filter_map(|s| s.split_once("</string>"))
            .map(|(s, _)| unescape(s))
            .collect(),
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

    pub fn follow(_: &Path) -> anyhow::Result<bool> {
        Ok(false)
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
    fn a_desktop_entry_follows_an_update() {
        let old = Path::new("/home/me/sounds-good-0.4.1/sounds-good");
        let new = Path::new("/home/me/sounds good 0.5.0/sounds-good");
        let entry = desktop_entry(old);
        assert_eq!(repoint_desktop_entry(&entry, old), None);
        assert_eq!(repoint_desktop_entry(&entry, new), Some(desktop_entry(new)));
        // Switched off by the desktop: it stays off, starting the new copy.
        let off = format!("{entry}Hidden=true\n");
        let moved = repoint_desktop_entry(&off, new).unwrap();
        assert!(moved.contains("\nExec=\"/home/me/sounds good 0.5.0/sounds-good\" --background\n"));
        assert!(!entry_is_active(&moved));
        // Windows line endings stay.
        let crlf = entry.replace('\n', "\r\n");
        assert_eq!(
            repoint_desktop_entry(&crlf, new),
            Some(desktop_entry(new).replace('\n', "\r\n"))
        );
    }

    #[test]
    fn a_desktop_entry_edited_by_hand_is_left_alone() {
        let new = Path::new("/opt/sounds-good/sounds-good");
        let entry = desktop_entry(Path::new("/usr/bin/sounds-good"));
        let wrapped = entry.replace(
            "Exec=\"/usr/bin/sounds-good\"",
            "Exec=env GDK_SCALE=2 /usr/bin/sounds-good",
        );
        assert_eq!(repoint_desktop_entry(&wrapped, new), None);
        assert_eq!(repoint_desktop_entry("[Desktop Entry]\nName=Sounds Good\n", new), None);
    }

    #[test]
    fn a_run_key_follows_an_update() {
        let old = Path::new(r"C:\Users\me\Downloads\sounds-good-0.4.1\sounds-good.exe");
        let new = Path::new(r"C:\Users\me\Downloads\sounds-good-0.5.0\sounds-good.exe");
        let command = run_command(old);
        assert_eq!(
            command,
            r#""C:\Users\me\Downloads\sounds-good-0.4.1\sounds-good.exe" --background"#
        );
        assert_eq!(repoint_run_command(&command, old), None);
        assert_eq!(
            repoint_run_command(&command.to_uppercase().replace("--BACKGROUND", "--background"), old),
            None
        );
        assert_eq!(repoint_run_command(&command, new), Some(run_command(new)));
        // Edited to start something else.
        assert_eq!(
            repoint_run_command(r#""C:\x\sounds-good.exe" --background --verbose"#, new),
            None
        );
        assert_eq!(repoint_run_command(r"C:\x\sounds-good.exe --background", new), None);
        assert_eq!(repoint_run_command(r#""" --background"#, new), None);
    }

    #[test]
    fn a_launch_agent_follows_an_update() {
        let app = Path::new("/Applications/Sounds Good.app/Contents/MacOS/sounds-good");
        let elsewhere = Path::new("/Users/me/Apps/Sounds Good.app/Contents/MacOS/sounds-good");
        let bare = Path::new("/Users/me/src/sounds-good/target/release/sounds-good");
        assert_eq!(repoint_launch_agent(&launch_agent(app), app), None);
        assert_eq!(
            repoint_launch_agent(&launch_agent(elsewhere), app),
            Some(launch_agent(app))
        );
        assert_eq!(repoint_launch_agent(&launch_agent(bare), app), Some(launch_agent(app)));
        assert_eq!(repoint_launch_agent(&launch_agent(app), bare), Some(launch_agent(bare)));
        let amp = Path::new("/Users/me/A&B/sounds-good");
        assert_eq!(repoint_launch_agent(&launch_agent(amp), app), Some(launch_agent(app)));
        // Edited by hand: another key.
        let edited = launch_agent(elsewhere).replace(
            "<key>RunAtLoad</key>",
            "<key>Nice</key>\n    <integer>5</integer>\n    <key>RunAtLoad</key>",
        );
        assert_eq!(repoint_launch_agent(&edited, app), None);
    }

    #[test]
    fn programs_that_are_gone_by_the_next_login() {
        assert!(moved_by_macos(Path::new(
            "/private/var/folders/x/T/AppTranslocation/1/d/Sounds Good.app/Contents/MacOS/sounds-good"
        )));
        assert!(moved_by_macos(Path::new(
            "/Volumes/Sounds Good/Sounds Good.app/Contents/MacOS/sounds-good"
        )));
        assert!(!moved_by_macos(Path::new(
            "/Applications/Sounds Good.app/Contents/MacOS/sounds-good"
        )));
        assert!(!lasting(
            &std::env::temp_dir().join("Temp1_sounds-good.zip").join("sounds-good")
        ));
        assert!(lasting(Path::new("/opt/sounds-good/sounds-good")));
    }

    /// A link stands in for Windows' short names, which the tests cannot make.
    #[cfg(unix)]
    #[test]
    fn a_path_resolves_as_far_as_it_exists() {
        let dir = std::env::temp_dir().join(format!("sounds-good-login-{}", std::process::id()));
        let target = dir.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let resolved = std::fs::canonicalize(&target).unwrap();
        let through_link = real(&link.join("Temp1_sounds-good.zip").join("sounds-good"));
        let folder = real(&link);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(through_link, resolved.join("Temp1_sounds-good.zip").join("sounds-good"));
        assert!(through_link.starts_with(folder));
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
