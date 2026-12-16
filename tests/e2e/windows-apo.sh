#!/usr/bin/env bash
# End-to-end test of the route inside Windows' audio engine, for a machine
# with a virtual audio cable (VB-CABLE) as its default output, run as
# administrator.
#
# Sets the audio engine component (APO) up on the cable's playback end,
# plays a quiet tone there and records the cable's recording end ("CABLE
# Output", which needs permission to use a microphone):
#
# * with the window's settings switched off, and with no window at all, the
#   tone must come through as it was played;
# * with the Night preset it must come through much louder, from the audio
#   engine's own process;
# * `apo status` must say it plays and processes, with its delay, and the
#   window must get its meters and the same delay;
# * it must be listed in Settings › Apps › Installed apps, and the command
#   listed there for removing it quietly must leave the device's effects as
#   they were before, and nothing of Sounds Good behind (registry, Program
#   Files, ProgramData, the listing itself).
#
# How the system volume and the processing combine is measured and
# reported, not checked: it depends on the device. What the component logs
# meanwhile (Windows' debug log, which the debug-log example captures) and
# which processes loaded it are shown, to tell why when it fails.
#
# Run from the repository root in Git Bash, after building the program,
# its examples and the component:
#   cargo build --release --examples && cargo build -p sounds-good-apo --profile apo
#
# Usage: tests/e2e/windows-apo.sh
set -uo pipefail

BIN=target/release/sounds-good.exe
REC=target/release/examples/record.exe
PLAY=target/release/examples/play.exe
DEBUG_LOG=target/release/examples/debug-log.exe
PYTHON=python3; "$PYTHON" -c "" 2>/dev/null || PYTHON=python
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

FAILED=0
fail() { echo "FAIL: $*"; FAILED=1; }

