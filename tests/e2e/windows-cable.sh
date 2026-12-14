#!/usr/bin/env bash
# End-to-end test of the route between two devices on Windows, for a machine
# with a virtual audio cable (VB-CABLE) as its only or default output: Sounds
# Good captures what is played on the cable (WASAPI loopback) and plays, 12 dB
# quieter and unprocessed, on that same cable, so that a click goes round and
# round. The spacing of the echoes is the delay of the route; see
# loop-delay.sh. Run from the repository root in Git Bash.
#
# Usage: tests/e2e/windows-cable.sh
set -uo pipefail

BIN=target/release/sounds-good.exe
"$BIN" devices
# The cable's playback end is the default output. Its name differs between
# driver versions ("CABLE Input", "Speakers"); the driver's name does not.
CABLE=$("$BIN" devices 2>/dev/null | awk '
    /capture from:/ { exit }
    index($0, "VB-Audio Virtual Cable") && index($0, "(system default)") { hit = 1; next }
    hit && /id:/ { sub(/^ *id: */, ""); sub(/\r$/, ""); print; exit }')
if [ -z "$CABLE" ]; then
    echo "::warning::no virtual cable on this machine; the Windows audio path was not exercised"
    exit 0
fi
echo "virtual cable: $CABLE"
NAME=$("$BIN" devices 2>/dev/null | awk '
    /capture from:/ { exit }
    index($0, "VB-Audio Virtual Cable") && index($0, "(system default)") { sub(/^ */, ""); sub(/ \(VB-Audio.*$/, ""); print; exit }')
echo "its name: $NAME"

FAILED=0
for cycle in 0 480 240; do
    echo "== cycle $cycle"
    # Recorded in loopback from the cable's playback end: a recording device
    # would need the microphone permission, which a CI machine does not give.
    tests/e2e/loop-delay.sh "$CABLE" "$CABLE" "$NAME (VB-Audio" "$cycle" || FAILED=1
done
exit $FAILED
