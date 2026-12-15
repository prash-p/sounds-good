//! Route between two audio devices: capture from one, play on another.
//!
//! This works wherever the system offers a device that carries what the
//! applications play:
//!
//! * **Windows** – a virtual cable such as VB-CABLE: point the system at its
//!   playback end, capture its recording end, and play on the real speakers.
//!   An output device can also be captured in loopback, without a cable.
//! * **macOS** – a loopback device such as BlackHole, as the faster
//!   alternative to the tap.
//! * **Linux without PipeWire** – a monitor source.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, SampleFormat, StreamConfig, SupportedBufferSize, SupportedStreamConfig};

use super::{looks_virtual, DeviceInfo, DeviceList};
use crate::bridge::{bridge, BridgeConfig, CaptureSide, PlaybackSide};
use crate::config::Settings;
use crate::engine::Stop;
use crate::shared::{Shared, Status};

/// Capturing what an output device plays is only possible on Windows
/// (WASAPI loopback). Elsewhere capture needs a real input device.
const OUTPUTS_CAN_BE_CAPTURED: bool = cfg!(windows);

/// With ALSA, one name ("default", "pipewire", ...) stands for both a
/// playback and an unrelated capture endpoint. Everywhere else, the same id
/// on both sides means the sound would be fed back into itself.
const SAME_ID_MEANS_FEEDBACK: bool = !cfg!(target_os = "linux");

/// What to tell someone who has nothing set up to capture from yet.
const NO_SOURCE_HELP: &str = if cfg!(windows) {
    "no virtual audio device found. Install VB-CABLE, make \"CABLE Input\" the default output \
     in the Windows sound settings and start again, or pick a spare output to capture under \
     Devices and routing"
} else if cfg!(target_os = "macos") {
    "no virtual audio device found. Install BlackHole, make it the system output and start \
     again, or pick the device to capture under Devices and routing"
} else {
    "pick the device to capture (a monitor source) under Devices and routing"
};

const STREAM_TIMEOUT: Option<Duration> = Some(Duration::from_secs(5));

fn name_of(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| device.to_string())
}

