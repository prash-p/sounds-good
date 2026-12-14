//! Test helper: plays a 16-bit WAV file on the default output device with a
//! chosen IO buffer size, the way a low-latency application would.
//!
//! Usage: play FILE.wav BUFFER-FRAMES

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, file, buffer] = args.as_slice() else {
        bail!("usage: play FILE.wav BUFFER-FRAMES");
    };
    let buffer: u32 = buffer.parse().context("BUFFER-FRAMES")?;

    let mut reader = hound::WavReader::open(file)?;
    let spec = reader.spec();
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| s.map(|v| v as f32 / 32_768.0))
        .collect::<Result<_, _>>()?;

    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow!("no output device"))?;
    let supported = device.default_output_config().map_err(|e| anyhow!("{e}"))?;
    if supported.sample_format() != cpal::SampleFormat::F32
        || supported.sample_rate() != spec.sample_rate
        || supported.channels() != spec.channels
    {
        bail!("the device does not take the file's format as 32-bit float");
    }
    let mut config = supported.config();
    config.buffer_size = cpal::BufferSize::Fixed(buffer);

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
    eprintln!("playing {file} with {buffer} frames per cycle");
    while !finished.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
