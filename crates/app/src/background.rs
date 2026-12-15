//! Running without the window: commands that come from outside it (the tray
//! menu, a second launch of the program), and making sure only one copy runs.
//!
//! Two copies would each route the system's sound: on Linux two virtual
//! devices fight over being the default, and on the two-device route both
//! capture the same device and play it twice. A second launch therefore asks
//! the first to show its window, and exits.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use sounds_good_dsp::Preset;

/// Something the app is asked to do from outside its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Open the window, or bring it to the front.
    Show,
    /// Switch the processing on or off.
    Toggle,
    /// Use a preset.
    Preset(Preset),
    /// Stop processing and exit.
    Quit,
}

/// Sends commands to the app from any thread, and wakes its window to act
/// on them.
#[derive(Clone)]
pub struct Remote {
    tx: Sender<Command>,
    window: Arc<Mutex<Option<egui::Context>>>,
}

impl Remote {
    pub fn new() -> (Self, Receiver<Command>) {
        let (tx, rx) = mpsc::channel();
        let remote = Self {
            tx,
            window: Arc::default(),
        };
        (remote, rx)
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
        if let Some(window) = self.window.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            window.request_repaint();
        }
    }

    /// The window to wake when a command arrives; `None` while there is none.
    pub fn attach(&self, window: Option<egui::Context>) {
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = window;
    }
}

/// What [`claim`] found.
pub enum Claim {
    /// This is the only copy. Keep the value for as long as the program runs:
    /// a later launch reaches this copy through it.
    First(#[allow(dead_code)] Option<Listening>),
    /// Another copy is running, and was asked to show its window.
    AlreadyRunning,
}

/// Makes this the running copy, unless one is running already.
///
/// Two copies started at the same instant can both win; that is left alone,
/// a person does not click that fast.
pub fn claim(remote: &Remote) -> Claim {
    let Some(address) = imp::address() else {
        return Claim::First(None);
    };
    claim_at(&address, remote)
}

fn claim_at(address: &Path, remote: &Remote) -> Claim {
    if imp::ask_to_show(address) {
        return Claim::AlreadyRunning;
    }
    match imp::listen(address, remote.clone()) {
        Ok(listening) => Claim::First(Some(listening)),
        Err(e) => {
            log::warn!("a second launch will not find this one ({}): {e}", address.display());
            Claim::First(None)
        }
    }
}

/// How long either side waits for the other.
const PATIENCE: Duration = Duration::from_secs(2);
const REQUEST: &str = "show";
const ANSWER: &str = "ok";

/// Asks the copy at the other end of `stream` to show its window.
fn request<S: Read + Write>(mut stream: S, key: &str) -> bool {
    if writeln!(stream, "{key}{REQUEST}").is_err() {
        return false;
    }
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).is_ok() && answer.trim() == ANSWER
}

/// Answers one request from a later launch.
fn serve<S: Read + Write>(mut stream: S, key: &str, remote: &Remote) {
    let mut line = String::new();
    if BufReader::new(&mut stream).read_line(&mut line).is_err() {
        return;
    }
    if line.trim_end() == format!("{key}{REQUEST}") {
        log::info!("opened again; showing the window");
        remote.send(Command::Show);
        let _ = writeln!(stream, "{ANSWER}");
    }
}

/// Where a running copy listens. Removed again when dropped.
pub struct Listening {
    path: PathBuf,
}

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Unix: a socket in a directory only this user can enter.
#[cfg(unix)]
mod imp {
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::*;

    pub fn address() -> Option<PathBuf> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute() && dir.is_dir());
        let dir = runtime
            .or_else(|| directories::ProjectDirs::from("", "", "sounds-good").map(|d| d.config_dir().to_path_buf()))?;
        Some(dir.join("sounds-good.sock"))
    }

    pub fn ask_to_show(address: &Path) -> bool {
        let Ok(stream) = UnixStream::connect(address) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(PATIENCE));
        let _ = stream.set_write_timeout(Some(PATIENCE));
        request(stream, "")
    }

    pub fn listen(address: &Path, remote: Remote) -> std::io::Result<Listening> {
        if let Some(dir) = address.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Left behind by a copy that did not exit cleanly: nobody answered on it.
        let _ = std::fs::remove_file(address);
        let listener = UnixListener::bind(address)?;
        std::thread::Builder::new().name("instance".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(PATIENCE));
                let _ = stream.set_write_timeout(Some(PATIENCE));
                serve(stream, "", &remote);
            }
        })?;
        Ok(Listening {
            path: address.to_path_buf(),
        })
    }
}

#[cfg(windows)]
mod imp {
    pub use super::tcp::{address, ask_to_show, listen};
}

/// Windows: a port on the loopback interface, written to a file in the
/// user's application data together with a key that a request must carry.
#[cfg(any(windows, test))]
mod tcp {
    use std::hash::{BuildHasher, Hasher};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

