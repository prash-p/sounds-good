//! Sounds Good: evens out the volume of whatever your computer is playing.

// Without this, Windows opens a console window next to the GUI.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod apo;
mod backend;
mod background;
mod bridge;
mod config;
mod diagnostics;
mod engine;
mod gui;
mod icon;
mod login;
mod offline;
mod profiles;
mod shared;
mod tray;

use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use sounds_good_dsp::Preset;

use config::{Route, Settings, Surround};
use engine::Engine;
use shared::{Shared, Status};

#[derive(Parser)]
#[command(
    name = "sounds-good",
    version,
    about = "Evens out the volume of whatever your computer is playing",
    long_about = "Evens out the volume of whatever your computer is playing: quiet dialogue \
                  comes up, loud scenes come down.\n\nRun without arguments for the window."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Open without the window, processing (how the login item starts it)
    #[arg(long, hide = true)]
    background: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Route and process system audio without a window, until Ctrl-C
    Run(RunArgs),
    /// List the routes and devices available on this system
    Devices,
    /// Process a WAV file and report what changed
    Process {
        /// File to read
        input: PathBuf,
        /// File to write
        output: PathBuf,
        /// Preset to use: leveling, gentle, movie or night [default: saved settings]
        #[arg(long)]
        preset: Option<String>,
    },
    /// Print the location of the settings file
    ConfigPath,
    /// Print a report to attach when something is wrong: system, route,
    /// devices, settings and log
    Diagnostics {
        /// Start the route for this many seconds first, to report how it runs
        #[arg(long, value_name = "SECONDS")]
        run: Option<f32>,
    },
    /// Set up, remove or check the component that levels inside Windows'
    /// audio engine
    #[cfg(windows)]
    #[command(subcommand)]
    Apo(ApoCommand),
    /// Remove Sounds Good from this computer: from Windows' audio engine and
    /// the output devices, from the apps that start at login, and from
    /// Settings › Apps (Windows asks for administrator rights)
    #[cfg(windows)]
    Uninstall {
        /// Show no message when done
        #[arg(long)]
        quiet: bool,
    },
}

#[cfg(windows)]
#[derive(Subcommand)]
enum ApoCommand {
    /// Set it up on output devices (Windows asks for administrator rights)
    Install {
        /// Output device to set it up on, an id from `sounds-good apo status`; repeat for several [default: every
        /// output device but virtual cables]
        #[arg(long = "device", value_name = "ID")]
        devices: Vec<String>,
        /// Where to write what was done (for the copy started as administrator)
        #[arg(long, hide = true)]
        report: Option<PathBuf>,
    },
    /// Remove it from output devices, putting back what they had (Windows
    /// asks for administrator rights)
    Uninstall {
        /// Output device to remove it from; repeat for several [default: all, and remove it from Windows]
        #[arg(long = "device", value_name = "ID")]
        devices: Vec<String>,
        /// Where to write what was done (for the copy started as administrator)
        #[arg(long, hide = true)]
        report: Option<PathBuf>,
    },
    /// Show where it is set up, and what it does on each output device
    Status,
}

#[derive(clap::Args)]
struct RunArgs {
    /// Preset to use: leveling, gentle, movie or night [default: saved settings]
    #[arg(long)]
    preset: Option<String>,
    /// Routing method: auto, pipewire, tap, devices or apo [default: saved settings]
    #[arg(long)]
    route: Option<String>,
    /// Device to capture from (an id from `sounds-good devices`)
    #[arg(long)]
    capture: Option<String>,
    /// Device to play on (an id from `sounds-good devices`)
    #[arg(long)]
    output: Option<String>,
    /// Output volume in dB, 0 or below [default: saved settings]
    #[arg(long, allow_negative_numbers = true)]
    volume: Option<f32>,
    /// Frames per audio cycle to ask the devices for [default: saved settings, normally automatic]
    #[arg(long)]
    buffer_frames: Option<u32>,
    /// PipeWire route: surround sound off, mix-down (to stereo, dialogue first) or keep [default: saved settings]
    #[arg(long, value_name = "MODE")]
    surround: Option<String>,
    /// Route the sound without processing it (for measuring the delay of a route)
    #[arg(long)]
    bypass: bool,
    /// Do not print the live meter line
    #[arg(long)]
    quiet: bool,
    /// Stop by itself after this many seconds [default: run until Ctrl-C]
    #[arg(long, value_name = "SECONDS")]
    duration: Option<f32>,
}

