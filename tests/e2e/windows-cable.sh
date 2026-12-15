#!/usr/bin/env bash
# End-to-end test of the route between two devices on Windows, for a machine
# with a virtual audio cable (VB-CABLE) as its default output. Sounds Good
# captures what is played on the cable and plays, 12 dB quieter and
# unprocessed, on that same cable, so that a click goes round and round. The
# spacing of the echoes is the delay of the route; see loop-delay.sh.
#
# The cable can be heard in two ways: in loopback from its playback end, and
# from its recording end ("CABLE Output"), which needs permission to use a
# microphone. Both are tried, first with a plain recording to see which of
# them work on this machine at all. Run from the repository root in Git Bash.
#
# Usage: tests/e2e/windows-cable.sh
set -uo pipefail

BIN=target/release/sounds-good.exe
REC=target/release/examples/record.exe
PLAY=target/release/examples/play.exe
PYTHON=python3; "$PYTHON" -c "" 2>/dev/null || PYTHON=python
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

"$BIN" devices
# The cable's playback end is the default output. Its name differs between
# driver versions ("CABLE Input", "Speakers"); the driver's name does not.
# Only this route's part of the listing counts: other routes name the same
# devices with other ids.
LISTING=$("$BIN" devices 2>/dev/null | tr -d '\r' | awk '
    $0 == "Between two devices" { ours = 1; next }
    ours && /^[^ ]/ { exit }
    ours')
PLAYBACK_ID=$(awk '
    /capture from:/ { exit }
    index($0, "VB-Audio Virtual Cable") && index($0, "(system default)") { hit = 1; next }
    hit && /id:/ { sub(/^ *id: */, ""); print; exit }' <<< "$LISTING")
NAME=$(awk '
    /capture from:/ { exit }
    index($0, "VB-Audio Virtual Cable") && index($0, "(system default)") {
        sub(/^ */, ""); sub(/ \(VB-Audio.*$/, ""); print; exit }' <<< "$LISTING")
RECORDING_ID=$(awk '
    /capture from:/ { ours = 1 }
    ours && index($0, "CABLE Output") { hit = 1; next }
    hit && /id:/ { sub(/^ *id: */, ""); print; exit }' <<< "$LISTING")
if [ -z "$PLAYBACK_ID" ]; then
    echo "::warning::no virtual cable on this machine; the Windows audio path was not exercised"
    exit 0
fi
echo "the cable's playback end: \"$NAME\" $PLAYBACK_ID"
echo "the cable's recording end: ${RECORDING_ID:-not found}"

hears() { # hears RECORD-FROM: the peak of a recording made there while clicks play
    rm -f "$WORK/direct.wav"
    "$REC" "$1" 4 "$WORK/direct.wav" 2> "$WORK/direct.log" &
    local recorder=$!
    sleep 1
    "$PLAY" clicks:500:2 0 2>> "$WORK/direct.log"
    wait $recorder
    sed 's/^/    /' "$WORK/direct.log" >&2
    [ -f "$WORK/direct.wav" ] || { echo 0; return; }
    "$PYTHON" - "$WORK/direct.wav" <<'PY'
import array, sys, wave
w = wave.open(sys.argv[1])
print(max((abs(v) for v in array.array("h", w.readframes(w.getnframes()))), default=0))
PY
}
echo "== can clicks played on the cable be recorded? (peak of 32767)"
LOOPBACK_PEAK=$(hears "$NAME (VB-Audio")
echo "in loopback from the playback end: $LOOPBACK_PEAK"
RECORDING_PEAK=$(hears "CABLE Output")
echo "from the recording end:            $RECORDING_PEAK"

echo "== what the cable and Windows cost by themselves"
target/release/examples/transit.exe "CABLE Output" || echo "(could not be measured)"

FAILED=0
ran=0
loop() { # loop CAPTURE-ID RECORD-FROM
    for cycle in 0 480; do
        echo "-- cycle $cycle (0: the program's own choice)"
        tests/e2e/loop-delay.sh "$1" "$PLAYBACK_ID" "$2" "$cycle" || FAILED=1
        ran=1
    done
}
if [ "$LOOPBACK_PEAK" -gt 1000 ]; then
    echo "== the route, capturing the playback end in loopback"
    loop "$PLAYBACK_ID" "$NAME (VB-Audio"
fi
if [ "$RECORDING_PEAK" -gt 1000 ] && [ -n "$RECORDING_ID" ]; then
    echo "== the route, capturing the recording end"
    loop "$RECORDING_ID" "CABLE Output"
    echo "== the route, with the choice of what to capture left to the program"
    tests/e2e/loop-delay.sh auto "$PLAYBACK_ID" "CABLE Output" 0 | tee "$WORK/auto.log" || FAILED=1
    grep -q "Capturing CABLE Output" "$WORK/auto.log" \
        || { echo "FAIL: it did not choose the cable's recording end"; FAILED=1; }
fi
if [ $ran = 0 ]; then
    echo "::warning::sound played on the cable cannot be recorded on this machine in any way," \
        "so the route could not be measured; it was only started and stopped"
    tests/e2e/loop-delay.sh "$PLAYBACK_ID" "$PLAYBACK_ID" "$NAME (VB-Audio" 0 | grep -v "^FAIL: found 0 clicks" || true
fi
exit $FAILED
