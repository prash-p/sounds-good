//! Test helper: measures what a loopback device (a virtual cable) and the
//! audio system cost by themselves, before any program in the middle adds
//! its own share. Clicks are played on the default output and picked up from
//! the named input in the same process, and the audio system's own
//! timestamps tell
//!
//! * how far ahead of the device the played sound has to be written,
//! * how long the sound takes from the moment it is played until it is
//!   captured at the other end,
//! * how long after capture it is handed to the program.
//!
//! A program that passes sound from the input to an output cannot be faster
//! than the sum of the three.
//!
//! Usage: transit RECORD-FROM-NAME-PART

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

#[derive(Default)]
struct Log {
    /// When each click is played, in nanoseconds of the stream clock.
    played: Vec<u128>,
    /// When each click was captured.
    captured: Vec<u128>,
    /// How far ahead of its playing time each output block was asked for.
    ahead: Vec<u128>,
    /// How long after its capture time each input block was delivered.
    behind: Vec<u128>,
}

fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(|a, b| a.total_cmp(b));
    values.get(values.len() / 2).copied()
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, wanted] = args.as_slice() else {
        bail!("usage: transit RECORD-FROM-NAME-PART");
    };
    let host = cpal::default_host();
    let name_of = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
    let output = host
        .default_output_device()
        .ok_or_else(|| anyhow!("no output device"))?;
    let input = host
        .devices()?
        .find(|d| d.supports_input() && name_of(d).to_lowercase().contains(&wanted.to_lowercase()))
        .ok_or_else(|| anyhow!("no input device matching \"{wanted}\""))?;
    let out_supported = output.default_output_config().map_err(|e| anyhow!("{e}"))?;
    let in_supported = input.default_input_config().map_err(|e| anyhow!("{e}"))?;
    if out_supported.sample_format() != cpal::SampleFormat::F32
        || in_supported.sample_format() != cpal::SampleFormat::F32
    {
        bail!("both devices must use 32-bit float samples");
    }
    let out_config = out_supported.config();
    let in_config = in_supported.config();
    let (out_rate, out_channels) = (out_config.sample_rate as u128, out_config.channels as usize);
    let (in_rate, in_channels) = (in_config.sample_rate as u128, in_config.channels as usize);
    eprintln!(
        "playing on \"{}\" ({out_rate} Hz), listening on \"{}\" ({in_rate} Hz)",
        name_of(&output),
        name_of(&input)
    );

    let log = Arc::new(Mutex::new(Log::default()));
    let period = out_rate as usize / 2;
    let burst = out_rate as usize / 200;
    let mut frame = 0usize;
    let out_log = log.clone();
    let playback = output
        .build_output_stream(
            out_config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                let stamp = info.timestamp();
                let mut log = out_log.lock().unwrap();
                log.ahead
                    .push(stamp.playback.as_nanos().saturating_sub(stamp.callback.as_nanos()));
                for (i, out) in data.chunks_exact_mut(out_channels).enumerate() {
                    let t = frame % period;
                    // Nothing in the first second: let both streams settle.
                    let on = frame >= out_rate as usize && t < burst;
                    if on && t == 0 {
                        log.played
                            .push(stamp.playback.as_nanos() + i as u128 * 1_000_000_000 / out_rate);
                    }
                    out.fill(if on {
                        0.5 * (std::f32::consts::TAU * 1000.0 * t as f32 / out_rate as f32).sin()
                    } else {
                        0.0
                    });
                    frame += 1;
                }
            },
            |e| eprintln!("playback error: {e}"),
            Some(Duration::from_secs(5)),
        )
        .map_err(|e| anyhow!("{e}"))?;

    let in_log = log.clone();
    let mut quiet_until = 0u128;
    let capture = input
        .build_input_stream(
            in_config,
            move |data: &[f32], info: &cpal::InputCallbackInfo| {
                let stamp = info.timestamp();
                let start = stamp.capture.as_nanos();
                let mut log = in_log.lock().unwrap();
                log.behind.push(stamp.callback.as_nanos().saturating_sub(start));
                for (i, frame) in data.chunks_exact(in_channels).enumerate() {
                    let at = start + i as u128 * 1_000_000_000 / in_rate;
                    if frame[0].abs() > 0.05 && at >= quiet_until {
                        log.captured.push(at);
                        quiet_until = at + 250_000_000;
                    }
                }
            },
            |e| eprintln!("capture error: {e}"),
            Some(Duration::from_secs(5)),
        )
        .map_err(|e| anyhow!("{e}"))?;

    capture.play().map_err(|e| anyhow!("{e}"))?;
    playback.play().map_err(|e| anyhow!("{e}"))?;
    std::thread::sleep(Duration::from_secs(6));
    drop(playback);
    drop(capture);

    let log = log.lock().unwrap();
    let ms = |nanos: &[u128]| nanos.iter().map(|&n| n as f64 / 1e6).collect::<Vec<f64>>();
    let mut transit: Vec<f64> = log
        .captured
        .iter()
        .filter_map(|&c| {
            // The click played nearest to it. A negative result means the
            // two streams' clocks cannot be compared on this system.
            let p = log.played.iter().min_by_key(|&&p| p.abs_diff(c))?;
            Some((c as f64 - *p as f64) / 1e6)
        })
        .collect();
    let ahead = median(&mut ms(&log.ahead));
    let behind = median(&mut ms(&log.behind));
    println!("clicks played {}, captured {}", log.played.len(), log.captured.len());
    let (Some(ahead), Some(behind)) = (ahead, behind) else {
        bail!("the streams did not run");
    };
    println!("written ahead of being played:  {ahead:6.1} ms");
    match median(&mut transit) {
        Some(mid) => {
            println!(
                "from played to captured:        {mid:6.1} ms  ({:.1} to {:.1})",
                transit[0],
                transit[transit.len() - 1]
            );
            println!("handed over after capture:      {behind:6.1} ms");
            println!("TRANSIT without anything in between: {:.1} ms", ahead + mid + behind);
        }
        None => println!("no click came back"),
    }
    Ok(())
}
