//! What to attach to a problem report: the program, the system, the route
//! and what it is doing, the devices, the settings and the recent log.
//!
//! The report is Markdown that reads well both pasted into a GitHub issue
//! (the long parts fold away) and as plain text in a terminal.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};
use sounds_good_dsp::lin_to_db;

use crate::backend;
use crate::config::{Route, Settings};
use crate::login;
use crate::shared::{Shared, SourceVolume, Status};

/// Log lines kept for the report.
const LOG_LINES: usize = 300;

static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
static STARTED: OnceLock<Instant> = OnceLock::new();

/// Sends log messages where `RUST_LOG` says (standard error, `warn` and up
/// by default) and also keeps the recent ones for the report: everything of
/// ours from `info` up, everyone's warnings and errors. Keeping is
/// best-effort: a line that would have to wait for the lock is dropped.
struct Logger {
    inner: env_logger::Logger,
}

fn worth_keeping(meta: &Metadata<'_>) -> bool {
    meta.level() <= Level::Warn || (meta.level() <= Level::Info && meta.target().starts_with("sounds_good"))
}

impl Log for Logger {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        self.inner.enabled(meta) || worth_keeping(meta)
    }

    fn log(&self, record: &Record<'_>) {
        if self.inner.matches(record) {
            self.inner.log(record);
        }
        if worth_keeping(record.metadata()) {
            let at = STARTED.get().map_or(0.0, |t| t.elapsed().as_secs_f64());
            let line = format!("{at:8.3}s {:<5} {}: {}", record.level(), record.target(), record.args());
            if let Ok(mut recent) = RECENT.try_lock() {
                if recent.len() == LOG_LINES {
                    recent.pop_front();
                }
                recent.push_back(line);
            }
        }
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Sets up logging; call once, first thing.
pub fn init_logging() {
    STARTED.get_or_init(Instant::now);
    let inner = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).build();
    let level = inner.filter().max(LevelFilter::Info);
    if log::set_boxed_logger(Box::new(Logger { inner })).is_ok() {
        log::set_max_level(level);
    }
}

fn recent_log() -> Vec<String> {
    RECENT.lock().map(|r| r.iter().cloned().collect()).unwrap_or_default()
}

/// The routes and devices on this system, as `sounds-good devices` prints
/// them. (The end-to-end tests read that output; keep its shape.)
pub fn devices_text() -> String {
    let mut out = String::new();
    let routes = backend::available_routes();
    let _ = writeln!(out, "Routes on this system (first is used for \"auto\"):");
    for route in &routes {
        let _ = writeln!(out, "  {}", route.label());
    }
    for route in routes {
        let _ = writeln!(out, "\n{}", route.label());
        match backend::list_devices(route) {
            Ok(list) => {
                let mut print = |title: &str, devices: &[backend::DeviceInfo]| {
                    if devices.is_empty() {
                        return;
                    }
                    let _ = writeln!(out, "  {title}:");
                    for d in devices {
                        let mark = if d.is_default { " (system default)" } else { "" };
                        let _ = writeln!(out, "    {}{mark}\n      id: {}", d.name, d.id);
                    }
                };
                print("play on", &list.outputs);
                print("capture from", &list.captures);
            }
            Err(e) => {
                let _ = writeln!(out, "  unavailable: {e:#}");
            }
        }
    }
    out
}

/// The operating system and its version, as far as it can be found out.
fn system() -> String {
    let arch = std::env::consts::ARCH;
    let name = os_version().unwrap_or_else(|| std::env::consts::OS.to_string());
    format!("{name}, {arch}")
}

#[cfg(target_os = "linux")]
fn os_version() -> Option<String> {
    let release = std::fs::read_to_string("/etc/os-release").ok()?;
    let pretty = release
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_else(|| "Linux".into());
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    Some(format!("{pretty} (Linux {})", kernel.trim()))
}

