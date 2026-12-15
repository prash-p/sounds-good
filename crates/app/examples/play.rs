//! Test helper: plays a 16-bit WAV file on the default output device with a
//! chosen IO buffer size, the way a low-latency application would.
//!
//! Usage: play SOUND BUFFER-FRAMES   (0 frames: the device's default)
//!
//! SOUND is a WAV file at the device's rate and channel count, or
//! `clicks:PERIOD-MS:SECONDS` (a 5 ms burst of 1 kHz every period), or
//! `tone:HZ:DBFS:SECONDS` (a sine wave whose peaks are at DBFS).

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, source, buffer] = args.as_slice() else {
        bail!("usage: play FILE.wav|clicks:PERIOD-MS:SECONDS|tone:HZ:DBFS:SECONDS BUFFER-FRAMES");
    };
    let buffer: u32 = buffer.parse().context("BUFFER-FRAMES")?;

    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow!("no output device"))?;
    let supported = device.default_output_config().map_err(|e| anyhow!("{e}"))?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        bail!("the device does not take 32-bit float samples");
    }
    let rate = supported.sample_rate();
    let channels = supported.channels() as usize;

    let samples: Vec<f32> = if let Some(spec) = source.strip_prefix("clicks:") {
        // A 5 ms burst of 1 kHz at the start of every period, at whatever
        // rate and width the device runs.
        let (period_ms, seconds) = spec.split_once(':').context("clicks:PERIOD-MS:SECONDS")?;
        let period = rate as usize * period_ms.parse::<usize>()? / 1000;
        let frames = rate as usize * seconds.parse::<usize>()?;
        (0..frames)
            .flat_map(|i| {
                let t = i % period;
                let v = if t < rate as usize / 200 {
                    0.5 * (std::f32::consts::TAU * 1000.0 * t as f32 / rate as f32).sin()
                } else {
                    0.0
                };
                std::iter::repeat_n(v, channels)
            })
            .collect()
    } else if let Some(spec) = source.strip_prefix("tone:") {
        let parts: Vec<&str> = spec.split(':').collect();
        let [hz, dbfs, seconds] = parts.as_slice() else {
            bail!("tone:HZ:DBFS:SECONDS");
        };
        let (hz, dbfs, seconds): (f32, f32, f32) = (hz.parse()?, dbfs.parse()?, seconds.parse()?);
        let amplitude = 10f32.powf(dbfs / 20.0);
        let frames = (rate as f32 * seconds) as usize;
        (0..frames)
            .flat_map(|i| {
                let v = amplitude * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin();
                std::iter::repeat_n(v, channels)
            })
            .collect()
    } else {
        let mut reader = hound::WavReader::open(source)?;
        let spec = reader.spec();
        if spec.sample_rate != rate || spec.channels as usize != channels {
            bail!("the device does not run at the file's rate and channel count");
        }
        reader
            .samples::<i16>()
            .map(|s| s.map(|v| v as f32 / 32_768.0))
            .collect::<Result<_, _>>()?
    };

    let mut config = supported.config();
    if buffer > 0 {
        config.buffer_size = cpal::BufferSize::Fixed(buffer);
    }

    // Twice the length of the sound is ample; a device that never asks for
    // any must not keep a test waiting for ever.
    let length = Duration::from_secs_f64(samples.len() as f64 / channels as f64 / rate as f64);
    let deadline = std::time::Instant::now() + length * 2 + Duration::from_secs(5);
    let finished = Arc::new(AtomicBool::new(false));
    let done = finished.clone();
    let mut position = 0;
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for out in data.iter_mut() {
                    *out = samples.get(position).copied().unwrap_or(0.0);
                    position += 1;
                }
                if position >= samples.len() {
                    done.store(true, Relaxed);
                }
            },
            |e| eprintln!("playback error: {e}"),
            Some(Duration::from_secs(5)),
        )
        .map_err(|e| anyhow!("{e}"))?;
    stream.play().map_err(|e| anyhow!("{e}"))?;
    eprintln!("playing {source} at {rate} Hz, {channels} channels, {buffer} frames per cycle");
    while !finished.load(Relaxed) {
        if std::time::Instant::now() > deadline {
            bail!("the device did not take the sound in time");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