    use super::*;

    /// In the local, not the roaming, application data: another computer's
    /// port means nothing here.
    #[cfg_attr(test, allow(dead_code))]
    pub fn address() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "sounds-good").map(|d| d.data_local_dir().join("instance"))
    }

    pub fn ask_to_show(file: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(file) else {
            return false;
        };
        let mut words = text.split_whitespace();
        let (Some(Ok(port)), Some(key)) = (words.next().map(str::parse::<u16>), words.next()) else {
            return false;
        };
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let Ok(stream) = TcpStream::connect_timeout(&at, PATIENCE) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(PATIENCE));
        let _ = stream.set_write_timeout(Some(PATIENCE));
        request(stream, &format!("{key} "))
    }

    pub fn listen(file: &Path, remote: Remote) -> std::io::Result<Listening> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let key = new_key();
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, format!("{port} {key}\n"))?;
        std::fs::rename(&tmp, file)?;
        let key = format!("{key} ");
        std::thread::Builder::new().name("instance".into()).spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(PATIENCE));
                let _ = stream.set_write_timeout(Some(PATIENCE));
                serve(stream, &key, &remote);
            }
        })?;
        Ok(Listening {
            path: file.to_path_buf(),
        })
    }

    /// 128 bits from the standard library's randomly keyed hasher.
    fn new_key() -> String {
        let half = || {
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u32(std::process::id());
            hasher.finish()
        };
        format!("{:016x}{:016x}", half(), half())
    }
}

/// Neither a socket nor a port: every launch runs on its own.
#[cfg(not(any(unix, windows)))]
mod imp {
    use super::*;

    pub fn address() -> Option<PathBuf> {
        None
    }

    pub fn ask_to_show(_: &Path) -> bool {
        false
    }

    pub fn listen(_: &Path, _: Remote) -> std::io::Result<Listening> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// macOS keeps an app in the Dock while its window is hidden. These tell
/// when it is brought to the front again (its Dock icon clicked, or opened
/// again from Finder), which is when the window should come back.
#[cfg(target_os = "macos")]
pub mod app {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    pub fn is_active() -> bool {
        MainThreadMarker::new().is_some_and(|mtm| NSApplication::sharedApplication(mtm).isActive())
    }

    /// Hands the focus to the app behind; a later click on the Dock icon
    /// then brings this one forward again.
    pub fn hide() {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).hide(None);
        }
    }

    pub fn unhide() {
        if let Some(mtm) = MainThreadMarker::new() {
            NSApplication::sharedApplication(mtm).unhide(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sounds-good-instance-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn expect_show(commands: &Receiver<Command>) {
        assert_eq!(commands.recv_timeout(Duration::from_secs(2)), Ok(Command::Show));
    }

    #[cfg(unix)]
    #[test]
    fn a_second_launch_shows_the_first() {
        let dir = scratch("unix");
        let address = dir.join("sounds-good.sock");
        let (first, commands) = Remote::new();
        let Claim::First(Some(listening)) = claim_at(&address, &first) else {
            panic!("the first launch should listen");
        };
        let (second, _) = Remote::new();
        assert!(matches!(claim_at(&address, &second), Claim::AlreadyRunning));
        expect_show(&commands);

        // Once the first is gone, the next launch takes over.
        drop(listening);
        assert!(!address.exists());
        assert!(matches!(claim_at(&address, &second), Claim::First(Some(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_left_behind_is_taken_over() {
        let dir = scratch("stale");
        std::fs::create_dir_all(&dir).unwrap();
        let address = dir.join("sounds-good.sock");
        // Bound, then closed without removing the file, like after a crash.
        drop(std::os::unix::net::UnixListener::bind(&address).unwrap());
        assert!(address.exists());
        let (remote, commands) = Remote::new();
        let Claim::First(Some(_listening)) = claim_at(&address, &remote) else {
            panic!("a dead socket should be replaced");
        };
        assert!(imp::ask_to_show(&address));
        expect_show(&commands);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_loopback_port_needs_the_key() {
        let dir = scratch("tcp");
        let file = dir.join("instance");
        let (remote, commands) = Remote::new();
        let listening = tcp::listen(&file, remote).unwrap();
        assert!(tcp::ask_to_show(&file));
        expect_show(&commands);

        // A wrong key is ignored.
        let text = std::fs::read_to_string(&file).unwrap();
        let port = text.split_whitespace().next().unwrap();
        std::fs::write(&file, format!("{port} 0123456789abcdef\n")).unwrap();
        assert!(!tcp::ask_to_show(&file));
        assert!(commands.recv_timeout(Duration::from_millis(200)).is_err());

        drop(listening);
        assert!(!file.exists());
        assert!(!tcp::ask_to_show(&file));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
