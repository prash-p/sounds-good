#!/usr/bin/env python3
"""Exports the weights of the Silero voice activity detector for the dsp crate.

The speech detector in crates/dsp/src/speech/ is a port of Silero VAD
(https://github.com/snakers4/silero-vad, MIT licence) to plain Rust. This
script reads the published 16 kHz ONNX model and writes its weights as
little-endian f32, in the order and layout the Rust code expects:

    stft      258 x 256        Fourier basis (real rows, then imaginary)
    enc0..3   out x 3 x in     convolution kernels, tap-major, then bias
    lstm      512 x 128 (ih), 512 x 128 (hh), 512 (bias_ih + bias_hh)
    out       128, 1           output layer

With --fixture WAV it also writes a test fixture: the first seconds of the
recording at 16 kHz as i16, and the reference model's output for each 512
sample chunk, computed with onnxruntime exactly as Silero's own wrapper does.

Usage (needs numpy, onnx, onnxruntime, ffmpeg; the silero-vad wheel holds
the model):

    pip download --no-deps silero-vad==6.3 && unzip silero_vad-6.3-*.whl
    scripts/export-silero.py silero_vad/data/silero_vad_16k_op15.onnx \
        crates/dsp/src/speech/silero_vad_16k.bin \
        --fixture speech.mp3 crates/dsp/src/speech/fixture
"""

import argparse
import hashlib
import subprocess

import numpy as np
import onnx
from onnx import numpy_helper


def weights(model_path):
    m = onnx.load(model_path)
    w = {t.name: numpy_helper.to_array(t).astype(np.float32) for t in m.graph.initializer}
    parts = [w["model.stft.forward_basis_buffer"][:, 0, :]]
    for i in range(4):
        k = w[f"model.encoder.{i}.reparam_conv.weight"]  # out, in, taps
        parts.append(np.ascontiguousarray(k.transpose(0, 2, 1)))  # out, taps, in
        parts.append(w[f"model.encoder.{i}.reparam_conv.bias"])
    parts.append(w["model.decoder.rnn.weight_ih"])
    parts.append(w["model.decoder.rnn.weight_hh"])
    parts.append(w["model.decoder.rnn.bias_ih"] + w["model.decoder.rnn.bias_hh"])
    parts.append(w["model.decoder.decoder.2.weight"].reshape(128))
    parts.append(w["model.decoder.decoder.2.bias"].reshape(1))
    return np.concatenate([p.reshape(-1) for p in parts]).astype("<f4")


def reference(model_path, audio):
    import onnxruntime as ort

    opts = ort.SessionOptions()
    opts.intra_op_num_threads = 1
    opts.inter_op_num_threads = 1
    s = ort.InferenceSession(model_path, sess_options=opts, providers=["CPUExecutionProvider"])
    state = np.zeros((2, 1, 128), np.float32)
    context = np.zeros((1, 64), np.float32)
    out = []
    for i in range(0, len(audio) - 511, 512):
        x = np.concatenate([context, audio[None, i : i + 512]], axis=1).astype(np.float32)
        p, state = s.run(None, {"input": x, "state": state, "sr": np.array(16000, dtype=np.int64)})
        context = x[:, -64:]
        out.append(p[0, 0])
    return np.array(out, dtype="<f4")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("model")
    ap.add_argument("out")
    ap.add_argument("--fixture", nargs=2, metavar=("AUDIO", "PREFIX"))
    ap.add_argument("--start", type=float, default=30.0, help="fixture start, seconds")
    ap.add_argument("--seconds", type=float, default=4.0, help="fixture length")
    a = ap.parse_args()

    data = weights(a.model)
    data.tofile(a.out)
    print(f"{a.out}: {data.size} weights, sha256 {hashlib.sha256(data.tobytes()).hexdigest()}")
    print(f"model sha256 {hashlib.sha256(open(a.model, 'rb').read()).hexdigest()}")

    if a.fixture:
        src, prefix = a.fixture
        raw = subprocess.run(
            ["ffmpeg", "-v", "error", "-ss", str(a.start), "-t", str(a.seconds), "-i", src,
             "-f", "s16le", "-ac", "1", "-ar", "16000", "-"],
            capture_output=True, check=True).stdout
        pcm = np.frombuffer(raw, dtype="<i2")
        pcm.tofile(prefix + ".pcm")
        probs = reference(a.model, pcm.astype(np.float32) / 32768.0)
        probs.tofile(prefix + ".probs")
        print(f"{prefix}.pcm: {pcm.size} samples; {prefix}.probs: {probs.size} chunks,"
              f" speech in {np.mean(probs > 0.5):.0%}")


if __name__ == "__main__":
    main()
