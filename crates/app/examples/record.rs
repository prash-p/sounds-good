//! Test helper: records from an input device into a WAV file.
//!
//! Used by the end-to-end tests to capture what reaches a loopback device.
//!
//! On Windows the name may also be that of an output device, which is then
//! recorded in loopback: what it plays, without needing permission to use a
//! microphone.
//!
//! Usage: record DEVICE-NAME-PART SECONDS OUT.wav

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, wanted, seconds, out] = args.as_slice() else {
        bail!("usage: record DEVICE-NAME-PART SECONDS OUT.wav");
    };
    let seconds: f32 = seconds.parse().context("SECONDS")?;

    let host = cpal::default_host();
    let name_of = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
    let matching: Vec<cpal::Device> = host
        .devices()?
        .filter(|d| name_of(d).to_lowercase().contains(&wanted.to_lowercase()))
        .collect();
    let device = matching
        .iter()
        .find(|d| d.supports_input())
        .or_else(|| matching.first().filter(|_| cfg!(windows)))
        .ok_or_else(|| anyhow!("no input device matching \"{wanted}\""))?;
    let supported = if device.supports_input() {
        device.default_input_config()
    } else {
        device.default_output_config()
    }
    .map_err(|e| anyhow!("{e}"))?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        bail!("device does not deliver 32-bit float samples");
    }
    let config = supported.config();
    eprintln!(
        "recording \"{}\": {} Hz, {} channels, {seconds} s",
        name_of(device),
        config.sample_rate,
        config.channels
    );

    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink = samples.clone();
    let stream = device
        .build_input_stream(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| sink.lock().unwrap().extend_from_slice(data),
            |e| eprintln!("recording error: {e}"),
            Some(Duration::from_secs(5)),
        )
        .map_err(|e| anyhow!("{e}"))?;
    stream.play().map_err(|e| anyhow!("{e}"))?;
    std::thread::sleep(Duration::from_secs_f32(seconds));
    drop(stream);

    let samples = samples.lock().unwrap();
    let mut writer = hound::WavWriter::create(
        out,
        hound::WavSpec {
            channels: config.channels,
            sample_rate: config.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for &s in samples.iter() {
        writer.write_sample((s.clamp(-1.0, 1.0) * 32_767.0) as i16)?;
    }
    writer.finalize()?;
    eprintln!("wrote {} frames to {out}", samples.len() / config.channels as usize);
    Ok(())
}
