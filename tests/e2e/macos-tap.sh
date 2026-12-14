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
# Usage: tests/e2e/macos-tap.sh [path/to/sounds-good] [directory of the test helpers]
set -uo pipefail

BIN=$(realpath "${1:-target/release/sounds-good}")
HELPERS=$(realpath "${2:-target/release/examples}")
REC="$HELPERS/record"
PLAY="$HELPERS/play"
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
write("tone.wav", [0.8 * math.sin(2 * math.pi * 440 * i / RATE) for i in range(RATE * 20)])
# A 20 ms burst of 1 kHz every half second.
write("clicks.wav", [0.5 * math.sin(2 * math.pi * 1000 * i / RATE) if i % (RATE // 2) < RATE // 50 else 0.0
                     for i in range(RATE * 20)])
PY

# Records 14 s of what reaches the device while PLAYER plays, with Sounds
# Good in the path from second 4 to second 10.
pass() { # pass NAME PLAYER-COMMAND [arguments for sounds-good]
    local name=$1 player_command=$2; shift 2
    $player_command &
    local player=$!
    sleep 1.5
    "$REC" "$LOOPBACK" 14 "$WORK/$name.wav" 2> /dev/null &
    local recorder=$!
    sleep 4
    RUST_LOG=debug "$BIN" run --route tap "$@" > "$WORK/$name.log" 2>&1 &
    local app=$!
    sleep 6
    kill -INT $app 2>/dev/null
    for _ in $(seq 50); do kill -0 $app 2>/dev/null || break; sleep 0.1; done
    if kill -0 $app 2>/dev/null; then
        echo "Sounds Good did not stop on the first Ctrl-C"
        kill -INT $app 2>/dev/null; sleep 1; kill -9 $app 2>/dev/null
    fi
    wait $recorder
    kill $player 2>/dev/null
    wait $player 2>/dev/null
}

# Prints by how many samples the clicks in a recording arrive later while
# Sounds Good is in the path. Player and recorder run on the loopback
# device's one clock, so every click lands at the same position within its
# half second unless something in between delays it.
delay_of() { # delay_of NAME
    python3 - "$WORK/$1.wav" <<'PY'
import array, sys, wave
w = wave.open(sys.argv[1])
rate = w.getframerate()
left = array.array("h", w.readframes(w.getnframes()))[0::w.getnchannels()]
period = rate // 2
def position(t0, t1):
    found = []
    for start in range(int(t0 * rate), int(t1 * rate) - period, period):
        window = left[start:start + period]
        top = max(abs(v) for v in window)
        if top > 1000:
            found.append((start + next(i for i, v in enumerate(window) if abs(v) > 0.3 * top)) % period)
    found.sort()
    return found[len(found) // 2] if found else None
before, during, after = position(0.5, 3.5), position(6, 9.5), position(11.5, 13.9)
if None in (before, during, after):
    print("no-clicks")
elif abs(after - before) > 2:
    print(f"unstable({before},{during},{after})")
else:
    print((during - before) % period)
PY
}

echo "== loud tone: is it turned down, and does it come back?"
pass tone "afplay $WORK/tone.wav"
cat "$WORK/tone.log"
python3 - "$WORK/tone.wav" <<'PY' || FAILED=1
import array, math, sys, wave
w = wave.open(sys.argv[1])
rate = w.getframerate()
left = [v / 32768 for v in array.array("h", w.readframes(w.getnframes()))[0::w.getnchannels()]]
def level(t0, t1):
    seg = left[int(t0 * rate):int(t1 * rate)]
    return 10 * math.log10(max(sum(v * v for v in seg) / max(len(seg), 1), 1e-12))
print("level per second (dBFS):", " ".join(f"{level(t, t + 1):.1f}" for t in range(len(left) // rate)))
before, during, after = level(1, 3.5), level(7.5, 9.5), level(12, 13.5)
print(f"before {before:.1f} dBFS, through Sounds Good {during:.1f} dBFS, after {after:.1f} dBFS")
ok = True
def check(cond, text):
    global ok
    print(("ok: " if cond else "FAIL: ") + text)
    ok &= bool(cond)
check(before > -30, "the tone reaches the loopback device when played directly")
check(-16 < during - before < -12, f"while running, the level changed by {during - before:.1f} dB (expected -14)")
check(abs(after - before) < 0.5, "the original sound is back after quitting")
sys.exit(0 if ok else 1)
PY

echo "== clicks: how much later do they arrive?"
printf '%-32s %-8s %-6s %s\n' "player" "tap" "cycle" "added delay (samples at 48 kHz)"
measure() { # measure LABEL PLAYER-COMMAND TAP-KIND OUR-CYCLE
    local name="clicks-$RANDOM"
    SOUNDS_GOOD_TAP_KIND=$3 pass "$name" "$2" --bypass --quiet --buffer-frames "$4"
    local delay
    delay=$(delay_of "$name")
    printf '%-32s %-8s %-6s %s\n' "$1" "$3" "$4" "$delay"
    grep -h "cycle .* frames\|Core Audio reports\|^stopping\|^error\|WARN" "$WORK/$name.log" \
        | sed 's/^.*tap\] //; s/^/    /' || true
    LAST_DELAY=$delay
}
measure "afplay"                         "afplay $WORK/clicks.wav"     device 256
DEFAULT_DELAY=$LAST_DELAY
# The delay differs from start to start, so the same again, twice.
measure "afplay"                         "afplay $WORK/clicks.wav"     device 256
measure "afplay"                         "afplay $WORK/clicks.wav"     device 256
measure "low-latency player, 256 frames" "$PLAY $WORK/clicks.wav 256"  device 256
measure "low-latency player, 256 frames" "$PLAY $WORK/clicks.wav 256"  device 128
measure "low-latency player, 256 frames" "$PLAY $WORK/clicks.wav 256"  device 64
measure "low-latency player, 256 frames" "$PLAY $WORK/clicks.wav 256"  device 64

echo "== for comparison: the route between two devices, through the loopback driver"
# Not a verdict on the tap; it shows what the driver-based route costs here.
LOOP_ID=$("$BIN" devices 2>/dev/null | awk -v want="$LOOPBACK" '
    /^Between two devices/ { ours = 1 }
    ours && index($0, want) { hit = 1; next }
    hit && /id:/ { sub(/^ *id: */, ""); print; exit }')
echo "loopback device id: ${LOOP_ID:-not found}"
if [ -n "$LOOP_ID" ]; then
    for cycle in 0 256 128; do
        echo "-- cycle $cycle"
        tests/e2e/loop-delay.sh "$LOOP_ID" "$LOOP_ID" "BlackHole" "$cycle" \
            || echo "::warning::the loop measurement with cycle $cycle did not succeed"
    done
fi

echo "== verdict"
# Late sound becomes noticeable at about 125 ms (ITU-R BT.1359); stay under it.
case "$DEFAULT_DELAY" in
    ''|*[!0-9]*) echo "FAIL: the delay could not be measured ($DEFAULT_DELAY)"; FAILED=1 ;;
    *)
        if [ "$DEFAULT_DELAY" -lt 6000 ]; then
            echo "ok: added delay $DEFAULT_DELAY samples ($((DEFAULT_DELAY / 48)) ms), under 125 ms"
        else
            echo "FAIL: added delay $DEFAULT_DELAY samples ($((DEFAULT_DELAY / 48)) ms) is 125 ms or more"; FAILED=1
        fi ;;
esac
exit "${FAILED:-0}"
