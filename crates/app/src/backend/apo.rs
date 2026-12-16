//! Windows: the processing runs inside Windows' audio engine, in the
//! audio processing object (APO) set up on the output devices
//! ([`crate::apo`]). This route processes nothing itself: it hands the APO
//! the settings through the shared file, says the window is there (without
//! a window the APO passes the sound through), and shows what the APO on
//! the default output device reports.
//!
//! Nothing is buffered on the way: the delay is the APO's look-ahead.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use sounds_good_link::file::{link_path, Mapping};
use sounds_good_link::{Region, LAYOUT_VERSION};

use super::{DeviceInfo, DeviceList};
use crate::apo::state::Endpoint;
use crate::apo::system;
use crate::config::Settings;
use crate::engine::{NeedsUser, Stop};
use crate::shared::Shared;

/// How often the settings and the heartbeat are written, and the APO's
/// report read. Well within the APO's patience (`PRESENT_FOR_MS`).
const POLL: Duration = Duration::from_millis(50);

/// How often to look for the default output device again.
const DEVICE_POLL: Duration = Duration::from_secs(1);

/// The output devices: where the APO may be set up. Windows itself picks
/// the one that plays.
pub fn list_devices() -> Result<DeviceList> {
    let outputs = system::endpoints()?
        .into_iter()
        .map(|e| DeviceInfo {
            id: e.id,
            name: e.name,
            is_default: e.is_default,
        })
        .collect();
    Ok(DeviceList {
        outputs,
        captures: Vec::new(),
    })
}

/// What the status says while the APO is not set up.
const NOT_SET_UP: &str = "Not set up in Windows' audio engine yet";
/// What it says while the APO set up cannot be used.
const SET_UP_AGAIN: &str = "The part in Windows' audio engine needs setting up again";

/// Whether a status message is one of those that setting up deals with
/// (which the window does when it opens).
pub fn needs_setting_up(message: &str) -> bool {
    message == NOT_SET_UP || message == SET_UP_AGAIN
}

/// Checks that the APO is set up, and of this version.
fn check_installed() -> Result<()> {
    if let Some(problem) = system::architecture_problem() {
        return Err(NeedsUser(format!("Not available here: {problem}")).into());
    }
    match system::installed()? {
        None => Err(NeedsUser(NOT_SET_UP.into()).into()),
        Some(i) if i.link_version != LAYOUT_VERSION || !i.dll_present => Err(NeedsUser(SET_UP_AGAIN.into()).into()),
        Some(_) => Ok(()),
    }
}

pub fn run(_settings: &Settings, shared: &Arc<Shared>, stop: &Arc<Stop>) -> Result<()> {
    check_installed()?;
    let path = link_path()?;
    let mapping = Mapping::open(&path, true).map_err(|e| {
        NeedsUser(format!(
            "Could not open {} ({e}): set Sounds Good up again",
            path.display()
        ))
    })?;
    let region = mapping.region().context("mapping the shared file")?;
    region.initialize();
    // No volume control ahead of the processing: Windows applies the
    // system volume after the effects, the APO among them.
    shared.set_source_volume(None);
    let result = serve(region, shared, stop);
    region.control.detach();
    result
}

/// The route's loop, until a stop is asked for.
fn serve(region: &Region, shared: &Shared, stop: &Stop) -> Result<()> {
    let control = &region.control;
    let pid = std::process::id();
    let mut written = None;
    let mut device: Option<Endpoint> = None;
    let mut device_at: Option<Instant> = None;
    let mut last_frames = None;
    loop {
        let now = system::tick();
        let generation = shared.generation();
        if written != Some(generation) {
            control.write_params(&shared.params());
            written = Some(generation);
        }
        control.set_volume_db(shared.volume_db());
        control.beat(now, pid);

        if device_at.is_none_or(|t| t.elapsed() >= DEVICE_POLL) {
            device_at = Some(Instant::now());
            let now_default = system::default_endpoint();
            if now_default.as_ref().map(|d| &d.id) != device.as_ref().map(|d| &d.id) {
                last_frames = None;
                shared.clear_stream();
            }
            device = now_default;
            let text = match &device {
                Some(d) => {
                    shared.set_output_name(&d.name);
                    format!("Inside Windows' audio engine, on {}", d.name)
                }
                None => "Inside Windows' audio engine, no output device".to_string(),
            };
            if shared.status() != crate::shared::Status::Running(text.clone()) {
                shared.set_status(crate::shared::Status::Running(text));
            }
        }

        match device.as_ref().and_then(|d| system::activity(region, &d.id, now)) {
            Some(activity) if activity.is_playing() => {
                let state = activity.state;
                if last_frames != Some(state.frames) {
                    last_frames = Some(state.frames);
                    shared.blocks.fetch_add(1, Relaxed);
                }
                shared.publish_meters(&state.meters);
                shared.sample_rate.store(state.sample_rate, Relaxed);
                shared.channels.store(state.channels, Relaxed);
                if state.sample_rate > 0 {
                    let us = u64::from(state.latency_frames) * 1_000_000 / u64::from(state.sample_rate);
                    shared.latency_us.store(us as u32, Relaxed);
                }
                // The APO runs inside the audio engine's own cycle: its
                // look-ahead is all it adds.
                shared.latency_exact.store(true, Relaxed);
            }
            _ => {
                if last_frames.take().is_some() {
                    shared.clear_stream();
                }
            }
        }

        if stop.wait(POLL) {
            return Ok(());
        }
    }
}