fn id_of(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

/// All devices of the default host, as `(device, id, name)`.
fn all_devices(host: &cpal::Host) -> anyhow::Result<Vec<(cpal::Device, String, String)>> {
    Ok(host
        .devices()
        .context("listing audio devices")?
        .filter_map(|d| {
            let id = id_of(&d)?;
            let name = name_of(&d);
            Some((d, id, name))
        })
        .collect())
}

pub fn list_devices() -> anyhow::Result<DeviceList> {
    let host = cpal::default_host();
    let default_out = host.default_output_device().and_then(|d| id_of(&d));
    let default_in = host.default_input_device().and_then(|d| id_of(&d));
    let mut list = DeviceList::default();
    for (device, id, name) in all_devices(&host)? {
        if device.supports_output() {
            list.outputs.push(DeviceInfo {
                id: id.clone(),
                name: name.clone(),
                is_default: default_out.as_deref() == Some(&id),
            });
            if OUTPUTS_CAN_BE_CAPTURED {
                list.captures.push(DeviceInfo {
                    id: id.clone(),
                    name: format!("{name} (what it plays)"),
                    is_default: default_out.as_deref() == Some(&id),
                });
            }
        }
        if device.supports_input() {
            list.captures.push(DeviceInfo {
                id: id.clone(),
                name,
                is_default: default_in.as_deref() == Some(&id),
            });
        }
    }
    Ok(list)
}

struct Chosen {
    capture: cpal::Device,
    capture_id: String,
    capture_name: String,
    output: cpal::Device,
    output_id: String,
    output_name: String,
}

/// Works out which two devices to use from the settings and what exists.
fn choose(host: &cpal::Host, settings: &Settings) -> anyhow::Result<Chosen> {
    let devices = all_devices(host)?;
    let find = |wanted: &str| devices.iter().find(|(_, id, _)| id == wanted);
    let default_out = host.default_output_device().and_then(|d| id_of(&d));
    let can_capture = |d: &cpal::Device| d.supports_input() || (OUTPUTS_CAN_BE_CAPTURED && d.supports_output());

    let capture = match &settings.capture_device {
        Some(id) => find(id).ok_or_else(|| anyhow!("the capture device is not connected"))?,
        None => {
            // Only ever pick a virtual device by ourselves: that is where
            // system audio is sent on purpose. Guessing anything else (the
            // default input is usually a microphone) could send a live
            // microphone to the speakers.
            //
            // When the default output is a virtual cable, its recording end
            // is the place to listen: the device of the same driver, named
            // alike after the bracket ("CABLE Output (VB-Audio Virtual
            // Cable)" for "CABLE Input (VB-Audio Virtual Cable)"). Capturing
            // the playback end in loopback comes second; on the one Windows
            // machine this was measured on, that gave silence.
            let default_virtual_out = default_out
                .as_deref()
                .and_then(find)
                .filter(|(_, _, name)| looks_virtual(name));
            let recording_end = default_virtual_out.and_then(|(_, _, out_name)| {
                let driver = out_name.rfind('(').map(|at| &out_name[at..])?;
                devices
                    .iter()
                    .find(|(d, _, name)| d.supports_input() && looks_virtual(name) && name.ends_with(driver))
            });
            recording_end
                .or_else(|| default_virtual_out.filter(|(d, _, _)| OUTPUTS_CAN_BE_CAPTURED && can_capture(d)))
                .or_else(|| {
                    devices
                        .iter()
                        .find(|(d, _, name)| d.supports_input() && looks_virtual(name))
                })
                .or_else(|| {
                    devices
                        .iter()
                        .find(|(d, _, name)| can_capture(d) && looks_virtual(name))
                })
                .ok_or_else(|| anyhow!(NO_SOURCE_HELP))?
        }
    };
    if !can_capture(&capture.0) {
        bail!("\"{}\" cannot be captured from", capture.2);
    }

    // The end-to-end test measures the route's delay from the echoes of a
    // deliberate loop; nobody else should want one.
    let loop_wanted = std::env::var_os("SOUNDS_GOOD_ALLOW_FEEDBACK").is_some();
    let feeds_back = |id: &String| SAME_ID_MEANS_FEEDBACK && !loop_wanted && *id == capture.1;
    let output = match &settings.output_device {
        Some(id) => find(id).ok_or_else(|| anyhow!("the output device is not connected"))?,
        None => {
            // The system default, unless that is where we capture from (the
            // usual set-up on Windows); then the first real output.
            let default = default_out
                .as_deref()
                .and_then(find)
                .filter(|(d, id, name)| d.supports_output() && !feeds_back(id) && !looks_virtual(name));
            default
                .or_else(|| {
                    devices
                        .iter()
                        .find(|(d, id, name)| d.supports_output() && !feeds_back(id) && !looks_virtual(name))
                })
                .ok_or_else(|| anyhow!("choose the speakers or headphones to play on"))?
        }
    };
    if !output.0.supports_output() {
        bail!("\"{}\" cannot play audio", output.2);
    }
    if feeds_back(&output.1) {
        bail!(
            "capture and playback are both set to \"{}\"; that would feed the sound back into \
             itself. Send system audio to a different (virtual or unused) output and capture that",
            output.2
        );
    }
    Ok(Chosen {
        capture: capture.0.clone(),
        capture_id: capture.1.clone(),
        capture_name: capture.2.clone(),
        output: output.0.clone(),
        output_id: output.1.clone(),
        output_name: output.2.clone(),
    })
}

/// How often the system volume is looked at.
const VOLUME_POLL: Duration = Duration::from_millis(25);

/// How often it is worked out again whether the system volume acts before
/// the sound reaches us (the default output may change).
const UPSTREAM_CHECK: Duration = Duration::from_secs(2);

/// How often the apps that are playing are looked up, while a rule for
/// automatic presets asks about them.
const APPS_CHECK: Duration = Duration::from_secs(1);

/// How long after a volume change is seen the sound that carries it
/// arrives at the capture side. On Windows the measured path through a
/// virtual cable is about 60 ms inside the cable plus 10 ms of input buffer;
/// polling sees the change about half a poll late. A loopback device on
/// macOS adds next to nothing. Off by a little, the processor briefly sees a
/// small step in level; that is all.
const SOURCE_DELAY_MS: f32 = if cfg!(windows) { 55.0 } else { 0.0 };

/// Whether the system volume acts on the sound before we capture it: the
/// system plays into a device that we, directly or through its other end,
/// listen to, rather than into the device we play on.
fn volume_is_upstream(host: &cpal::Host, chosen: &Chosen) -> bool {
    if !super::volume::SUPPORTED {
        return false;
    }
    let Some(default) = host.default_output_device() else {
        return false;
    };
    let Some(id) = id_of(&default) else { return false };
    if id == chosen.output_id {
        // The volume keys act on what we play: nothing to account for.
        return false;
    }
    id == chosen.capture_id || looks_virtual(&name_of(&default))
}

/// Tells the processing about the system volume, if it acts before us.
fn publish_source_volume(shared: &Shared, upstream: bool) {
    shared.set_source_volume(if upstream {
        super::volume::default_output()
    } else {
        None
    });
}

fn stream_config(supported: &SupportedStreamConfig, buffer_frames: u32) -> StreamConfig {
    let mut config = supported.config();
    config.buffer_size = match (buffer_frames, supported.buffer_size()) {
        (0, _) => BufferSize::Default,
        (n, SupportedBufferSize::Range { min, max }) => BufferSize::Fixed(n.clamp(*min, *max)),
        (n, SupportedBufferSize::Unknown) => BufferSize::Fixed(n),
    };
    config
}

/// First error a stream reported, for the supervising loop.
#[derive(Default)]
struct Failure {
    flag: AtomicBool,
    message: Mutex<Option<String>>,
}

impl Failure {
    fn callback(self: &Arc<Self>, what: &'static str, shared: Arc<Shared>) -> impl FnMut(cpal::Error) + Send + 'static {
        let me = self.clone();
        move |err: cpal::Error| {
            match err.kind() {
                // The device itself glitched; nothing to restart.
                ErrorKind::Xrun => {
                    shared.dropouts.fetch_add(1, Relaxed);
                    return;
                }
                // The system refused real-time priority; audio still runs.
                ErrorKind::RealtimeDenied => {
                    log::warn!("{what}: no real-time priority ({err})");
                    return;
                }
                _ => {}
            }
            if let Ok(mut m) = me.message.lock() {
                m.get_or_insert_with(|| format!("{what} stopped: {err}"));
            }
            me.flag.store(true, Relaxed);
        }
    }
}

fn build_capture(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    mut side: CaptureSide,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> anyhow::Result<cpal::Stream> {
    macro_rules! input {
        ($t:ty, $conv:expr) => {
            device.build_input_stream(
                config,
                move |data: &[$t], _: &cpal::InputCallbackInfo| side.push(data, $conv),
                on_error,
                STREAM_TIMEOUT,
            )
        };
    }
    let stream = match format {
        SampleFormat::F32 => input!(f32, |s| s),
        SampleFormat::F64 => input!(f64, |s| s as f32),
        SampleFormat::I16 => input!(i16, |s| s as f32 / 32_768.0),
        SampleFormat::I32 => input!(i32, |s| s as f32 / 2_147_483_648.0),
        SampleFormat::I8 => input!(i8, |s| s as f32 / 128.0),
        SampleFormat::U8 => input!(u8, |s| (s as f32 - 128.0) / 128.0),
        SampleFormat::U16 => input!(u16, |s| (s as f32 - 32_768.0) / 32_768.0),
        SampleFormat::I24 => input!(cpal::I24, |s: cpal::I24| s.inner() as f32 / 8_388_608.0),
        other => bail!("capture device uses an unsupported sample format ({other})"),
    };
    stream.map_err(|e| anyhow!("{e}"))
}

fn build_playback(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    mut side: PlaybackSide,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> anyhow::Result<cpal::Stream> {
    // Integer formats are rendered into a float scratch buffer first. It is
    // sized generously up front; a device asking for even more gets the
    // block in several pieces rather than an allocation on the audio thread.
    let mut scratch = vec![0.0f32; 16_384 * config.channels as usize];
    macro_rules! output {
        ($t:ty, $conv:expr) => {
            device.build_output_stream(
                config,
                move |data: &mut [$t], _: &cpal::OutputCallbackInfo| {
                    for piece in data.chunks_mut(scratch.len()) {
                        let buf = &mut scratch[..piece.len()];
                        side.render(buf);
                        for (o, &s) in piece.iter_mut().zip(buf.iter()) {
                            *o = $conv(s.clamp(-1.0, 1.0));
                        }
                    }
                },
                on_error,
                STREAM_TIMEOUT,
            )
        };
    }
    let stream = match format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| side.render(data),
            on_error,
            STREAM_TIMEOUT,
        ),
        SampleFormat::F64 => output!(f64, |s: f32| s as f64),
        SampleFormat::I16 => output!(i16, |s: f32| (s * 32_767.0) as i16),
        SampleFormat::I32 => output!(i32, |s: f32| (s as f64 * 2_147_483_647.0) as i32),
        SampleFormat::I8 => output!(i8, |s: f32| (s * 127.0) as i8),
        SampleFormat::U8 => output!(u8, |s: f32| (s * 127.0 + 128.0) as u8),
        SampleFormat::U16 => output!(u16, |s: f32| (s * 32_767.0 + 32_768.0) as u16),
        other => bail!("output device uses an unsupported sample format ({other})"),
    };
    stream.map_err(|e| anyhow!("{e}"))
}

/// The cycle asked for when the settings leave it open: 256 frames at 44.1
/// and 48 kHz, in proportion above. Measured on Linux and macOS this halves
/// the delay of the route compared with what the devices choose themselves
/// (about 26-30 ms instead of 44-53 ms) without dropouts; on Windows the
/// system keeps its own 10 ms period whatever is asked.
fn automatic_frames(rate: u32) -> u32 {
    256 * (rate / 44_100).max(1)
}

struct Streams {
    capture: cpal::Stream,
    playback: cpal::Stream,
    in_rate: u32,
    in_channels: usize,
    out_rate: u32,
    out_channels: usize,
    failure: Arc<Failure>,
}

/// Opens both devices with `frames` per cycle (0: whatever they prefer) and
/// a fresh bridge between them.
fn open(chosen: &Chosen, settings: &Settings, frames: Option<u32>, shared: &Arc<Shared>) -> anyhow::Result<Streams> {
    // A device that is an output on our side is captured in loopback and
    // reports its format as an output format.
    let capture_supported = if chosen.capture.supports_input() {
        chosen.capture.default_input_config()
    } else {
        chosen.capture.default_output_config()
    }
    .map_err(|e| anyhow!("\"{}\": {e}", chosen.capture_name))?;
    let output_supported = chosen
        .output
        .default_output_config()
        .map_err(|e| anyhow!("\"{}\": {e}", chosen.output_name))?;

    let capture_config = stream_config(
        &capture_supported,
        frames.unwrap_or_else(|| automatic_frames(capture_supported.sample_rate())),
    );
    let output_config = stream_config(
        &output_supported,
        frames.unwrap_or_else(|| automatic_frames(output_supported.sample_rate())),
    );
    let in_channels = capture_config.channels as usize;
    let out_channels = output_config.channels as usize;
    if in_channels == 0 || in_channels > sounds_good_dsp::MAX_CHANNELS || out_channels == 0 {
        bail!("unsupported channel layout ({in_channels} in, {out_channels} out)");
    }

    let (capture_side, playback_side) = bridge(
        BridgeConfig {
            in_rate: capture_config.sample_rate,
            in_channels,
            out_rate: output_config.sample_rate,
            out_channels,
            safety_ms: settings.safety_ms,
            source_delay_ms: SOURCE_DELAY_MS,
        },
        shared.clone(),
    );

    let failure = Arc::new(Failure::default());
    let playback = build_playback(
        &chosen.output,
        output_config,
        output_supported.sample_format(),
        playback_side,
        failure.callback("playback", shared.clone()),
    )
    .with_context(|| format!("opening \"{}\" for playback", chosen.output_name))?;
    let capture = build_capture(
        &chosen.capture,
        capture_config,
        capture_supported.sample_format(),
        capture_side,
        failure.callback("capture", shared.clone()),
    )
    .with_context(|| format!("opening \"{}\" for capture", chosen.capture_name))?;
    Ok(Streams {
        capture,
        playback,
        in_rate: capture_config.sample_rate,
        in_channels,
        out_rate: output_config.sample_rate,
        out_channels,
        failure,
    })
}

pub fn run(settings: &Settings, shared: &Arc<Shared>, stop: &Arc<Stop>) -> anyhow::Result<()> {
    let host = cpal::default_host();
    let chosen = choose(&host, settings)?;

    // A cycle the user asked for is taken as it is. Left open, a short one
    // is tried first and the devices' own choice if they will not have it.
    let streams = match settings.buffer_frames {
        0 => open(&chosen, settings, None, shared).or_else(|refused| {
            log::info!("the devices did not take a short cycle ({refused:#}); using their own");
            open(&chosen, settings, Some(0), shared)
        })?,
        frames => open(&chosen, settings, Some(frames), shared)?,
    };
    let Streams {
        capture,
        playback,
        in_rate,
        in_channels,
        out_rate,
        out_channels,
        failure,
    } = streams;

    let mut upstream = volume_is_upstream(&host, &chosen);
    if upstream {
        log::info!("the system volume acts before capture; applying it after processing instead");
    }
    publish_source_volume(shared, upstream);

    playback.play().map_err(|e| anyhow!("starting playback: {e}"))?;
    capture.play().map_err(|e| anyhow!("starting capture: {e}"))?;

    log::info!(
        "routing \"{}\" ({} Hz, {in_channels} ch) -> \"{}\" ({} Hz, {out_channels} ch)",
        chosen.capture_name,
        in_rate,
        chosen.output_name,
        out_rate
    );
    shared.latency_exact.store(false, Relaxed);
    shared.set_status(Status::Running(format!(
        "Capturing {}, playing on {}",
        chosen.capture_name, chosen.output_name
    )));
    shared.set_output_name(&chosen.output_name);

    let mut checked = std::time::Instant::now();
    let mut apps_checked = checked;
    while !stop.wait(VOLUME_POLL) {
        if failure.flag.load(Relaxed) {
            let message = failure.message.lock().ok().and_then(|mut m| m.take());
            bail!(message.unwrap_or_else(|| "an audio device stopped".into()));
        }
        if apps_checked.elapsed() >= APPS_CHECK {
            apps_checked = std::time::Instant::now();
            if shared.apps_wanted.load(Relaxed) {
                shared.set_playing_apps(super::apps::playing());
            }
        }
        if checked.elapsed() >= UPSTREAM_CHECK {
            checked = std::time::Instant::now();
            let now = volume_is_upstream(&host, &chosen);
            if now != upstream {
                log::info!(
                    "the system volume now acts {} capture",
                    if now { "before" } else { "after" }
                );
                upstream = now;
            }
        }
        publish_source_volume(shared, upstream);
    }
    Ok(())
}
