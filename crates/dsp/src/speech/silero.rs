//! The Silero voice activity detector, in plain Rust.
//!
//! Silero VAD (<https://github.com/snakers4/silero-vad>, MIT licence, see
//! `LICENSE-silero-vad.txt` next to this file) is a small neural network
//! that tells speech from everything else: music, noise, effects. It is
//! robust to level, which matters here because dialogue in films is often
//! quiet. This is a port of its 16 kHz model, version 6.3. The weights in
//! `silero_vad_16k.bin` come from the published ONNX file, exported by
//! `scripts/export-silero.py`, which also documents their layout.
//!
//! The network takes 512 new samples (32 ms) at a time, with the 64 samples
//! before them as context, and keeps a recurrent state from chunk to chunk:
//!
//! 1. a short-time Fourier transform: four 256-sample frames, 129 bins;
//! 2. four 1-D convolutions with ReLU, which reduce the four frames to one
//!    vector of 128 features;
//! 3. an LSTM cell with 128 units;
//! 4. one output unit: the probability that the chunk contains speech.
//!
//! About 0.7 million multiply-adds per chunk, nothing allocated.

use std::sync::OnceLock;

/// New samples per run of the network, at 16 kHz.
pub(crate) const CHUNK: usize = 512;
/// Samples of the previous chunk the network sees again.
const CONTEXT: usize = 64;
/// Reflected samples appended to the end of the input.
const PAD: usize = 64;
const INPUT: usize = CONTEXT + CHUNK + PAD;
const FILTER: usize = 256;
const HOP: usize = 128;
const FRAMES: usize = (INPUT - FILTER) / HOP + 1;
const BINS: usize = FILTER / 2 + 1;
const HIDDEN: usize = 128;
const GATES: usize = 4 * HIDDEN;
const TAPS: usize = 3;

/// Encoder layers: (input channels, output channels, stride).
const ENCODER: [(usize, usize, usize); 4] = [(BINS, 128, 1), (128, 64, 2), (64, 64, 2), (64, HIDDEN, 1)];

const WEIGHT_COUNT: usize = 2 * BINS * FILTER
    + (128 * TAPS * BINS + 128)
    + (64 * TAPS * 128 + 64)
    + (64 * TAPS * 64 + 64)
    + (HIDDEN * TAPS * 64 + HIDDEN)
    + 2 * GATES * HIDDEN
    + GATES
    + HIDDEN
    + 1;

static BYTES: &[u8; WEIGHT_COUNT * 4] = include_bytes!("silero_vad_16k.bin");

struct Conv {
    inputs: usize,
    outputs: usize,
    stride: usize,
    /// `outputs x TAPS x inputs`.
    weight: Vec<f32>,
    bias: Vec<f32>,
}

struct Weights {
    /// Rows 0..129 give the real part of each bin, rows 129..258 the
    /// imaginary part; each row has `FILTER` taps.
    stft: Vec<f32>,
    encoder: [Conv; 4],
    /// `GATES x HIDDEN` each; gate order input, forget, cell, output.
    w_ih: Vec<f32>,
    w_hh: Vec<f32>,
    bias: Vec<f32>,
    out_w: Vec<f32>,
    out_b: f32,
}

fn weights() -> &'static Weights {
    static WEIGHTS: OnceLock<Weights> = OnceLock::new();
    WEIGHTS.get_or_init(|| {
        let mut values = BYTES
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let mut take = |n: usize| -> Vec<f32> { values.by_ref().take(n).collect() };
        let stft = take(2 * BINS * FILTER);
        let encoder = ENCODER.map(|(inputs, outputs, stride)| Conv {
            inputs,
            outputs,
            stride,
            weight: take(outputs * TAPS * inputs),
            bias: take(outputs),
        });
        let w = Weights {
            stft,
            encoder,
            w_ih: take(GATES * HIDDEN),
            w_hh: take(GATES * HIDDEN),
            bias: take(GATES),
            out_w: take(HIDDEN),
            out_b: take(1)[0],
        };
        debug_assert!(values.next().is_none());
        w
    })
}

