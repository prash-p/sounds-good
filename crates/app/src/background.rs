//! Running without the window: commands that come from outside it (the tray
//! menu, a second launch of the program), and making sure only one copy runs.
//!
//! Two copies would each route the system's sound: on Linux two virtual
//! devices fight over being the default, and on the two-device route both
//! capture the same device and play it twice. A second launch of the same
//! program therefore asks the first to show its window, and exits. A launch
//! of another version, or of a copy elsewhere, replaces the running one
//! instead: that is how an update starts, and on Windows the new version
//! then puts its own part of the audio engine in place.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    /// This is the only copy (now). Keep the value for as long as the
    /// program runs: a later launch reaches this copy through it.
    First(#[allow(dead_code)] Option<Listening>),
    /// The same program is running, and was asked to show its window.
    AlreadyRunning,
}

/// Makes this the running copy. When the same program runs already, it is
/// asked to show its window instead; another version, or a copy elsewhere,
/// is asked to quit, and this one takes its place once it has.
///
/// Two copies started at the same instant can both win; that is left alone,
/// a person does not click that fast.
pub fn claim(remote: &Remote) -> Claim {
    let Some(address) = imp::address() else {
        return Claim::First(None);
    };
    claim_at(&address, remote, &Identity::this())
}

fn claim_at(address: &Path, remote: &Remote, me: &Identity) -> Claim {
    let running = match imp::ask(address, Request::Identify) {
        Reply::Nobody => return listen(address, remote, me),
        Reply::Done(text) => Identity::parse(&text),
        // Running, but older than this question: another version.
        Reply::Unknown => None,
    };
    match meet(me, running.as_ref()) {
        Meeting::Show => {
            if let Reply::Done(_) = imp::ask(address, Request::Show) {
                return Claim::AlreadyRunning;
            }
        }
        Meeting::TakeOver => {
            let what = running.map_or_else(|| "an older version".to_string(), |r| r.to_string());
            match imp::ask(address, Request::Quit) {
                Reply::Done(_) => {
                    log::info!("replacing the running Sounds Good ({what}) with this one ({me})");
                    if !wait_until_gone(address) {
                        log::warn!("the Sounds Good this one replaces is slow to quit; starting all the same");
                    }
                }
                // Older than 0.4.1, which cannot be asked to quit: show it,
                // as before.
                Reply::Unknown => {
                    log::warn!("the running Sounds Good is too old to be replaced; quit it to start this one ({me})");
                    if let Reply::Done(_) = imp::ask(address, Request::Show) {
                        return Claim::AlreadyRunning;
                    }
                }
                Reply::Nobody => {}
            }
        }
    }
    listen(address, remote, me)
}

fn listen(address: &Path, remote: &Remote, me: &Identity) -> Claim {
    match imp::listen(address, remote.clone(), me.clone()) {
        Ok(listening) => Claim::First(Some(listening)),
        Err(e) => {
            log::warn!("a second launch will not find this one ({}): {e}", address.display());
            Claim::First(None)
        }
    }
}

/// Which program a copy is: its version, and where it was started from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    version: String,
    /// The program's path, as text on one line.
    program: String,
}

impl Identity {
    fn new(version: &str, program: &Path) -> Self {
        // Control characters would break the line it is sent on; a path
        // with one is never the only difference between two copies.
        let program = program
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_control() { char::REPLACEMENT_CHARACTER } else { c })
            .collect();
        Self {
            version: version.to_string(),
            program,
        }
    }

    /// This program. Its path is followed to the file itself, so that the
    /// same file started by another name (a link, other letter case on
    /// Windows) is still the same program.
    fn this() -> Self {
        let program = crate::login::program()
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .unwrap_or_default();
        Self::new(env!("CARGO_PKG_VERSION"), &program)
    }

    /// As [`std::fmt::Display`] writes it: the version, a space, the path.
    fn parse(text: &str) -> Option<Self> {
        let (version, program) = text.split_once(' ')?;
        (!version.is_empty()).then(|| Self {
            version: version.to_string(),
            program: program.to_string(),
        })
    }
}

impl std::fmt::Display for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.version, self.program)
    }
}

/// What a launch does about the copy that is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meeting {
    /// Ask it to show its window, and exit: the same program was opened again.
    Show,
    /// Ask it to quit, and run instead: another version (an update), or a
    /// copy elsewhere.
    TakeOver,
}

/// What launch `me` does about the copy that is running: `running` is who
/// that is, `None` for a copy too old to say (so another version).
fn meet(me: &Identity, running: Option<&Identity>) -> Meeting {
    match running {
        Some(running) if running == me => Meeting::Show,
        _ => Meeting::TakeOver,
    }
}

