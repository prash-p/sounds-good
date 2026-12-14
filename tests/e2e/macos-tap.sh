#!/usr/bin/env bash
# End-to-end test of the macOS tap route. Meant for a throw-away machine (a
# CI runner): it installs a loopback audio device, makes it the default
# output and grants itself permission to capture system audio by editing the
# privacy database, which only works with System Integrity Protection off.
# Do not run it on a Mac you care about.
#
# A loud tone is played by another program for the whole test while a
# recorder captures what actually reaches the output device. Sounds Good runs
# for the middle third. The test passes if the recorded level
#   * is the tone's own before Sounds Good starts,
#   * drops by the amount the leveler should take off a tone this loud while
#     it runs (which shows that the original was muted, that the tap
#     delivered it and that the processed sound was played instead),
#   * returns to the tone's own after Sounds Good quits.
#
# A second pass plays a click track with processing bypassed and measures by
# how many samples the clicks arrive later while Sounds Good is in the path.
#
# Usage: tests/e2e/macos-tap.sh [path/to/sounds-good] [path/to/record]
set -uo pipefail

BIN=$(realpath "${1:-target/release/sounds-good}")
REC=$(realpath "${2:-target/release/examples/record}")
LOOPBACK="BlackHole 2ch"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

echo "== system"
sw_vers
csrutil status || true

echo "== permission to capture system audio"
# Give the new permission to everything that already holds a comparable one
# on this machine (the shell, the runner's agent), and to our two programs.
grant() { # grant DATABASE
    sudo sqlite3 "$1" "
        CREATE TEMP TABLE held AS SELECT * FROM access
            WHERE service IN ('kTCCServiceMicrophone', 'kTCCServiceScreenCapture') AND auth_value = 2;
        UPDATE held SET service = 'kTCCServiceAudioCapture';
        INSERT OR REPLACE INTO access SELECT * FROM held;
        UPDATE held SET service = 'kTCCServiceMicrophone';
        INSERT OR REPLACE INTO access SELECT * FROM held;
        CREATE TEMP TABLE ours AS SELECT * FROM access WHERE auth_value = 2 AND client_type = 1 LIMIT 1;
        UPDATE ours SET service = 'kTCCServiceAudioCapture', client = '$BIN', csreq = NULL;
        INSERT OR REPLACE INTO access SELECT * FROM ours;
        UPDATE ours SET service = 'kTCCServiceMicrophone', client = '$BIN';
        INSERT OR REPLACE INTO access SELECT * FROM ours;
        UPDATE ours SET service = 'kTCCServiceMicrophone', client = '$REC';
        INSERT OR REPLACE INTO access SELECT * FROM ours;
        SELECT service, client, auth_value FROM access
            WHERE service IN ('kTCCServiceAudioCapture', 'kTCCServiceMicrophone') ORDER BY 1, 2;
    " || echo "could not edit $1"
}
grant "$HOME/Library/Application Support/com.apple.TCC/TCC.db"
grant "/Library/Application Support/com.apple.TCC/TCC.db"
sudo killall tccd 2>/dev/null || true
killall tccd 2>/dev/null || true

echo "== loopback device"
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_CLEANUP=1
# A machine that cannot be set up is not a failure of the program.
skip() { echo "::warning::macOS end-to-end test skipped: $*"; exit 0; }
brew install --cask blackhole-2ch || skip "could not install the loopback device"
brew install switchaudio-osx || skip "could not install the device switcher"
sudo killall coreaudiod 2>/dev/null || true
for _ in $(seq 30); do
    SwitchAudioSource -a -t output 2>/dev/null | grep -q "$LOOPBACK" && break
    sleep 1
done
SwitchAudioSource -s "$LOOPBACK" -t output || skip "the loopback device did not appear"
"$BIN" devices

