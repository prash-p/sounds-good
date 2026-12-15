//! Processes audio files instead of live audio.
//!
//! Useful to hear what a preset does to a known recording, and to measure
//! it: the report shows loudness and loudness range before and after.

use std::path::Path;

use anyhow::{bail, Context};
use sounds_good_dsp::loudness::{analyze, Report};
use sounds_good_dsp::{Params, Processor, MAX_CHANNELS};

/// Decoded audio file.
pub struct Audio {
    pub samples: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
    spec: hound::WavSpec,
}

pub fn read_wav(path: &Path) -> anyhow::Result<Audio> {
    let mut reader = hound::WavReader::open(path).with_context(|| format!("opening {}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    if channels == 0 || channels > MAX_CHANNELS {
        bail!("{}: unsupported channel count {channels}", path.display());
    }
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .with_context(|| format!("reading {}", path.display()))?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()
                .with_context(|| format!("reading {}", path.display()))?
        }
    };
    Ok(Audio {
        samples,
        channels,
        sample_rate: spec.sample_rate,
        spec,
    })
}

pub fn write_wav(path: &Path, audio: &Audio) -> anyhow::Result<()> {
    let mut writer =
        hound::WavWriter::create(path, audio.spec).with_context(|| format!("creating {}", path.display()))?;
    match audio.spec.sample_format {
        hound::SampleFormat::Float => {
            for &s in &audio.samples {
                writer.write_sample(s)?;
            }
        }
        hound::SampleFormat::Int => {
            let max = ((1i64 << (audio.spec.bits_per_sample - 1)) - 1) as f32;
            for &s in &audio.samples {
                writer.write_sample((s.clamp(-1.0, 1.0) * max).round() as i32)?;
            }
        }
    }
    writer
        .finalize()
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Runs the processor over a whole recording. The output is aligned with
/// the input (the look-ahead delay is removed) and has the same length.
/// Also returns the share of the time speech was heard.
pub fn process(audio: &Audio, params: &Params) -> (Vec<f32>, f64) {
    let mut processor = Processor::new(audio.sample_rate as f32, audio.channels);
    processor.set_params(params);
    let delay = processor.latency_frames() * audio.channels;
    let mut out = audio.samples.clone();
    out.resize(audio.samples.len() + delay, 0.0);
    let (mut blocks, mut speech) = (0usize, 0usize);
    for block in out.chunks_mut(512 * audio.channels) {
        processor.process(block);
        blocks += 1;
        speech += processor.meters().speech as usize;
    }
    out.drain(..delay);
    (out, speech as f64 / blocks.max(1) as f64)
}

pub struct Outcome {
    pub before: Report,
    pub after: Report,
    pub seconds: f64,
    /// How many times faster than real time the processing ran.
    pub speed: f64,
    /// Share of the time someone was speaking, 0–1.
    pub speech_share: f64,
}

pub fn process_file(input: &Path, output: &Path, params: &Params) -> anyhow::Result<Outcome> {
    let mut audio = read_wav(input)?;
    let before = analyze(&audio.samples, audio.channels, audio.sample_rate as f32);
    let started = std::time::Instant::now();
    let (processed, speech_share) = process(&audio, params);
    let elapsed = started.elapsed().as_secs_f64();
    let after = analyze(&processed, audio.channels, audio.sample_rate as f32);
    let seconds = audio.samples.len() as f64 / audio.channels as f64 / audio.sample_rate as f64;
    audio.samples = processed;
    write_wav(output, &audio)?;
    Ok(Outcome {
        before,
        after,
        seconds,
        speed: seconds / elapsed.max(1e-9),
        speech_share,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("sounds-good-offline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn two_level_tone(spec: hound::WavSpec) -> Audio {
        let rate = spec.sample_rate as f32;
        let mut samples = Vec::new();
        for (amp, seconds) in [(0.05f32, 8.0f32), (0.4, 8.0), (0.05, 8.0), (0.4, 8.0)] {
            for n in 0..(rate * seconds) as usize {
                let v = amp * (2.0 * std::f32::consts::PI * 440.0 * n as f32 / rate).sin();
                for _ in 0..spec.channels {
                    samples.push(v);
                }
            }
        }
        Audio {
            samples,
            channels: spec.channels as usize,
            sample_rate: spec.sample_rate,
            spec,
        }
    }

    #[test]
    fn file_round_trip_levels_the_programme() {
        for (bits, format) in [
            (16, hound::SampleFormat::Int),
            (24, hound::SampleFormat::Int),
            (32, hound::SampleFormat::Float),
        ] {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: bits,
                sample_format: format,
            };
            let input = temp(&format!("in-{bits}.wav"));
            let output = temp(&format!("out-{bits}.wav"));
            let audio = two_level_tone(spec);
            write_wav(&input, &audio).unwrap();

            let outcome = process_file(&input, &output, &Params::default()).unwrap();
            assert!(outcome.before.range_lu > 15.0, "{}", outcome.before.range_lu);
            assert!(
                outcome.after.range_lu < outcome.before.range_lu / 2.0,
                "{}",
                outcome.after.range_lu
            );
            assert!((outcome.seconds - 32.0).abs() < 0.01);

            let written = read_wav(&output).unwrap();
            assert_eq!(written.samples.len(), audio.samples.len());
            assert_eq!(written.sample_rate, 44_100);
            let peak = written.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak <= 0.8913, "peak {peak}");
        }
        std::fs::remove_dir_all(temp("x").parent().unwrap()).unwrap();
    }

    #[test]
    fn output_is_time_aligned_with_input() {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut samples = vec![0.0f32; 4800];
        samples[1000] = 0.01;
        let audio = Audio {
            samples,
            channels: 1,
            sample_rate: 48_000,
            spec,
        };
        let (out, speech) = process(&audio, &Params::default());
        assert_eq!(speech, 0.0);
        assert_eq!(out.len(), 4800);
        let loudest = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        assert_eq!(loudest, 1000);
    }

    #[test]
    fn missing_file_is_reported() {
        let err = read_wav(Path::new("/nonexistent/file.wav")).err().unwrap();
        assert!(format!("{err:#}").contains("/nonexistent/file.wav"));
    }
}