/// Asks the running copy, if there is one, to quit, and waits (a few
/// seconds at most) until it has. Whether one was running. Removing Sounds
/// Good from the computer does this first.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn quit_running() -> bool {
    let Some(address) = imp::address() else {
        return false;
    };
    if !matches!(imp::ask(&address, Request::Quit), Reply::Done(_)) {
        return false;
    }
    wait_until_gone(&address);
    true
}

/// Waits, [`QUIT_PATIENCE`] at most, until the copy at `address` that was
/// asked to quit has: its address goes when it has finished, or nobody
/// answers there any more if it ended without tidying up. Whether it did.
fn wait_until_gone(address: &Path) -> bool {
    let deadline = Instant::now() + QUIT_PATIENCE;
    loop {
        if !address.exists() || imp::ask(address, Request::Identify) == Reply::Nobody {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How long either side waits for the other.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long a copy asked to quit may take.
const QUIT_PATIENCE: Duration = Duration::from_secs(10);
const ANSWER: &str = "ok";

/// What a later launch asks of the running copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    /// Show the window: the program was opened again.
    Show,
    /// Quit: another version is starting, or the program is being removed
    /// from the computer. Known since 0.4.1.
    Quit,
    /// Say which program it is ([`Identity`]), to tell an update from the
    /// program opened again. Copies older than this do not answer it.
    Identify,
}

impl Request {
    const ALL: [Request; 3] = [Request::Show, Request::Quit, Request::Identify];

    fn word(self) -> &'static str {
        match self {
            Request::Show => "show",
            Request::Quit => "quit",
            Request::Identify => "identify",
        }
    }
}

/// How the running copy answered a request.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reply {
    /// Nobody did: no copy is running there (or none that answers in time).
    Nobody,
    /// A copy hung up without answering: one that does not know the request.
    Unknown,
    /// Done; what it said after "ok", if anything.
    Done(String),
}

/// Asks the copy at the other end of `stream` for something.
fn request<S: Read + Write>(mut stream: S, key: &str, what: Request) -> Reply {
    if writeln!(stream, "{key}{}", what.word()).is_err() {
        return Reply::Nobody;
    }
    let mut answer = String::new();
    match BufReader::new(stream).read_line(&mut answer) {
        Ok(_) => {
            let answer = answer.trim_end_matches(['\n', '\r']);
            match answer.strip_prefix(ANSWER) {
                Some("") => Reply::Done(String::new()),
                Some(rest) if rest.starts_with(' ') => Reply::Done(rest[1..].to_string()),
                _ => Reply::Unknown,
            }
        }
        // Windows can end a connection closed without an answer this way.
        Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => Reply::Unknown,
        Err(_) => Reply::Nobody,
    }
}

/// Answers one request from a later launch; `me` is this copy.
fn serve<S: Read + Write>(mut stream: S, key: &str, remote: &Remote, me: &Identity) {
    let mut line = String::new();
    if BufReader::new(&mut stream).read_line(&mut line).is_err() {
        return;
    }
    let line = line.trim_end();
    let Some(what) = Request::ALL.into_iter().find(|r| line == format!("{key}{}", r.word())) else {
        return;
    };
    match what {
        Request::Show => {
            log::info!("opened again; showing the window");
            remote.send(Command::Show);
        }
        Request::Quit => {
            log::info!("asked to quit: another version is starting, or Sounds Good is being removed");
            remote.send(Command::Quit);
        }
        Request::Identify => {
            let _ = writeln!(stream, "{ANSWER} {me}");
            return;
        }
    }
    let _ = writeln!(stream, "{ANSWER}");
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

    pub fn ask(address: &Path, what: Request) -> Reply {
        let Ok(stream) = UnixStream::connect(address) else {
            return Reply::Nobody;
        };
        let _ = stream.set_read_timeout(Some(PATIENCE));
        let _ = stream.set_write_timeout(Some(PATIENCE));
        request(stream, "", what)
    }

    pub fn listen(address: &Path, remote: Remote, me: Identity) -> std::io::Result<Listening> {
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
                serve(stream, "", &remote, &me);
            }
        })?;
        Ok(Listening {
            path: address.to_path_buf(),
        })
    }
}

#[cfg(windows)]
mod imp {
    pub use super::tcp::{address, ask, listen};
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

    pub fn ask(file: &Path, what: Request) -> Reply {
        let Ok(text) = std::fs::read_to_string(file) else {
            return Reply::Nobody;
        };
        let mut words = text.split_whitespace();
        let (Some(Ok(port)), Some(key)) = (words.next().map(str::parse::<u16>), words.next()) else {
            return Reply::Nobody;
        };
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let Ok(stream) = TcpStream::connect_timeout(&at, PATIENCE) else {
            return Reply::Nobody;
        };
        let _ = stream.set_read_timeout(Some(PATIENCE));
        let _ = stream.set_write_timeout(Some(PATIENCE));
        request(stream, &format!("{key} "), what)
    }