fn parse_preset(name: &str) -> anyhow::Result<Preset> {
    Preset::from_name(name).with_context(|| {
        let names: Vec<String> = Preset::ALL.iter().map(|p| p.name().to_lowercase()).collect();
        format!("unknown preset \"{name}\" ({})", names.join(", "))
    })
}

fn parse_surround(name: &str) -> anyhow::Result<Surround> {
    Ok(match name.to_lowercase().as_str() {
        "off" => Surround::Off,
        "mix-down" | "mixdown" => Surround::MixDown,
        "keep" => Surround::Keep,
        other => bail!("unknown surround mode \"{other}\" (off, mix-down, keep)"),
    })
}

fn parse_route(name: &str) -> anyhow::Result<Route> {
    Ok(match name.to_lowercase().as_str() {
        "auto" => Route::Auto,
        "pipewire" => Route::PipeWire,
        "tap" => Route::Tap,
        "devices" => Route::Devices,
        "apo" => Route::Apo,
        other => bail!("unknown route \"{other}\" (auto, pipewire, tap, devices, apo)"),
    })
}

fn load_settings() -> Settings {
    Settings::load().unwrap_or_else(|e| {
        eprintln!("warning: ignoring settings file: {e:#}");
        Settings::default()
    })
}

fn main() -> anyhow::Result<()> {
    diagnostics::init_logging();
    let cli = Cli::parse();
    match cli.command {
        None => {
            detach_own_console();
            gui::run(load_settings(), cli.background)
        }
        Some(Command::Run(args)) => run_headless(args),
        Some(Command::Devices) => list_devices(),
        Some(Command::Process { input, output, preset }) => process_file(input, output, preset),
        Some(Command::Diagnostics { run }) => {
            print_diagnostics(run);
            Ok(())
        }
        #[cfg(windows)]
        Some(Command::Apo(command)) => apo_command(command),
        #[cfg(windows)]
        Some(Command::Uninstall { quiet }) => uninstall(quiet),
        Some(Command::ConfigPath) => {
            match Settings::path() {
                Some(path) => println!("{}", path.display()),
                None => bail!("no settings directory on this system"),
            }
            Ok(())
        }
    }
}

/// On Windows a double-clicked program that can also be used from a
/// terminal gets a console window of its own. Close it when it was opened
/// just for us; leave a terminal we were started from alone.
#[cfg(windows)]
fn detach_own_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
        fn FreeConsole() -> i32;
    }
    let mut attached = [0u32; 2];
    // SAFETY: plain Win32 calls; the list has room for the two entries asked for.
    unsafe {
        if GetConsoleProcessList(attached.as_mut_ptr(), attached.len() as u32) == 1 {
            FreeConsole();
        }
    }
}

#[cfg(not(windows))]
fn detach_own_console() {}

fn process_file(input: PathBuf, output: PathBuf, preset: Option<String>) -> anyhow::Result<()> {
    let mut params = load_settings().params;
    if let Some(name) = preset {
        params.apply_preset(parse_preset(&name)?);
    }
    params.enabled = true;
    let outcome = offline::process_file(&input, &output, &params)?;
    let label = params.matching_preset().map(|p| p.name()).unwrap_or("Custom");
    println!("preset            {label}");
    println!("                  {:>10} {:>10}", "before", "after");
    println!(
        "loudness (LUFS)   {:>10.1} {:>10.1}",
        outcome.before.integrated_lufs, outcome.after.integrated_lufs
    );
    println!(
        "range (LU)        {:>10.1} {:>10.1}",
        outcome.before.range_lu, outcome.after.range_lu
    );
    println!(
        "peak (dBFS)       {:>10.1} {:>10.1}",
        sounds_good_dsp::lin_to_db(outcome.before.sample_peak),
        sounds_good_dsp::lin_to_db(outcome.after.sample_peak)
    );
    println!("speech heard in   {:>9.0} %", outcome.speech_share * 100.0);
    println!(
        "{:.1} s of audio processed {:.0}x faster than real time",
        outcome.seconds, outcome.speed
    );
    Ok(())
}

