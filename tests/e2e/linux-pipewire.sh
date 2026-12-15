#!/usr/bin/env bash
# End-to-end test of the PipeWire route against a private, headless PipeWire
# session. Nothing here touches the session of the user running it.
#
# Checks that
#   * the "Sounds Good" output device appears and becomes the default,
#   * sound played into it arrives at the speakers delayed by exactly the
#     limiter look-ahead and nothing else,
#   * quiet material is raised and loud material never exceeds the ceiling,
#   * the app knows which device it plays on and which apps play into it
#     (for automatic presets),
#   * the previous default device is restored on exit,
#   * with surround sound mixed down, the device takes 7.1 and mixes it to
#     stereo with the centre (dialogue) at full level.
#
# Needs: pipewire, pipewire-pulse, wireplumber, pulseaudio-utils, dbus, python3.
# Usage: tests/e2e/linux-pipewire.sh [path/to/sounds-good]
set -euo pipefail

BIN=$(realpath "${1:-target/release/sounds-good}")
[ -x "$BIN" ] || { echo "binary not found: $BIN (build with cargo build --release)"; exit 2; }

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run" XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_STATE_HOME" \
    "$XDG_CONFIG_HOME/wireplumber/main.lua.d" "$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d"
chmod 700 "$XDG_RUNTIME_DIR"
# No hardware, no seat: keep the session manager away from both.
cat > "$XDG_CONFIG_HOME/wireplumber/main.lua.d/80-disable.lua" <<'LUA'
alsa_monitor.enabled = false
v4l2_monitor.enabled = false
libcamera_monitor.enabled = false
LUA
echo 'bluez_monitor.enabled = false' > "$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d/80-disable.lua"

