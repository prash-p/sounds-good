#!/usr/bin/env bash
# Exercises the macOS tap route as far as the machine allows and reports
# what happened. On a Mac without an output device or without permission to
# capture system audio this cannot get far; the log says where it stopped.
#
# Usage: tests/e2e/macos-probe.sh [path/to/sounds-good]
set -uo pipefail

BIN=${1:-target/release/sounds-good}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "== system"
sw_vers
csrutil status || true
system_profiler SPAudioDataType || true

echo "== devices"
"$BIN" devices

echo "== run with a test tone playing"
python3 - "$WORK/tone.wav" <<'PY'
import math, struct, sys, wave
with wave.open(sys.argv[1], "wb") as w:
    w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000)
    w.writeframes(b"".join(struct.pack("<hh", s, s) for s in
        (int(0.05 * 32767 * math.sin(2 * math.pi * 440 * i / 48000)) for i in range(48000 * 12))))
PY
RUST_LOG=debug "$BIN" run --route tap > "$WORK/app.log" 2>&1 &
APP=$!
sleep 3
afplay "$WORK/tone.wav" &
PLAYER=$!
sleep 10
kill -INT $APP 2>/dev/null
for _ in $(seq 50); do kill -0 $APP 2>/dev/null || break; sleep 0.1; done
if kill -0 $APP 2>/dev/null; then echo "app did not stop on Ctrl-C; killing it"; kill -9 $APP; fi
kill $PLAYER 2>/dev/null
cat "$WORK/app.log"

echo "== verdict"
if grep -q "^in  *-[0-9][0-9]\.[0-9] LUFS" "$WORK/app.log" && ! grep -q "^in  *-99\.9 LUFS.*" <(grep "^in " "$WORK/app.log" | tail -n 3); then
    echo "the tap delivered sound and it was processed"
elif grep -q "^running:" "$WORK/app.log"; then
    echo "the route started but no sound arrived through the tap"
    exit 1
else
    echo "the route did not start"
    exit 1
fi