#[cfg(target_os = "macos")]
fn os_version() -> Option<String> {
    let run = |arg: &str| {
        let out = std::process::Command::new("sw_vers").arg(arg).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    Some(format!("macOS {} ({})", run("-productVersion")?, run("-buildVersion")?))
}

#[cfg(windows)]
fn os_version() -> Option<String> {
    use std::os::windows::process::CommandExt;
    // Without this a console window would flash up from the GUI.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("cmd")
        .args(["/c", "ver"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn os_version() -> Option<String> {
    None
}

/// Version of the PipeWire daemon, which matters more than the library's.
fn audio_system() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    // "pipewire\nCompiled with libpipewire 1.0.5\nLinked with libpipewire 1.0.5"
    let out = std::process::Command::new("pipewire").arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .find(|l| l.starts_with("Linked with"))
        .or_else(|| text.lines().find(|l| l.contains("libpipewire")))?;
    Some(format!("PipeWire {}", line.split_whitespace().last()?))
}

fn route_text(route: Route) -> String {
    match route {
        Route::Auto => format!("Automatic: {}", backend::resolve(Route::Auto).label()),
        other => other.label().to_string(),
    }
}

fn source_volume_text(v: SourceVolume) -> String {
    if v == SourceVolume::UNITY {
        "not in the way (or at full volume)".into()
    } else if v.muted {
        "muted".into()
    } else {
        format!("{:.1} dB, divided out before processing", lin_to_db(v.gain))
    }
}

/// The report. `live` is the running engine's state, if there is one.
pub fn report(settings: &Settings, live: Option<&Shared>) -> String {
    report_with(settings, live, &devices_text())
}

/// The report, with the list of devices given. (Tests give their own: on
/// Windows, listing devices from short-lived test threads can leave the
/// audio library's shared device enumerator unusable for the next test.)
fn report_with(settings: &Settings, live: Option<&Shared>, devices: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "### Sounds Good diagnostics\n");
    let _ = writeln!(out, "- **Version:** {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "- **System:** {}", system());
    if let Some(audio) = audio_system() {
        let _ = writeln!(out, "- **Audio system:** {audio}");
    }
    let available: Vec<_> = backend::available_routes().iter().map(|r| r.label()).collect();
    let _ = writeln!(
        out,
        "- **Route:** {} (available: {})",
        route_text(settings.route),
        available.join(", ")
    );
    if login::SUPPORTED {
        let yes_no = |b: bool| if b { "yes" } else { "no" };
        let _ = writeln!(
            out,
            "- **Background:** starts at login: {}, keeps running when closed: {}",
            yes_no(login::is_enabled()),
            yes_no(settings.keep_running)
        );
    }

    match live {
        None => {
            let _ = writeln!(out, "- **Status:** not running");
        }
        Some(shared) => {
            let status = match shared.status() {
                Status::Stopped => "stopped".to_string(),
                Status::Starting => "starting".to_string(),
                Status::Running(route) => format!("running: {route}"),
                Status::Error(message) => format!("error: {message}"),
                Status::NeedsUser(message) => format!("waiting for the user: {message}"),
            };
            let _ = writeln!(out, "- **Status:** {status}");
            let rate = shared.sample_rate.load(Relaxed);
            if rate > 0 {
                let _ = writeln!(
                    out,
                    "- **Stream:** {:.1} kHz, {} channels, adds {} delay, {} dropouts",
                    rate as f32 / 1000.0,
                    shared.channels.load(Relaxed),
                    shared.delay_text(),
                    shared.dropouts.load(Relaxed)
                );
            }
            if backend::resolve(settings.route) == Route::Devices {
                let _ = writeln!(
                    out,
                    "- **System volume ahead of the capture:** {}",
                    source_volume_text(shared.source_volume())
                );
            }
            let in_force = shared.params();
            let _ = writeln!(
                out,
                "- **Settings in force:** {}{}",
                in_force.matching_preset().map_or("custom", |p| p.name()),
                if in_force.enabled { "" } else { ", switched off" }
            );
            let whereabouts = shared.whereabouts();
            if let Some(output) = &whereabouts.output {
                let _ = writeln!(out, "- **Playing on:** {output}");
            }
            if let Some(apps) = &whereabouts.apps {
                let _ = writeln!(
                    out,
                    "- **Apps playing:** {}",
                    if apps.is_empty() {
                        "none".to_string()
                    } else {
                        apps.join(", ")
                    }
                );
            }
            let m = shared.meters();
            let _ = writeln!(
                out,
                "- **Meters:** in {:.1} LUFS, out {:.1} LUFS, speech {}, dialogue {:+.1} dB, leveler {:+.1} dB, \
                 compressor {:.1} dB, limiter {:.1} dB",
                m.input_lufs.max(-99.9),
                m.output_lufs.max(-99.9),
                if m.speech { "yes" } else { "no" },
                m.dialogue_boost_db,
                m.leveler_gain_db,
                m.compressor_gain_db,
                m.limiter_gain_db
            );
        }
    }

    let fold = |out: &mut String, title: &str, lang: &str, body: &str| {
        let _ = writeln!(
            out,
            "\n<details><summary>{title}</summary>\n\n```{lang}\n{}\n```\n\n</details>",
            body.trim_end()
        );
    };
    fold(&mut out, "Devices", "text", devices);
    #[cfg(windows)]
    fold(
        &mut out,
        "Inside Windows' audio engine",
        "text",
        &crate::apo::system::report(),
    );
    let settings_text = toml::to_string_pretty(settings).unwrap_or_else(|e| format!("(could not write: {e})"));
    fold(&mut out, "Settings", "toml", &settings_text);
    let log = recent_log();
    let log_text = if log.is_empty() {
        "(nothing logged)".to_string()
    } else {
        log.join("\n")
    };
    fold(&mut out, "Recent log", "text", &log_text);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sounds_good_dsp::Params;

    const DEVICES: &str = "Routes on this system (first is used for \"auto\"):\n  Testing\n";

    #[test]
    fn report_without_a_running_engine() {
        let text = report_with(&Settings::default(), None, DEVICES);
        assert!(text.starts_with("### Sounds Good diagnostics"));
        assert!(text.contains("keeps running when closed: yes"));
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
        assert!(text.contains("**Status:** not running"));
        assert!(text.contains("<summary>Devices</summary>\n\n```text\nRoutes on this system"));
        assert!(text.contains("<summary>Settings</summary>"));
        // The settings are there in full, so they can be read back.
        let start = text.find("```toml\n").unwrap() + 8;
        let end = start + text[start..].find("\n```").unwrap();
        assert_eq!(Settings::parse(&text[start..end]).unwrap(), Settings::default());
    }

    #[test]
    fn report_of_a_running_engine() {
        let shared = Shared::new(&Params::default(), 0.0);
        shared.set_status(Status::Running("Testing".into()));
        shared.sample_rate.store(48_000, Relaxed);
        shared.channels.store(2, Relaxed);
        shared.dropouts.store(3, Relaxed);
        shared.set_source_volume(Some(SourceVolume {
            gain: 0.5,
            muted: false,
        }));
        let settings = Settings {
            route: Route::Devices,
            ..Settings::default()
        };
        shared.set_params(&Params::preset(sounds_good_dsp::Preset::Night));
        shared.set_output_name("Speakers");
        shared.set_playing_apps(Some(vec!["Firefox".into(), "Spotify".into()]));
        let text = report_with(&settings, Some(&shared), DEVICES);
        assert!(text.contains("**Status:** running: Testing"), "{text}");
        assert!(text.contains("**Settings in force:** Night\n"), "{text}");
        assert!(text.contains("**Playing on:** Speakers"), "{text}");
        assert!(text.contains("**Apps playing:** Firefox, Spotify"), "{text}");
        assert!(text.contains("48.0 kHz, 2 channels"), "{text}");
        assert!(text.contains("3 dropouts"), "{text}");
        assert!(text.contains("-6.0 dB, divided out"), "{text}");
    }

    #[test]
    fn source_volume_wording() {
        assert!(source_volume_text(SourceVolume::UNITY).starts_with("not in the way"));
        assert_eq!(source_volume_text(SourceVolume { gain: 0.5, muted: true }), "muted");
    }
}