/// `sounds-good apo …`. Setting up and removing need administrator rights:
/// without them, the program starts itself again as administrator (Windows
/// asks), and prints what that copy reports.
#[cfg(windows)]
fn apo_command(command: ApoCommand) -> anyhow::Result<()> {
    use apo::system;

    let (verb, devices, report) = match command {
        ApoCommand::Status => {
            print!("{}", system::report());
            return Ok(());
        }
        ApoCommand::Install { devices, report } => ("install", devices, report),
        ApoCommand::Uninstall { devices, report } => ("uninstall", devices, report),
    };
    if report.is_none() && !system::is_elevated() {
        let mut args = vec!["apo".to_string(), verb.to_string()];
        for id in &devices {
            args.push("--device".into());
            args.push(id.clone());
        }
        let (ok, text) = system::run_elevated(&args, None)?;
        if !text.is_empty() {
            println!("{text}");
        }
        if !ok {
            bail!("the {verb} did not complete");
        }
        return Ok(());
    }
    let result = match verb {
        "install" => system::install(&devices),
        _ => system::uninstall(&devices),
    };
    match report {
        None => println!("{}", result?),
        Some(path) => {
            let text = match &result {
                Ok(text) => text.clone(),
                Err(e) => format!("error: {e:#}"),
            };
            std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
            result?;
        }
    }
    Ok(())
}

/// `sounds-good uninstall`, which *Uninstall* in Settings › Apps runs:
/// takes Sounds Good off the computer. A running copy is asked to quit
/// first, so that it lets go of the shared file and does not set the
/// component up again; then the component goes (as administrator: Windows
/// asks), with the shared folder and the login item. A message says how it
/// went, unless `quiet`.
#[cfg(windows)]
fn uninstall(quiet: bool) -> anyhow::Result<()> {
    use apo::system;

    if background::quit_running() {
        log::info!("asked the running Sounds Good to quit");
    }
    let removed = if system::is_elevated() {
        system::uninstall(&[]).map(|text| (true, text))
    } else {
        system::run_elevated(&["apo".into(), "uninstall".into()], None)
    };
    let outcome = match removed {
        Ok((true, _)) => {
            system::remove_shared_folder();
            Ok(match login::set(false) {
                Ok(()) => String::new(),
                Err(e) => format!("\n\nIt may still try to start at login: {e:#}."),
            })
        }
        Ok((false, text)) if text.is_empty() => Err("the removal did not complete".to_string()),
        Ok((false, text)) => Err(text.strip_prefix("error: ").unwrap_or(&text).to_string()),
        Err(e) => Err(format!("{e:#}")),
    };
    match outcome {
        Ok(note) => {
            if !quiet {
                system::message(
                    &format!(
                        "Sounds Good is removed from this computer, and your output devices have \
                         their own effects back.\n\nYou can delete the folder you unpacked Sounds \
                         Good into.{note}"
                    ),
                    false,
                );
            }
            Ok(())
        }
        Err(why) => {
            if !quiet {
                system::message(&format!("Sounds Good was not removed: {why}."), true);
            }
            bail!("Sounds Good was not removed: {why}")
        }
    }
}

fn list_devices() -> anyhow::Result<()> {
    print!("{}", diagnostics::devices_text());
    Ok(())
}