python3 - "$WORK" <<'PY'
import math, struct, sys, wave
RATE = 48000
def write(name, samples):
    with wave.open(f"{sys.argv[1]}/{name}", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(RATE)
        w.writeframes(b"".join(struct.pack("<hh", s, s) for s in (int(v * 32767) for v in samples)))
write("tone.wav", [0.8 * math.sin(2 * math.pi * 440 * i / RATE) for i in range(RATE * 40)])
# A 20 ms burst of 1 kHz every half second.
write("clicks.wav", [0.5 * math.sin(2 * math.pi * 1000 * i / RATE) if i % (RATE // 2) < RATE // 50 else 0.0
                     for i in range(RATE * 40)])
PY

# Plays FILE for 30 s of recording, with Sounds Good in the path during the
# middle ten seconds.
pass() { # pass FILE RECORDING LOG [extra arguments for sounds-good]
    local file=$1 recording=$2 log=$3; shift 3
    afplay "$WORK/$file" &
    local player=$!
    sleep 2
    "$REC" "$LOOPBACK" 30 "$WORK/$recording" &
    local recorder=$!
    sleep 10                               # seconds 0-10: played directly
    RUST_LOG=debug "$BIN" run --route tap "$@" > "$WORK/$log" 2>&1 &
    local app=$!
    sleep 10                               # seconds 10-20: through Sounds Good
    kill -INT $app 2>/dev/null
    for _ in $(seq 50); do kill -0 $app 2>/dev/null || break; sleep 0.1; done
    if kill -0 $app 2>/dev/null; then
        echo "Sounds Good did not stop on the first Ctrl-C"
        kill -INT $app 2>/dev/null; sleep 1; kill -9 $app 2>/dev/null
    fi
    wait $recorder                         # seconds 20-30: played directly again
    kill $player 2>/dev/null
    wait $player 2>/dev/null
    echo "-- log of the pass with $file"
    cat "$WORK/$log"
}

echo "== play, record, process"
pass tone.wav tone-recording.wav tone.log
echo "== play, record, bypass"
pass clicks.wav clicks-recording.wav clicks.log --bypass --quiet

echo "== verdict"
python3 - "$WORK" <<'PY'
import array, math, sys, wave
def load(name):
    w = wave.open(f"{sys.argv[1]}/{name}")
    a = array.array("h", w.readframes(w.getnframes()))
    return [v / 32768 for v in a[0::w.getnchannels()]], w.getframerate()
ok = True
def check(cond, text):
    global ok
    print(("ok: " if cond else "FAIL: ") + text)
    ok &= bool(cond)

left, rate = load("tone-recording.wav")
def level(t0, t1):
    seg = left[int(t0 * rate):int(t1 * rate)]
    return 10 * math.log10(max(sum(v * v for v in seg) / max(len(seg), 1), 1e-12))
print("level per second (dBFS):", " ".join(f"{level(t, t + 1):.1f}" for t in range(len(left) // rate)))
before, during, after = level(4, 9), level(15, 19), level(25, 29)
print(f"before {before:.1f} dBFS, through Sounds Good {during:.1f} dBFS, after {after:.1f} dBFS")
check(before > -30, "the tone reaches the loopback device when played directly")
check(-16 < during - before < -12, f"while running, the level changed by {during - before:.1f} dB (expected -14)")
check(abs(after - before) < 0.5, "the original sound is back after quitting")

# Player and recorder run on the loopback device's one clock, so every click
# lands at the same position within its half second unless something in
# between delays it.
left, rate = load("clicks-recording.wav")
period = rate // 2
def phases(t0, t1):
    found = []
    for start in range(int(t0 * rate), int(t1 * rate) - period, period):
        window = left[start:start + period]
        top = max(abs(v) for v in window)
        if top > 0.05:
            found.append((start + next(i for i, v in enumerate(window) if abs(v) > 0.3 * top)) % period)
    return sorted(found)
def typical(values):
    return values[len(values) // 2] if values else None
before, during, after = (typical(phases(*span)) for span in ((3, 9), (13, 19), (23, 29)))
print(f"click position in its half second: before {before}, through Sounds Good {during}, after {after}")
if None in (before, during, after):
    check(False, "clicks were found in all three parts of the recording")
else:
    delay = (during - before) % period
    print(f"DELAY added on this machine: {delay} samples = {delay * 1000 / rate:.2f} ms")
    check(abs(after - before) <= 2, "direct playback is at the same position before and after")
    check(72 <= delay < 0.02 * rate, f"added delay is {delay * 1000 / rate:.2f} ms (the look-ahead is 1.5 ms; under 20 ms)")
sys.exit(0 if ok else 1)
PY
