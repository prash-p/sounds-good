#!/usr/bin/env bash
# Measures the delay of the route between two devices by closing it into a
# loop: Sounds Good captures a device and plays, 12 dB quieter and without
# processing, on that same device. A click played there then comes round
# again and again, each time quieter, and the spacing of those echoes is the
# time the sound takes through the route.
#
# Needs a device whose output can be recorded (a virtual cable, a null sink
# with a monitor) as the default output.
#
# Usage: tests/e2e/loop-delay.sh CAPTURE-ID OUTPUT-ID RECORD-FROM [BUFFER-FRAMES]
#   CAPTURE-ID, OUTPUT-ID  device ids from `sounds-good devices`; "auto" as
#                          CAPTURE-ID leaves that choice to the program
#   RECORD-FROM            part of the name of the input device that hears the output
#   BUFFER-FRAMES          frames per cycle to ask for (default 0: the devices' own)
set -uo pipefail

CAPTURE=$1 OUTPUT=$2 RECORD_FROM=$3 BUFFER=${4:-0}
EXE=""; [ -x target/release/sounds-good.exe ] && EXE=".exe"
BIN="target/release/sounds-good$EXE"
PLAY="target/release/examples/play$EXE"
REC="target/release/examples/record$EXE"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
PYTHON=python3; "$PYTHON" -c "" 2>/dev/null || PYTHON=python

# The program stops by itself, so that no signal has to reach it (which is a
# different thing on every system), and nothing here waits without a limit.
CAPTURE_ARGS=(--capture "$CAPTURE"); [ "$CAPTURE" = auto ] && CAPTURE_ARGS=()
SOUNDS_GOOD_ALLOW_FEEDBACK=1 RUST_LOG=info "$BIN" run --route devices "${CAPTURE_ARGS[@]}" --output "$OUTPUT" \
    --bypass --volume -12 --buffer-frames "$BUFFER" --duration 15 > "$WORK/app.log" 2>&1 &
APP=$!
sleep 3
"$REC" "$RECORD_FROM" 9 "$WORK/loop.wav" &
RECORDER=$!
sleep 1
"$PLAY" clicks:1000:7 0 || echo "the player failed"
wait $RECORDER || echo "the recorder failed"

STOPPED=no
for _ in $(seq 20); do
    if ! kill -0 $APP 2>/dev/null; then STOPPED=yes; break; fi
    sleep 1
done
if [ $STOPPED = no ]; then
    kill -9 $APP 2>/dev/null
    [ -n "$EXE" ] && taskkill //F //IM "sounds-good$EXE" > /dev/null 2>&1
fi
wait $APP 2>/dev/null

grep -v "^in " "$WORK/app.log"
grep "^in " "$WORK/app.log" | tail -n 2
if [ $STOPPED = no ] || ! grep -q "^stopped" "$WORK/app.log"; then
    echo "FAIL: Sounds Good did not stop by itself"
    exit 1
fi
[ -f "$WORK/loop.wav" ] || { echo "FAIL: nothing was recorded"; exit 1; }

"$PYTHON" - "$WORK/loop.wav" <<'PY'
import array, math, sys, wave
w = wave.open(sys.argv[1])
rate, channels = w.getframerate(), w.getnchannels()
x = [abs(v) for v in array.array("h", w.readframes(w.getnframes()))[0::channels]]
burst = rate // 200                      # the click is 5 ms long
def onset(start, end, floor):
    """First sample in [start, end) above 30 % of that stretch's peak."""
    top = max(x[start:end], default=0)
    if top < floor:
        return None, top
    return next(i for i in range(start, end) if x[i] > 0.3 * top), top

spacings, ratios = [], []
loudest = max(x, default=0)
position = 0
while position + rate <= len(x):
    # A click proper: the first sample near full level, a second after the last.
    first = next((i for i in range(position, len(x)) if x[i] > 0.5 * loudest), None)
    if first is None or first + rate // 2 > len(x):
        break
    first, level = onset(max(first - burst, 0), first + burst, 0.5 * loudest)
    echo, echo_level = onset(first + burst + burst // 2, first + rate // 2, 0.05 * level)
    if echo is not None:
        spacings.append(echo - first)
        ratios.append(20 * math.log10(echo_level / level))
    position = first + rate * 3 // 4
if len(spacings) < 3:
    print(f"FAIL: found {len(spacings)} clicks with an echo in the recording (peak {loudest})")
    sys.exit(1)
spacings.sort(); ratios.sort()
delay, ratio = spacings[len(spacings) // 2], ratios[len(ratios) // 2]
print(f"echo spacing over {len(spacings)} clicks: {spacings[0]}..{spacings[-1]} samples at {rate} Hz")
print(f"DELAY through the route: {delay * 1000 / rate:.1f} ms; each round {ratio:.1f} dB (set to -12)")
ok = abs(ratio + 12) < 1.5 and spacings[-1] - spacings[0] < 0.01 * rate
print("ok" if ok else "FAIL: the echoes are not what a clean loop gives")
sys.exit(0 if ok else 1)
PY