/// Dot product, written so that the compiler can use vector instructions
/// (eight independent sums instead of one long chain).
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut acc = [0.0f32; 8];
    let mut ca = a.chunks_exact(8);
    let mut cb = b.chunks_exact(8);
    for (x, y) in ca.by_ref().zip(cb.by_ref()) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    let mut sum = (acc[0] + acc[4]) + (acc[1] + acc[5]) + (acc[2] + acc[6]) + (acc[3] + acc[7]);
    for (x, y) in ca.remainder().iter().zip(cb.remainder()) {
        sum += x * y;
    }
    sum
}

#[inline]
fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// One convolution layer with ReLU: kernel 3, padding 1. Activations are
/// stored time-major (`[time][channel]`). Returns the output length.
fn conv(layer: &Conv, x: &[f32], len: usize, y: &mut [f32]) -> usize {
    let out_len = (len + 2 - TAPS) / layer.stride + 1;
    for t in 0..out_len {
        for o in 0..layer.outputs {
            let mut acc = layer.bias[o];
            for k in 0..TAPS {
                // Input position of this tap; the padding is zeros.
                let Some(pos) = (t * layer.stride + k).checked_sub(1) else {
                    continue;
                };
                if pos >= len {
                    continue;
                }
                let w = &layer.weight[(o * TAPS + k) * layer.inputs..][..layer.inputs];
                acc += dot(w, &x[pos * layer.inputs..][..layer.inputs]);
            }
            y[t * layer.outputs + o] = acc.max(0.0);
        }
    }
    out_len
}

/// The network and its state.
pub(crate) struct Silero {
    w: &'static Weights,
    input: Vec<f32>,
    /// Two buffers the layers write into in turn.
    a: Vec<f32>,
    b: Vec<f32>,
    h: Vec<f32>,
    c: Vec<f32>,
    gates: Vec<f32>,
}

impl Silero {
    pub fn new() -> Self {
        let largest = FRAMES * BINS.max(128);
        Self {
            w: weights(),
            input: vec![0.0; INPUT],
            a: vec![0.0; largest],
            b: vec![0.0; largest],
            h: vec![0.0; HIDDEN],
            c: vec![0.0; HIDDEN],
            gates: vec![0.0; GATES],
        }
    }

    /// Forgets the context and the recurrent state.
    pub fn reset(&mut self) {
        self.input.fill(0.0);
        self.h.fill(0.0);
        self.c.fill(0.0);
    }

