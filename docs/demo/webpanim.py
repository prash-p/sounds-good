"""Animated WebP from PNG frames, with a bounded error.

img2webp stores most frames as the parts that changed since the previous
frame, and lets each pixel that changes by only a little keep its old value.
During a fade every pixel changes by a little each frame, so the old values
pile up: when the fade ends, parts of the image are visibly off, and stay off
for as long as nothing else changes there.

This encoder compares each frame with what a viewer actually sees at that point
(the frames so far, as decoded) rather than with the previous frame, so the
error can never pile up beyond a set amount. Each frame stores the 16x16 blocks
that changed, or that have drifted, inside a rectangle with the rest left
transparent; a frame where most blocks changed is stored whole. Frames that
change nothing lengthen the frame before them.

Under the transparent blocks next to stored ones go the frame's real pixels,
so that the codec's filters do not smear made-up colours into the stored
blocks' edges; further away, each block's average colour, which costs nothing.
"""

import io
import struct
import sys

import numpy as np
from PIL import Image

BLOCK = 16
# A block is stored again if a pixel differs from the previous frame by more than CHANGED, or
# if on average it differs from what is shown by more than DRIFT_FLAT (a flat block: a step of a
# level or two shows there, on a dark background most of all) up to DRIFT (a busy block).
CHANGED = 2
DRIFT_FLAT, DRIFT = 1.0, 12.0
WHOLE = 0.55  # store the whole frame when this share of the blocks changed


def _chunks(data):
    """The chunks of a RIFF WebP file, as (fourcc, payload)."""
    assert data[:4] == b'RIFF' and data[8:12] == b'WEBP'
    out, i = [], 12
    while i < len(data):
        fourcc, size = data[i:i + 4], struct.unpack('<I', data[i + 4:i + 8])[0]
        out.append((fourcc, data[i + 8:i + 8 + size]))
        i += 8 + size + (size & 1)
    return out


def _chunk(fourcc, payload):
    return fourcc + struct.pack('<I', len(payload)) + payload + (b'\0' if len(payload) & 1 else b'')


def _u24(v):
    return struct.pack('<I', v)[:3]


def _encode(img, quality, method):
    buf = io.BytesIO()
    img.save(buf, 'WEBP', quality=quality, method=method, alpha_quality=100, exact=True)
    data = buf.getvalue()
    decoded = np.asarray(Image.open(io.BytesIO(data)).convert('RGBA'))
    return [(f, p) for f, p in _chunks(data) if f in (b'ALPH', b'VP8 ', b'VP8L')], decoded


def _blocks(a):
    """(h, w) -> (h/B, B, w/B, B), the edges repeated up to whole blocks."""
    h, w = a.shape[:2]
    a = np.pad(a, ((0, -h % BLOCK), (0, -w % BLOCK)), mode='edge')
    return a.reshape(a.shape[0] // BLOCK, BLOCK, a.shape[1] // BLOCK, BLOCK)


def _blocks_rgb(a):
    """(h, w, 3) -> (h/B, B, w/B, B, 3), the edges repeated up to whole blocks."""
    h, w = a.shape[:2]
    a = np.pad(a, ((0, -h % BLOCK), (0, -w % BLOCK), (0, 0)), mode='edge')
    return a.reshape(a.shape[0] // BLOCK, BLOCK, a.shape[1] // BLOCK, BLOCK, 3)


def _grow(m):
    """A block mask grown by one block in each direction."""
    g = m.copy()
    g[1:] |= m[:-1]
    g[:-1] |= m[1:]
    g[:, 1:] |= m[:, :-1]
    g[:, :-1] |= m[:, 1:]
    return g


def _expand(m, h, w):
    return np.repeat(np.repeat(m, BLOCK, 0), BLOCK, 1)[:h, :w]


def encode(frames, out, duration_ms, quality=70, method=6, background=(7, 7, 7), log=None):
    """Writes the animation of `frames` (PNG paths, all the same size) to `out`."""
    first = np.asarray(Image.open(frames[0]).convert('RGB'))
    h, w = first.shape[:2]
    bh, bw = -(-h // BLOCK), -(-w // BLOCK)
    canvas = np.zeros_like(first)
    prev = None
    anim = []  # [x, y, w, h, duration, blend, chunks]
    alpha = False
    for i, path in enumerate(frames):
        src = first if i == 0 else np.asarray(Image.open(path).convert('RGB'))
        if prev is None:
            dirty = np.ones((bh, bw), bool)
        else:
            moved = _blocks(np.abs(src.astype(np.int16) - prev).max(2)).max((1, 3)) > CHANGED
            busy = _blocks(src.mean(2)).std((1, 3))
            allowed = np.clip(DRIFT_FLAT + 0.5 * busy, DRIFT_FLAT, DRIFT)
            drift = _blocks(np.abs(src.astype(np.int16) - canvas).mean(2)).mean((1, 3)) > allowed
            dirty = moved | drift
        prev = src.astype(np.int16)
        if not dirty.any():
            anim[-1][4] += duration_ms
            continue
        if dirty.mean() >= WHOLE:
            chunks, dec = _encode(Image.fromarray(src), quality, method)
            canvas = dec[..., :3].copy()
            anim.append([0, 0, w, h, duration_ms, False, chunks])
        else:
            ys, xs = np.nonzero(dirty)
            y0, x0 = ys.min() * BLOCK, xs.min() * BLOCK  # even, as the format requires
            y1, x1 = min(h, (ys.max() + 1) * BLOCK), min(w, (xs.max() + 1) * BLOCK)
            mask = _expand(dirty, h, w)[y0:y1, x0:x1]
            near = _expand(_grow(dirty), h, w)[y0:y1, x0:x1]
            sub = src[y0:y1, x0:x1]
            means = _expand(_blocks_rgb(sub).mean((1, 3)).astype(np.uint8), y1 - y0, x1 - x0)
            rgb = np.where(near[..., None], sub, means)
            rgba = np.dstack([rgb, np.where(mask, 255, 0).astype(np.uint8)])
            chunks, dec = _encode(Image.fromarray(rgba, 'RGBA'), quality, method)
            if any(f == b'ALPH' for f, _ in chunks):
                alpha = True
            region = canvas[y0:y1, x0:x1]
            shown = dec[..., 3] > 127
            region[shown] = dec[..., :3][shown]
            anim.append([x0, y0, x1 - x0, y1 - y0, duration_ms, True, chunks])
        if log and i % 50 == 0:
            log(f'  frame {i}/{len(frames)}')

    body = b''
    for x, y, fw, fh, dur, blend, chunks in anim:
        flags = 0 if blend else 0b10  # bit 1: do not blend; bit 0 (dispose to background): never
        head = _u24(x // 2) + _u24(y // 2) + _u24(fw - 1) + _u24(fh - 1) + _u24(min(dur, 0xFFFFFF)) + bytes([flags])
        body += _chunk(b'ANMF', head + b''.join(_chunk(f, p) for f, p in chunks))
    vp8x = bytes([0x02 | (0x10 if alpha else 0)]) + b'\0\0\0' + _u24(w - 1) + _u24(h - 1)
    r, g, b = background
    data = _chunk(b'VP8X', vp8x) + _chunk(b'ANIM', bytes([b, g, r, 255]) + struct.pack('<H', 0)) + body
    with open(out, 'wb') as f:
        f.write(b'RIFF' + struct.pack('<I', 4 + len(data)) + b'WEBP' + data)
    return len(anim)


if __name__ == '__main__':
    # webpanim.py OUT DURATION_MS QUALITY FRAME...
    n = encode(sys.argv[4:], sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), log=print)
    print(f'{n} frames')
