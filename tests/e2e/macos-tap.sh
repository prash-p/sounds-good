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
brew install --cask blackhole-2ch || { echo "could not install the loopback device"; exit 1; }
brew install switchaudio-osx || { echo "could not install the device switcher"; exit 1; }
sudo killall coreaudiod 2>/dev/null || true
for _ in $(seq 30); do
    SwitchAudioSource -a -t output 2>/dev/null | grep -q "$LOOPBACK" && break
    sleep 1
done
SwitchAudioSource -s "$LOOPBACK" -t output || { echo "the loopback device did not appear"; exit 1; }
"$BIN" devices

echo "== play, record, process"
python3 - "$WORK/tone.wav" <<'PY'
import math, struct, sys, wave
with wave.open(sys.argv[1], "wb") as w:
    w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000)
    w.writeframes(b"".join(struct.pack("<hh", s, s) for s in
        (int(0.8 * 32767 * math.sin(2 * math.pi * 440 * i / 48000)) for i in range(48000 * 40))))
PY
afplay "$WORK/tone.wav" &
PLAYER=$!
sleep 2
"$REC" "$LOOPBACK" 30 "$WORK/recording.wav" &
RECORDER=$!
sleep 10                                   # seconds 0-10 of the recording: the tone alone
RUST_LOG=debug "$BIN" run --route tap > "$WORK/app.log" 2>&1 &
APP=$!
sleep 10                                   # seconds 10-20: through Sounds Good
kill -INT $APP 2>/dev/null
for _ in $(seq 50); do kill -0 $APP 2>/dev/null || break; sleep 0.1; done
if kill -0 $APP 2>/dev/null; then
    echo "Sounds Good did not stop on the first Ctrl-C"
    kill -INT $APP 2>/dev/null; sleep 1; kill -9 $APP 2>/dev/null
fi
wait $RECORDER                             # seconds 20-30: the tone alone again
kill $PLAYER 2>/dev/null

echo "== log"
cat "$WORK/app.log"

echo "== verdict"
python3 - "$WORK/recording.wav" <<'PY'
import array, math, sys, wave
w = wave.open(sys.argv[1])
rate, channels = w.getframerate(), w.getnchannels()
a = array.array("h", w.readframes(w.getnframes()))
left = [v / 32768 for v in a[0::channels]]
def level(t0, t1):
    seg = left[int(t0 * rate):int(t1 * rate)]
    return 10 * math.log10(max(sum(v * v for v in seg) / max(len(seg), 1), 1e-12))
print("level per second (dBFS):", " ".join(f"{level(t, t + 1):.1f}" for t in range(len(left) // rate)))
before, during, after = level(4, 9), level(15, 19), level(25, 29)
print(f"before {before:.1f} dBFS, through Sounds Good {during:.1f} dBFS, after {after:.1f} dBFS")
ok = True
def check(cond, text):
    global ok
    print(("ok: " if cond else "FAIL: ") + text)
    ok &= bool(cond)
check(before > -30, "the tone reaches the loopback device when played directly")
check(-25 < during - before < -6, f"while running, the level changed by {during - before:.1f} dB (expected about -13)")
check(abs(after - before) < 1.5, "the original sound is back after quitting")
sys.exit(0 if ok else 1)
PY