    /// Runs the network on the next 32 ms of 16 kHz audio; returns the
    /// probability that it contains speech.
    pub fn run(&mut self, chunk: &[f32; CHUNK]) -> f32 {
        let w = self.w;

        // The last CONTEXT samples of the previous input come first, then
        // the new chunk, then the chunk's end mirrored.
        self.input.copy_within(CHUNK..CHUNK + CONTEXT, 0);
        self.input[CONTEXT..CONTEXT + CHUNK].copy_from_slice(chunk);
        let end = CONTEXT + CHUNK;
        for j in 0..PAD {
            self.input[end + j] = self.input[end - 2 - j];
        }

        // Magnitude spectrum of each frame.
        for t in 0..FRAMES {
            let frame = &self.input[t * HOP..t * HOP + FILTER];
            for k in 0..BINS {
                let re = dot(&w.stft[k * FILTER..(k + 1) * FILTER], frame);
                let im = dot(&w.stft[(BINS + k) * FILTER..(BINS + k + 1) * FILTER], frame);
                self.a[t * BINS + k] = (re * re + im * im).sqrt();
            }
        }

        let mut len = FRAMES;
        let [e0, e1, e2, e3] = &w.encoder;
        len = conv(e0, &self.a, len, &mut self.b);
        len = conv(e1, &self.b, len, &mut self.a);
        len = conv(e2, &self.a, len, &mut self.b);
        conv(e3, &self.b, len, &mut self.a);
        // The first (and only) time step is the LSTM's input.
        let x = &self.a[..HIDDEN];

        for g in 0..GATES {
            self.gates[g] = w.bias[g]
                + dot(&w.w_ih[g * HIDDEN..(g + 1) * HIDDEN], x)
                + dot(&w.w_hh[g * HIDDEN..(g + 1) * HIDDEN], &self.h);
        }
        for u in 0..HIDDEN {
            let i = sigmoid(self.gates[u]);
            let f = sigmoid(self.gates[HIDDEN + u]);
            let g = self.gates[2 * HIDDEN + u].tanh();
            let o = sigmoid(self.gates[3 * HIDDEN + u]);
            self.c[u] = f * self.c[u] + i * g;
            self.h[u] = o * self.c[u].tanh();
        }
        // Keep the state finite whatever the input was.
        if !self.c.iter().all(|v| v.is_finite()) {
            self.reset();
        }

        let mut out = w.out_b;
        for (wo, h) in w.out_w.iter().zip(&self.h) {
            out += wo * h.max(0.0);
        }
        sigmoid(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 4 s of a public-domain LibriVox reading at 16 kHz, and what the
    /// original model (onnxruntime) says about each 512-sample chunk.
    fn fixture() -> (Vec<f32>, Vec<f32>) {
        let pcm = include_bytes!("fixture.pcm")
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        let probs = include_bytes!("fixture.probs")
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        (pcm, probs)
    }

    #[test]
    fn matches_the_original_model() {
        let (pcm, reference) = fixture();
        let mut m = Silero::new();
        let mut worst = 0.0f32;
        for (chunk, want) in pcm.chunks_exact(CHUNK).zip(&reference) {
            let got = m.run(chunk.try_into().unwrap());
            worst = worst.max((got - want).abs());
        }
        assert_eq!(pcm.len() / CHUNK, reference.len());
        assert!(worst < 1e-3, "differs from the original by up to {worst}");
        // The fixture has both speech and pauses.
        assert!(reference.iter().any(|&p| p > 0.9) && reference.iter().any(|&p| p < 0.1));
    }

    #[test]
    fn reset_forgets_everything() {
        let (pcm, _) = fixture();
        let mut m = Silero::new();
        let first: Vec<f32> = pcm
            .chunks_exact(CHUNK)
            .take(10)
            .map(|c| m.run(c.try_into().unwrap()))
            .collect();
        m.reset();
        let again: Vec<f32> = pcm
            .chunks_exact(CHUNK)
            .take(10)
            .map(|c| m.run(c.try_into().unwrap()))
            .collect();
        assert_eq!(first, again);
    }

    #[test]
    fn bad_input_does_not_stick() {
        let mut m = Silero::new();
        let p = m.run(&[f32::INFINITY; CHUNK]);
        assert!((0.0..=1.0).contains(&p), "{p}");
        for _ in 0..8 {
            let p = m.run(&[0.01; CHUNK]);
            assert!((0.0..=1.0).contains(&p), "{p}");
        }
    }
}

#[cfg(test)]
mod speed {
    use super::*;

    /// `cargo test --release -p sounds-good-dsp -- --ignored --nocapture network_speed`
    #[test]
    #[ignore = "timing; run by hand in release builds"]
    fn network_speed() {
        let mut m = Silero::new();
        let chunk = [0.01f32; CHUNK];
        let runs = 2000;
        let start = std::time::Instant::now();
        let mut sum = 0.0;
        for _ in 0..runs {
            sum += m.run(&chunk);
        }
        let each = start.elapsed().as_secs_f64() / runs as f64;
        println!(
            "{:.1} µs per 32 ms chunk ({:.2} % of one core), {sum}",
            each * 1e6,
            each / 0.032 * 100.0
        );
    }
}