# The cable's playback end is the default output; its id as this route
# lists it (the route between two devices lists it with another).
PLAYBACK_ID=$("$BIN" devices 2>/dev/null | tr -d '\r' | awk '
    index($0, "Inside Windows") == 1 { ours = 1; next }
    ours && /^[^ ]/ { exit }
    ours && index($0, "VB-Audio Virtual Cable") && index($0, "(system default)") { hit = 1; next }
    hit && /id:/ { sub(/^ *id: */, ""); print; exit }')
if [ -z "$PLAYBACK_ID" ]; then
    echo "::warning::no virtual cable on this machine; the audio engine route was not exercised"
    exit 0
fi
echo "the cable's playback end: $PLAYBACK_ID"
GUID=${PLAYBACK_ID##*.}
KEY="HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\$GUID"
SYSFX="{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5"
LISTING="HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Sounds Good"
INSTALLED="/c/Program Files/Sounds Good"

reg() { # Git Bash would turn "/v" into a path
    MSYS2_ARG_CONV_EXCL='*' command reg "$@"
}

effects() { # the values that say which effects the cable loads
    reg query "$KEY\\FxProperties" 2>/dev/null | tr -d '\r' | grep -v '^$' | grep -v '^HKEY' | sort
    reg query "$KEY\\Properties" /v "$SYSFX" 2>/dev/null | tr -d '\r' | grep "$SYSFX"
}

level() { # level FILE.wav: the RMS level in dBFS of the first channel's last 3 seconds
    "$PYTHON" - "$1" <<'PY'
import array, math, sys, wave
w = wave.open(sys.argv[1])
rate, channels = w.getframerate(), w.getnchannels()
x = array.array("h", w.readframes(w.getnframes()))[0::channels][-3 * rate:]
rms = math.sqrt(sum(v * v for v in x) / max(len(x), 1)) / 32768
print(f"{20 * math.log10(rms):.1f}" if rms > 0 else "-120.0")
PY
}

# play_through [RUN-ARGS...]: the level of a -40 dBFS tone (RMS -43 dBFS)
# played on the cable and recorded at its other end, with Sounds Good running
# `run --route apo RUN-ARGS` meanwhile, or not running at all without
# arguments. What `apo status` says halfway is kept in $WORK/status.txt,
# which processes have the component loaded then in $WORK/loaded.txt, and
# what the audio engine has loaded in $WORK/audiodg.txt.
play_through() {
    local app=""
    rm -f "$WORK/tone.wav" "$WORK/run.log"
    if [ $# -gt 0 ]; then
        RUST_LOG=info "$BIN" run --route apo "$@" --duration 16 > "$WORK/run.log" 2>&1 &
        app=$!
        sleep 2
    fi
    "$REC" "CABLE Output" 10 "$WORK/tone.wav" 2> "$WORK/record.log" &
    local recorder=$!
    sleep 0.5
    "$PLAY" tone:1000:-40:10 0 2> "$WORK/play.log" &
    local player=$!
    sleep 5
    "$BIN" apo status > "$WORK/status.txt" 2>&1
    MSYS2_ARG_CONV_EXCL='*' tasklist /m sounds_good_apo.dll /fo csv /nh 2>&1 | tr -d '\r' > "$WORK/loaded.txt"
    MSYS2_ARG_CONV_EXCL='*' tasklist /m /fi "imagename eq audiodg.exe" /fo list 2>&1 | tr -d '\r' > "$WORK/audiodg.txt"
    wait $player || { echo "the player failed:" >&2; cat "$WORK/play.log" >&2; }
    wait $recorder || { echo "the recorder failed:" >&2; cat "$WORK/record.log" >&2; }
    if [ -n "$app" ]; then
        wait $app || echo "Sounds Good ended with an error" >&2
        grep -v "^in " "$WORK/run.log" | sed 's/^/    /' >&2
        # The status line, once a second: the last one heard while playing.
        grep "^in " "$WORK/run.log" | grep -v "^in  *-99.9" | tail -n 1 | sed 's/^/    /' >&2
    fi
    if [ -f "$WORK/tone.wav" ]; then level "$WORK/tone.wav"; else echo "-120.0"; fi
}

services() { # the process ids of the audio services
    for service in AudioEndpointBuilder Audiosrv; do
        printf '%s %s; ' "$service" "$(sc queryex "$service" | tr -d '\r' | awk '/PID/ {print $3}')"
    done
    echo
}

# What Windows did with the component, for when it did not run.
diagnose() {
    echo "-- the audio engine's modules while the tone played"
    grep -v "^$" "$WORK/audiodg.txt" | sed 's/^/    /'
    echo "-- audio processing objects registered on this machine"
    reg query "HKLM\\SOFTWARE\\Classes\\AudioEngine\\AudioProcessingObjects" /s /v FriendlyName 2>&1 \
        | tr -d '\r' | grep -v "^$" | sed 's/^/    /'
    echo "-- Windows' audio settings"
    reg query "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Audio" /s 2>&1 | tr -d '\r' | grep -v "^$" | sed 's/^/    /'
    echo "-- the cable's properties"
    reg query "$KEY\\Properties" 2>&1 | tr -d '\r' | grep -av "^$" | sed 's/^/    /'
    echo "-- Windows' audio event logs"
    wevtutil el 2>/dev/null | tr -d '\r' | grep -i audio | while read -r log; do
        events=$(wevtutil qe "$log" //c:15 //rd:true //f:text 2>/dev/null | tr -d '\r' | grep -v "^$")
        [ -n "$events" ] || continue
        echo "   $log:"
        echo "$events" | sed 's/^/      /'
    done
}

above() { "$PYTHON" -c "import sys; sys.exit(0 if float(sys.argv[1]) > float(sys.argv[2]) else 1)" "$1" "$2"; }
near() { "$PYTHON" -c "import sys; sys.exit(0 if abs(float(sys.argv[1]) - float(sys.argv[2])) <= float(sys.argv[3]) else 1)" "$1" "$2" "$3"; }

echo "== before"
"$BIN" apo status
effects | tee "$WORK/before.txt"
DIRECT=$(play_through)
echo "the tone arrives at $DIRECT dBFS (played at -43 dBFS RMS)"
if ! above "$DIRECT" -60; then
    echo "::warning::the cable's recording end hears nothing on this machine; the route could not be measured"
fi

echo "== setting up without naming a device leaves the cable alone"
"$BIN" apo install | tee "$WORK/install.log" || fail "setting up failed"
grep -q "No output device to set up" "$WORK/install.log" || fail "it set up a virtual cable unasked"

echo "== setting up on the cable"
# What the component logs from here on.
"$DEBUG_LOG" 600 "Sounds Good APO" > "$WORK/apo.log" 2>&1 &
LOGGER=$!
echo "audio services before: $(services)"
"$BIN" apo install --device "$PLAYBACK_ID" | tee "$WORK/install.log" || fail "setting up on the cable failed"
"$BIN" apo status | tee "$WORK/status.txt"
grep -q "setup      set up" "$WORK/status.txt" || fail "it is not set up on the cable"
echo "audio services after:  $(services)"
effects
# Setting up again changes nothing, and restarts nothing.
"$BIN" apo install --device "$PLAYBACK_ID" | tee "$WORK/again.log" || fail "setting up again failed"
grep -q "already set up" "$WORK/again.log" || fail "setting up again did not notice"

echo "== listed in Settings › Apps › Installed apps"
reg query "$LISTING" 2>&1 | tr -d '\r' | grep -v '^$' | sed 's/^/    /'
QUIET_REMOVAL=$(reg query "$LISTING" /v QuietUninstallString 2>/dev/null | tr -d '\r' \
    | sed -n 's/^ *QuietUninstallString *REG_SZ *//p')
[ -n "$QUIET_REMOVAL" ] || fail "it is not listed in Settings › Apps"
reg query "$LISTING" /v UninstallString 2>/dev/null | grep -q 'sounds-good.exe" uninstall' \
    || fail "the listing does not remove it with the program"
[ -f "$INSTALLED/sounds-good.exe" ] || fail "the program was not copied next to the component"
grep -q "^In Settings" "$WORK/status.txt" || fail "apo status does not say it is listed"

if above "$DIRECT" -60; then
    echo "== without a window the sound passes through"
    ALONE=$(play_through)
    echo "level: $ALONE dBFS"
    near "$ALONE" "$DIRECT" 1.5 || fail "without a window the level changed ($DIRECT -> $ALONE dBFS)"

    echo "== switched off in the window, the sound passes through"
    BYPASSED=$(play_through --bypass)
    echo "level: $BYPASSED dBFS"
    near "$BYPASSED" "$DIRECT" 1.5 || fail "switched off, the level changed ($DIRECT -> $BYPASSED dBFS)"
    sed 's/^/    /' "$WORK/status.txt"
    grep -q "playing, passed through" "$WORK/status.txt" || fail "apo status did not say it plays unprocessed"

    echo "== with the Night preset, a quiet tone comes up"
    PROCESSED=$(play_through --preset night)
    echo "level: $PROCESSED dBFS"
    sed 's/^/    /' "$WORK/status.txt"
    above "$PROCESSED" "$("$PYTHON" -c "print($DIRECT + 8)")" \
        || fail "the processing did not lift the tone ($DIRECT -> $PROCESSED dBFS)"
    grep -q "playing, processed" "$WORK/status.txt" || fail "apo status did not say it processes"
    grep -q "1.5 ms delay" "$WORK/status.txt" || fail "apo status did not give the 1.5 ms delay"
    grep "^in " "$WORK/run.log" | grep -qv "^in  *-99.9" || fail "the window got no meters from the APO"
    grep "^in " "$WORK/run.log" | grep -v "^in  *-99.9" | grep -q "delay 1.5 ms" \
        || fail "the window did not give the 1.5 ms delay"
    echo "processes with the component loaded while it played:"
    sed 's/^/    /' "$WORK/loaded.txt"
    grep -qi "audiodg" "$WORK/loaded.txt" || { fail "the audio engine did not load the component"; LOADED=0; }

    echo "== the system volume, 12 dB down (for information)"
    powershell -NoProfile -ExecutionPolicy Bypass -File tests/e2e/windows-volume.ps1 -Db -12
    QUIETER=$(play_through --preset night)
    powershell -NoProfile -ExecutionPolicy Bypass -File tests/e2e/windows-volume.ps1
    echo "level: $QUIETER dBFS, against $PROCESSED dBFS at full volume"
    if near "$QUIETER" "$("$PYTHON" -c "print($PROCESSED - 12)")" 3; then
        echo "the system volume acts after the processing, as a volume control should"
    elif near "$QUIETER" "$PROCESSED" 3; then
        echo "::warning::the system volume does not change what the cable passes on, or acts before the processing"
    else
        echo "::warning::the system volume and the processing combine in an unexpected way"
    fi
fi

[ "${LOADED:-1}" = 0 ] && diagnose
kill "$LOGGER" 2>/dev/null || MSYS2_ARG_CONV_EXCL='*' taskkill /f /im debug-log.exe > /dev/null 2>&1
wait "$LOGGER" 2>/dev/null
echo "== what the component logged"
if [ -s "$WORK/apo.log" ]; then sed 's/^/    /' "$WORK/apo.log"; else echo "    (nothing)"; fi
echo "the cable's effects now:"
effects | sed 's/^/    /'

echo "== removing, as Settings › Apps does it (quietly)"
echo "$QUIET_REMOVAL"
# "C:\...\sounds-good.exe" ARGS: the program, then what follows it.
REMOVER=$(echo "$QUIET_REMOVAL" | sed -n 's/^"\([^"]*\)".*/\1/p')
REMOVER_ARGS=$(echo "$QUIET_REMOVAL" | sed -n 's/^"[^"]*" *//p')
if [ -n "$REMOVER" ]; then
    # shellcheck disable=SC2086 # the arguments are separate words
    "$(cygpath -u "$REMOVER")" $REMOVER_ARGS || fail "removing failed"
else
    fail "no command to remove it with; removing it directly"
    "$BIN" apo uninstall || fail "removing failed"
fi
"$BIN" apo status | tee "$WORK/status.txt"
grep -q "not installed" "$WORK/status.txt" || fail "it still counts as installed"
effects > "$WORK/after.txt"
diff "$WORK/before.txt" "$WORK/after.txt" || fail "the cable's effects are not as they were"
reg query "HKLM\\SOFTWARE\\Sounds Good" > /dev/null 2>&1 && fail "its registry key is still there"
reg query "HKLM\\SOFTWARE\\Classes\\CLSID\\{545AEFC6-2740-41FE-986F-B67FDB4C5275}" > /dev/null 2>&1 \
    && fail "its COM class is still registered"
reg query "$LISTING" > /dev/null 2>&1 && fail "it is still listed in Settings › Apps"
[ -f "$INSTALLED/sounds_good_apo.dll" ] \
    && echo "::warning::the DLL is still there (in use: it goes at the next restart)"
# The program removing it ran from there: moved aside, it goes at the next
# restart.
[ -f "$INSTALLED/sounds-good.exe" ] && fail "the program copied into Program Files is still there"
[ -d "/c/ProgramData/Sounds Good" ] && fail "the shared folder in ProgramData is still there"
if above "$DIRECT" -60; then
    AFTER=$(play_through)
    echo "level once removed: $AFTER dBFS"
    near "$AFTER" "$DIRECT" 1.5 || fail "once removed, the level is not what it was ($DIRECT -> $AFTER dBFS)"
fi
[ $FAILED = 0 ] && echo "ok"
exit $FAILED