    pub fn listen(file: &Path, remote: Remote, me: Identity) -> std::io::Result<Listening> {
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
                serve(stream, &key, &remote, &me);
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

    pub fn ask(_: &Path, _: Request) -> Reply {
        Reply::Nobody
    }

    pub fn listen(_: &Path, _: Remote, _: Identity) -> std::io::Result<Listening> {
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

    fn identity(version: &str, program: &str) -> Identity {
        Identity::new(version, Path::new(program))
    }

    /// This build, from where the tests run it.
    fn me() -> Identity {
        identity("0.5.0", "/opt/sounds-good/sounds-good")
    }

    #[test]
    fn the_same_program_is_shown_another_takes_over() {
        let me = me();
        assert_eq!(meet(&me, Some(&me.clone())), Meeting::Show);
        // An update, unpacked in place or elsewhere.
        assert_eq!(
            meet(&me, Some(&identity("0.4.2", "/opt/sounds-good/sounds-good"))),
            Meeting::TakeOver
        );
        assert_eq!(
            meet(&me, Some(&identity("0.4.2", "/home/me/Downloads/sounds-good"))),
            Meeting::TakeOver
        );
        // Going back to an earlier version is that version's to decide; a
        // later one running is replaced all the same.
        assert_eq!(
            meet(&me, Some(&identity("0.6.0", "/opt/sounds-good/sounds-good"))),
            Meeting::TakeOver
        );
        // The same version, unpacked twice.
        assert_eq!(
            meet(&me, Some(&identity("0.5.0", "/home/me/Downloads/sounds-good"))),
            Meeting::TakeOver
        );
        // Older than the question of who it is.
        assert_eq!(meet(&me, None), Meeting::TakeOver);
    }

    #[test]
    fn an_identity_goes_on_one_line() {
        let spaced = identity("0.5.0", r"C:\Users\Jo Doe\Sounds Good 0.5.0\sounds-good.exe");
        assert_eq!(
            spaced.to_string(),
            r"0.5.0 C:\Users\Jo Doe\Sounds Good 0.5.0\sounds-good.exe"
        );
        assert_eq!(Identity::parse(&spaced.to_string()), Some(spaced));

        let odd = identity("0.5.0", "/tmp/a\nb\rc/sounds-good");
        assert!(!odd.to_string().contains(['\n', '\r']));
        assert_eq!(Identity::parse(&odd.to_string()), Some(odd));

        let nowhere = identity("0.5.0", "");
        assert_eq!(Identity::parse(&nowhere.to_string()), Some(nowhere));

        assert_eq!(Identity::parse(""), None);
        assert_eq!(Identity::parse("0.5.0"), None);
        assert_eq!(Identity::parse(" /opt/sounds-good"), None);
    }

    #[test]
    fn this_program_is_itself() {
        let this = Identity::this();
        assert_eq!(this.version, env!("CARGO_PKG_VERSION"));
        assert!(!this.program.is_empty());
        assert_eq!(meet(&this, Some(&Identity::this())), Meeting::Show);
    }

    #[cfg(unix)]
    #[test]
    fn a_second_launch_shows_the_first() {
        let dir = scratch("unix");
        let address = dir.join("sounds-good.sock");
        let (first, commands) = Remote::new();
        let Claim::First(Some(listening)) = claim_at(&address, &first, &me()) else {
            panic!("the first launch should listen");
        };
        let (second, _) = Remote::new();
        assert!(matches!(claim_at(&address, &second, &me()), Claim::AlreadyRunning));
        expect_show(&commands);
        assert!(commands.recv_timeout(Duration::from_millis(200)).is_err());

        // Once the first is gone, the next launch takes over.
        drop(listening);
        assert!(!address.exists());
        assert!(matches!(claim_at(&address, &second, &me()), Claim::First(Some(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Runs a copy that is `running`, as the program would: until it is
    /// asked to quit, then it goes, which takes a moment. What it was asked.
    fn run_copy(address: &Path, running: &Identity) -> Receiver<Command> {
        let (remote, commands) = Remote::new();
        let Claim::First(Some(listening)) = claim_at(address, &remote, running) else {
            panic!("the first launch should listen");
        };
        let (asked, asked_rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(command) = commands.recv() {
                let _ = asked.send(command);
                if command == Command::Quit {
                    std::thread::sleep(Duration::from_millis(300));
                    drop(listening);
                    return;
                }
            }
        });
        asked_rx
    }

    #[test]
    fn another_version_or_copy_takes_over() {
        for (name, other) in [
            ("version", identity("0.4.2", "/opt/sounds-good/sounds-good")),
            ("path", identity("0.5.0", "/home/me/Downloads/sounds-good")),
        ] {
            let dir = scratch(&format!("take-over-{name}"));
            let address = dir.join("instance");
            let asked = run_copy(&address, &other);

            let (remote, commands) = Remote::new();
            let Claim::First(Some(_listening)) = claim_at(&address, &remote, &me()) else {
                panic!("another {name} should be replaced");
            };
            assert_eq!(asked.recv_timeout(Duration::from_secs(2)), Ok(Command::Quit), "{name}");
            // It went before this one took its place, and was not asked to show.
            assert!(asked.recv_timeout(Duration::from_secs(2)).is_err(), "{name}");
            assert_eq!(imp::ask(&address, Request::Identify), Reply::Done(me().to_string()));
            assert!(commands.try_recv().is_err());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// A copy of an earlier version, which knows only the requests `knows`:
    /// it answers those, hangs up on others, and on "quit" goes, after a
    /// moment. What it was asked, of what it knows.
    fn earlier_copy(address: &Path, knows: &'static [&'static str]) -> Receiver<&'static str> {
        fn serve_as_earlier<S: Read + Write>(mut stream: S, key: &str, knows: &[&'static str]) -> Option<&'static str> {
            let mut line = String::new();
            BufReader::new(&mut stream).read_line(&mut line).ok()?;
            let word = knows.iter().find(|w| line.trim_end() == format!("{key}{w}"))?;
            writeln!(stream, "{ANSWER}").ok()?;
            Some(word)
        }
        let (asked, asked_rx) = mpsc::channel();
        let address = address.to_path_buf();
        std::fs::create_dir_all(address.parent().unwrap()).unwrap();
        #[cfg(unix)]
        let (listener, key) = (std::os::unix::net::UnixListener::bind(&address).unwrap(), "");
        #[cfg(windows)]
        let (listener, key) = {
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            std::fs::write(&address, format!("{port} 0123456789abcdef\n")).unwrap();
            (listener, "0123456789abcdef ")
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let Some(word) = serve_as_earlier(stream, key, knows) else {
                    continue;
                };
                let _ = asked.send(word);
                if word == "quit" {
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = std::fs::remove_file(&address);
                    return;
                }
            }
        });
        asked_rx
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn an_earlier_version_is_asked_to_quit() {
        let dir = scratch("earlier");
        let address = dir.join("instance");
        // 0.4.1 knows "show" and "quit", not "identify".
        let asked = earlier_copy(&address, &["show", "quit"]);
        let (remote, commands) = Remote::new();
        let Claim::First(Some(_listening)) = claim_at(&address, &remote, &me()) else {
            panic!("an earlier version should be replaced");
        };
        assert_eq!(asked.recv_timeout(Duration::from_secs(2)), Ok("quit"));
        assert!(asked.recv_timeout(Duration::from_millis(200)).is_err());
        assert_eq!(imp::ask(&address, Request::Identify), Reply::Done(me().to_string()));
        assert!(commands.try_recv().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_version_that_cannot_quit_is_shown_as_before() {
        let dir = scratch("earliest");
        let address = dir.join("instance");
        // Up to 0.4.0, a copy knew only "show".
        let asked = earlier_copy(&address, &["show"]);
        let (remote, _) = Remote::new();
        assert!(matches!(claim_at(&address, &remote, &me()), Claim::AlreadyRunning));
        assert_eq!(asked.recv_timeout(Duration::from_secs(2)), Ok("show"));
        assert!(address.exists());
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
        let Claim::First(Some(_listening)) = claim_at(&address, &remote, &me()) else {
            panic!("a dead socket should be replaced");
        };
        assert_eq!(imp::ask(&address, Request::Show), Reply::Done(String::new()));
        expect_show(&commands);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_loopback_port_needs_the_key() {
        let dir = scratch("tcp");
        let file = dir.join("instance");
        let (remote, commands) = Remote::new();
        let listening = tcp::listen(&file, remote, me()).unwrap();
        assert_eq!(tcp::ask(&file, Request::Identify), Reply::Done(me().to_string()));
        assert_eq!(tcp::ask(&file, Request::Show), Reply::Done(String::new()));
        expect_show(&commands);
        // Removing the program, or another version starting, asks the
        // running copy to quit.
        assert_eq!(tcp::ask(&file, Request::Quit), Reply::Done(String::new()));
        assert_eq!(commands.recv_timeout(Duration::from_secs(2)), Ok(Command::Quit));

        // A wrong key is ignored.
        let text = std::fs::read_to_string(&file).unwrap();
        let port = text.split_whitespace().next().unwrap();
        std::fs::write(&file, format!("{port} 0123456789abcdef\n")).unwrap();
        for what in Request::ALL {
            assert_eq!(tcp::ask(&file, what), Reply::Unknown);
        }
        assert!(commands.recv_timeout(Duration::from_millis(200)).is_err());

        drop(listening);
        assert!(!file.exists());
        assert_eq!(tcp::ask(&file, Request::Show), Reply::Nobody);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