fn print_diagnostics(run: Option<f32>) {
    let settings = load_settings();
    let Some(seconds) = run.filter(|s| *s > 0.0) else {
        println!("{}", diagnostics::report(&settings, None));
        return;
    };
    eprintln!("running the route for {seconds} s…");
    let shared = Arc::new(Shared::new(&settings.params, settings.volume_db));
    let mut engine = Engine::new(shared.clone());
    engine.start(settings.clone());
    std::thread::sleep(Duration::from_secs_f32(seconds));
    // Taken while it still runs; stopping clears the stream facts.
    let report = diagnostics::report(&settings, Some(&shared));
    engine.stop();
    println!("{report}");
}

fn run_headless(args: RunArgs) -> anyhow::Result<()> {
    let mut settings = load_settings();
    if let Some(name) = &args.preset {
        settings.params.apply_preset(parse_preset(name)?);
    }
    if let Some(name) = &args.route {
        settings.route = parse_route(name)?;
    }
    if args.capture.is_some() {
        settings.capture_device = args.capture.clone();
    }
    if args.output.is_some() {
        settings.output_device = args.output.clone();
    }
    if let Some(db) = args.volume {
        settings.volume_db = db;
    }
    if let Some(frames) = args.buffer_frames {
        settings.buffer_frames = frames;
    }
    if let Some(mode) = &args.surround {
        settings.surround = parse_surround(mode)?;
    }
    settings.params.enabled = !args.bypass;
    let settings = settings.sanitized();

    let shared = Arc::new(Shared::new(&settings.params, settings.volume_db));
    let mut engine = Engine::new(shared.clone());

    // The first Ctrl-C stops cleanly. A second one does not wait for that:
    // the audio system can keep a route busy (while macOS shows a permission
    // dialog, for one), and the system cleans up after a process anyway.
    let (quit_tx, quit_rx) = std::sync::mpsc::channel();
    let asked = std::sync::atomic::AtomicBool::new(false);
    ctrlc::set_handler(move || {
        if asked.swap(true, Relaxed) {
            std::process::exit(130);
        }
        let _ = quit_tx.send(());
    })
    .context("installing the Ctrl-C handler")?;

    engine.start(settings);
    let deadline = args
        .duration
        .map(|s| std::time::Instant::now() + Duration::from_secs_f32(s.max(0.0)));
    let mut last_status = Status::Stopped;
    let live = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let mut ticks = 0u32;
    loop {
        match quit_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            break;
        }
        let status = shared.status();
        if status != last_status {
            match &status {
                Status::Running(route) => eprintln!("\nrunning: {route}"),
                Status::Error(message) | Status::NeedsUser(message) => eprintln!("\nerror: {message}"),
                Status::Starting | Status::Stopped => {}
            }
            last_status = status;
        }
        if !args.quiet && matches!(last_status, Status::Running(_)) {
            // A terminal gets one line that updates in place; a log file
            // gets a line a second.
            ticks += 1;
            if !live && ticks % 4 != 0 {
                continue;
            }
            let m = shared.meters();
            eprint!(
                "{}in {:>6.1} LUFS  out {:>6.1} LUFS  speech {}  dialogue {:>+4.1} dB  leveler {:>+5.1} dB  \
                 comp {:>5.1} dB  limiter {:>5.1} dB  delay {}  dropouts {}{}",
                if live { "\r" } else { "" },
                m.input_lufs.max(-99.9),
                m.output_lufs.max(-99.9),
                if m.speech { "yes" } else { " no" },
                m.dialogue_boost_db,
                m.leveler_gain_db,
                m.compressor_gain_db,
                m.limiter_gain_db,
                shared.delay_text(),
                shared.dropouts.load(Relaxed),
                if live { "   " } else { "\n" },
            );
        }
    }
    eprintln!(
        "\nstopping (added delay {}, dropouts {})",
        shared.delay_text(),
        shared.dropouts.load(Relaxed)
    );
    engine.stop();
    eprintln!("stopped");
    Ok(())
}