PIDS=()
cleanup() {
    for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

start() { # start NAME COMMAND...
    local name=$1; shift
    "$@" > "$WORK/$name.log" 2>&1 &
    PIDS+=($!)
}
wait_for() { # wait_for DESCRIPTION COMMAND...
    local what=$1; shift
    for _ in $(seq 100); do
        if "$@" > /dev/null 2>&1; then return 0; fi
        sleep 0.1
    done
    echo "FAIL: timed out waiting for $what"
    for log in "$WORK"/*.log; do echo "--- $log"; tail -n 20 "$log"; done
    exit 1
}
fail() { echo "FAIL: $*"; echo "--- app log"; cat "$WORK/app.log"; exit 1; }

start dbus dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork
wait_for "dbus" test -S "$XDG_RUNTIME_DIR/bus"
start pipewire pipewire
wait_for "pipewire" test -S "$XDG_RUNTIME_DIR/pipewire-0"
start wireplumber wireplumber
start pipewire-pulse pipewire-pulse
wait_for "pipewire-pulse" pactl info
# The server answers before it can do everything ("Failure: Not supported"
# for a moment after start), so both steps are tried until they work.
wait_for "the fake speakers to be created" \
    pactl load-module module-null-sink sink_name=fake_speakers rate=48000 channels=2
wait_for "the fake speakers to become the default" \
    sh -c 'pactl set-default-sink fake_speakers && pactl get-default-sink | grep -qx fake_speakers'

start app env RUST_LOG=info,sounds_good::backend::pipewire=debug "$BIN" run --quiet
APP=${PIDS[-1]}
wait_for "the Sounds Good device" sh -c 'pactl list short sinks | grep -q sounds-good'
wait_for "Sounds Good to become the default" sh -c 'pactl get-default-sink | grep -qx sounds-good'
echo "ok: virtual device present and default"

cd "$WORK"
python3 - <<'PY'
import math, random, struct, wave
RATE = 48000
def write(name, samples):
    with wave.open(name, "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(RATE)
        w.writeframes(b"".join(struct.pack("<hh", s, s) for s in
                               (max(-32767, min(32767, int(v * 32767))) for v in samples)))
tone = lambda amp, secs: [amp * math.sin(2 * math.pi * 1000 * i / RATE) for i in range(int(secs * RATE))]
write("burst.wav", [0.0] * (RATE // 2) + tone(0.5, 0.5))
random.seed(1)
noise = lambda amp, secs: [amp * random.uniform(-1, 1) for _ in range(int(secs * RATE))]
lead = [0.0] * (RATE // 2)  # recording starts a moment after playback does
write("quiet.wav", lead + noise(0.01, 8))
write("loud.wav", lead + noise(1.0, 4))
PY

# Records the player's own output on the left channel and what reaches the
# speakers on the right, in the same graph cycle, so offsets are exact.
record() { # record INPUT OUTPUT [DEVICE]
    pw-record --target 0 --rate 48000 --channels 2 --format s16 -P '{ node.name=e2e-rec }' "$2" &
    local rec=$!
    wait_for "the recorder" sh -c 'pw-link -i | grep -q e2e-rec:input_FL'
    pw-play --target "${3:-sounds-good}" -P '{ node.name=e2e-play }' "$1" &
    local play=$!
    wait_for "the player" sh -c 'pw-link -o | grep -q e2e-play:output_FL'
    pw-link e2e-play:output_FL e2e-rec:input_FL
    pw-link fake_speakers:monitor_FR e2e-rec:input_FR
    wait $play
    sleep 0.3
    kill -INT $rec; wait $rec 2>/dev/null || true
}

record burst.wav burst-direct.wav fake_speakers
record burst.wav burst-rec.wav
record quiet.wav quiet-rec.wav
record loud.wav loud-rec.wav

python3 - <<'PY' || fail "audio checks"
import array, math, sys, wave
def load(name):
    w = wave.open(name); a = array.array("h", w.readframes(w.getnframes()))
    return [v / 32768 for v in a[0::2]], [v / 32768 for v in a[1::2]]
def onset(x):
    threshold = max(abs(v) for v in x) * 0.05
    return next(i for i, v in enumerate(x) if abs(v) > threshold)
def rms_db(x):
    return 10 * math.log10(max(sum(v * v for v in x) / max(len(x), 1), 1e-12))
ok = True
def check(cond, text):
    global ok
    print(("ok: " if cond else "FAIL: ") + text)
    ok &= bool(cond)

# The monitor is read one graph cycle after the player, with or without us;
# what counts is how much later the sound arrives when it goes through us.
direct, speakers = load("burst-direct.wav")
baseline = onset(speakers) - onset(direct)
direct, processed = load("burst-rec.wav")
delay = onset(processed) - onset(direct) - baseline
check(delay == 72, f"added delay is {delay} samples ({delay / 48:.2f} ms), expected 72 (the 1.5 ms look-ahead)")

direct, processed = load("quiet-rec.wav")
tail = slice(len(direct) - 48000, len(direct))
gain = rms_db(processed[tail]) - rms_db(direct[tail])
check(gain > 8, f"quiet sound raised by {gain:.1f} dB")

direct, processed = load("loud-rec.wav")
peak = 20 * math.log10(max(abs(v) for v in processed))
tail = slice(len(direct) - 48000, len(direct))
gain = rms_db(processed[tail]) - rms_db(direct[tail])
check(-3 < peak <= -0.99, f"loud onset peaks at {peak:.2f} dBFS (ceiling -1)")
check(gain < -6, f"loud sound lowered by {-gain:.1f} dB")
sys.exit(0 if ok else 1)
PY

grep -q 'playing on "' "$WORK/app.log" && ! grep -q 'playing on "Sounds Good"' "$WORK/app.log" \
    || fail "the device played on was not found"
echo "ok: $(grep -o 'playing on ".*"' "$WORK/app.log" | head -n 1)"
grep -q 'apps playing: \["' "$WORK/app.log" || fail "the player was not seen playing"
echo "ok: $(grep -o 'apps playing: \[".*' "$WORK/app.log" | head -n 1)"

kill -INT "$APP"
for _ in $(seq 50); do kill -0 "$APP" 2>/dev/null || break; sleep 0.1; done
kill -0 "$APP" 2>/dev/null && fail "the app did not exit on Ctrl-C"
wait_for "the default device to be restored" sh -c 'pactl get-default-sink | grep -qx fake_speakers'
echo "ok: previous default device restored on exit"

# Surround, mixed down. Bypassed, so that what arrives is the mix-down alone.
start app-surround env RUST_LOG=info "$BIN" run --quiet --bypass --surround mix-down
APP=${PIDS[-1]}
wait_for "the 7.1 device" sh -c 'pactl list sinks | grep -A3 "Name: sounds-good" | grep -q "8ch"'
wait_for "Sounds Good to become the default" sh -c 'pactl get-default-sink | grep -qx sounds-good'
echo "ok: 7.1 device present"
python3 - <<'PY'
import math, struct, wave
# One channel after another, half a second each: FL FR FC LFE SL SR.
with wave.open("six.wav", "wb") as w:
    w.setnchannels(6); w.setsampwidth(2); w.setframerate(48000)
    frames = []
    for ch in range(6):
        for i in range(24000):
            v = [0] * 6
            if 4000 < i < 20000:
                v[ch] = int(32767 * 0.25 * math.sin(2 * math.pi * 200 * i / 48000))
            frames.append(struct.pack("<6h", *v))
    w.writeframes(b"".join(frames))
PY
pw-record --target fake_speakers --rate 48000 --channels 2 --format s16 \
    -P '{ stream.capture.sink=true node.name=e2e-rec }' surround-rec.wav &
REC=$!
wait_for "the recorder" sh -c 'pw-link -i | grep -q e2e-rec:input_FL'
pw-play --channel-map FL,FR,FC,LFE,SL,SR six.wav
sleep 0.3
kill -INT $REC; wait $REC 2>/dev/null || true
python3 - <<'PY' || fail "surround checks"
import array, math, sys, wave
w = wave.open("surround-rec.wav"); a = array.array("h", w.readframes(w.getnframes()))
left, right = a[0::2], a[1::2]
start = next(i for i in range(len(left)) if abs(left[i]) + abs(right[i]) > 300) - 4000
ref = 0.25 / math.sqrt(2) * 32768
def level(x, segment):
    b = start + segment * 24000 + 6000
    part = x[b:b + 12000]
    return math.sqrt(sum(v * v for v in part) / len(part)) / ref
expected = {"FL": (1, 0), "FR": (0, 1), "FC": (1, 1), "LFE": (0.5, 0.5), "SL": (0.707, 0), "SR": (0, 0.707)}
ok = True
for segment, (name, (l, r)) in enumerate(expected.items()):
    got = (level(left, segment), level(right, segment))
    good = abs(got[0] - l) < 0.03 and abs(got[1] - r) < 0.03
    print(("ok: " if good else "FAIL: ") + f"{name} arrives at {got[0]:.3f} left, {got[1]:.3f} right (expected {l}, {r})")
    ok &= good
sys.exit(0 if ok else 1)
PY
kill -INT "$APP"
for _ in $(seq 50); do kill -0 "$APP" 2>/dev/null || break; sleep 0.1; done
echo "PASS"
