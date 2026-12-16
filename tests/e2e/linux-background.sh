#!/usr/bin/env bash
# End-to-end test of the window and the background on Linux, on a virtual X
# display with a private D-Bus and PipeWire session. Nothing here touches the
# session of the user running it.
#
# Checks that
#   * closing the window keeps the sound processed,
#   * opening the program again brings the window back instead of starting
#     a second copy,
#   * the panel icon's menu (driven over D-Bus, as a panel would) switches
#     the processing, picks presets, opens the window and quits, also while
#     there is no window,
#   * a start with --background (the login item) processes without a window,
#   * a copy from another place (an update unpacked elsewhere) replaces a
#     running copy instead of showing its window: that one quits, and the
#     new one runs with its window and its own panel icon,
#   * with "keep running" off, closing the window quits,
#   * quitting restores the previous default output.
#
# Needs: xvfb, openbox, wmctrl, xdotool, libglib2.0-bin (gdbus), python3,
# and what tests/e2e/linux-pipewire.sh needs.
# Usage: tests/e2e/linux-background.sh [path/to/sounds-good]
set -Eeuo pipefail

BIN=$(realpath "${1:-target/release/sounds-good}")
[ -x "$BIN" ] || { echo "binary not found: $BIN (build with cargo build --release)"; exit 2; }

WORK=$(mktemp -d)
export XDG_RUNTIME_DIR="$WORK/run" XDG_CONFIG_HOME="$WORK/config" XDG_STATE_HOME="$WORK/state"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
export DISPLAY=:47 LIBGL_ALWAYS_SOFTWARE=1 RUST_LOG=sounds_good=info
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_STATE_HOME" \
    "$XDG_CONFIG_HOME/wireplumber/main.lua.d" "$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d"
chmod 700 "$XDG_RUNTIME_DIR"
cat > "$XDG_CONFIG_HOME/wireplumber/main.lua.d/80-disable.lua" <<'LUA'
alsa_monitor.enabled = false
v4l2_monitor.enabled = false
libcamera_monitor.enabled = false
LUA
echo 'bluez_monitor.enabled = false' > "$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d/80-disable.lua"
SETTINGS="$XDG_CONFIG_HOME/sounds-good/config.toml"

PIDS=()
APP=
cleanup() {
    [ -n "$APP" ] && kill "$APP" 2>/dev/null || true
    for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT
trap 'fail "line $LINENO: $BASH_COMMAND"' ERR

start() { # start NAME COMMAND...
    local name=$1; shift
    "$@" > "$WORK/$name.log" 2>&1 &
    PIDS+=($!)
}
fail() {
    echo "FAIL: $*"
    for log in "$WORK"/app*.log; do echo "--- $log"; tail -n 30 "$log"; done
    exit 1
}
wait_for() { # wait_for DESCRIPTION COMMAND...
    local what=$1; shift
    for _ in $(seq 100); do
        if "$@" > /dev/null 2>&1; then return 0; fi
        sleep 0.1
    done
    fail "timed out waiting for $what"
}
ok() { echo "ok: $*"; }

# A window counts once the window manager has taken it on (and can close it).
has_window() { wmctrl -l | grep -q ' Sounds Good$'; }
no_window() { ! has_window; }
close_window() {
    wait_for "the window manager to know the window" has_window
    wmctrl -c 'Sounds Good' || fail "could not ask the window to close"
    wait_for "the window to close" no_window
}
running() { kill -0 "$APP" 2>/dev/null; }
stopped() { ! running; }
gone() { ! kill -0 "$1" 2>/dev/null; }
default_is() { pactl get-default-sink | grep -qx "$1"; }
devices() { pactl list short sinks | grep -c 'sounds-good' || true; }
launch() { # launch LOGNAME [ARGS...]: the copy that should keep running
    local log=$1; shift
    "$BIN" "$@" > "$WORK/$log.log" 2>&1 &
    APP=$!
}

# The icon in the panel: a StatusNotifierItem with a com.canonical.dbusmenu menu.
item() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.ListNames | grep -o "org.kde.StatusNotifierItem-$APP-[0-9]*" | head -n 1
}
menu_id() { # menu_id LABEL
    gdbus call --session --dest "$(item)" --object-path /MenuBar \
        --method com.canonical.dbusmenu.GetLayout -- 0 -1 "['label']" |
        python3 -c 'import re, sys
m = re.search(r"\((\d+), \{[^{}]*.label.: <." + re.escape(sys.argv[1]) + r".>", sys.stdin.read())
print(m.group(1) if m else "")' "$1"
}
click() { # click LABEL
    local id
    id=$(menu_id "$1")
    [ -n "$id" ] || fail "no \"$1\" in the menu"
    gdbus call --session --dest "$(item)" --object-path /MenuBar \
        --method com.canonical.dbusmenu.Event -- "$id" clicked '<0>' 0 > /dev/null
}
tooltip() {
    gdbus call --session --dest "$(item)" --object-path /StatusNotifierItem \
        --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem ToolTip |
        python3 -c 'import re, sys; print(re.findall(r"\x27([^\x27]*)\x27", sys.stdin.read())[-1])'
}
tooltip_is() { [ "$(tooltip)" = "$1" ]; }

start dbus dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --nofork
wait_for "dbus" test -S "$XDG_RUNTIME_DIR/bus"
start xvfb Xvfb "$DISPLAY" -screen 0 1024x900x24 -nolisten tcp
wait_for "the virtual display" xdotool getmouselocation
start openbox openbox
wait_for "the window manager" wmctrl -m
start pipewire pipewire
wait_for "pipewire" test -S "$XDG_RUNTIME_DIR/pipewire-0"
start wireplumber wireplumber
start pipewire-pulse pipewire-pulse
wait_for "pipewire-pulse" pactl info
wait_for "the fake speakers to be created" \
    pactl load-module module-null-sink sink_name=fake_speakers rate=48000 channels=2
wait_for "the fake speakers to become the default" \
    sh -c 'pactl set-default-sink fake_speakers && pactl get-default-sink | grep -qx fake_speakers'

# --- Closing the window, opening the program again.
launch app
wait_for "the window" has_window
wait_for "Sounds Good to become the default" default_is sounds-good
ok "window open, processing"

close_window
sleep 1
running || fail "closing the window quit the program"
default_is sounds-good || fail "closing the window stopped the processing"
ok "window closed, still processing"

timeout 10 "$BIN" > "$WORK/app-second.log" 2>&1 || fail "the second launch did not exit by itself"
wait_for "the window to come back" has_window
running || fail "the first copy is gone"
[ "$(devices)" = 1 ] || fail "$(devices) Sounds Good devices; expected 1"
ok "a second launch brought the window back and exited"

# --- The panel icon.
wait_for "the panel icon" sh -c "[ -n \"\$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.ListNames | grep -o 'org.kde.StatusNotifierItem-$APP-')\" ]"
wait_for "the icon to say it is on" tooltip_is "On: Movie"
click "Processing on"
wait_for "the icon to say it is off" tooltip_is "Off"
click "Night"
click "Processing on"
wait_for "the icon to say Night" tooltip_is "On: Night"
ok "the menu switches the processing and the preset"

close_window
click "Gentle"
wait_for "the icon to say Gentle" tooltip_is "On: Gentle"
wait_for "the preset to be saved" grep -q 'comp_ratio = 2.0' "$SETTINGS"
gdbus call --session --dest "$(item)" --object-path /StatusNotifierItem \
    --method org.kde.StatusNotifierItem.Activate 0 0 > /dev/null
wait_for "a click on the icon to open the window" has_window
ok "the menu works without a window, a click on the icon opens it"

click "Quit"
wait_for "the program to quit" stopped
wait_for "the previous default to come back" default_is fake_speakers
no_window || fail "the window stayed after quitting"
ok "quitting from the menu restores the previous default"

# --- The login item's start.
launch app-background --background
wait_for "Sounds Good to become the default" default_is sounds-good
sleep 1
no_window || fail "--background opened the window"
timeout 10 "$BIN" > "$WORK/app-second.log" 2>&1 || fail "the second launch did not exit by itself"
wait_for "the window" has_window
ok "--background processes without a window until opened"
click "Quit"
wait_for "the program to quit" stopped

# --- An update: the login item's copy runs, and a copy unpacked elsewhere is
# opened. It replaces the running one rather than showing its window.
UPDATE="$WORK/update/sounds-good"
mkdir -p "$(dirname "$UPDATE")"
cp "$BIN" "$UPDATE"
launch app-old --background
wait_for "Sounds Good to become the default" default_is sounds-good
OLD=$APP
PIDS+=("$OLD")
"$UPDATE" > "$WORK/app-update.log" 2>&1 &
APP=$!
wait_for "the running copy to quit" gone "$OLD"
grep -q 'asked to quit' "$WORK/app-old.log" || fail "the running copy was not asked to quit"
grep -q 'replacing the running Sounds Good' "$WORK/app-update.log" || fail "the update did not say it replaced it"
wait_for "the window of the update" has_window
running || fail "the update did not keep running"
wait_for "Sounds Good to become the default" default_is sounds-good
[ "$(devices)" = 1 ] || fail "$(devices) Sounds Good devices; expected 1"
wait_for "the update's panel icon" sh -c "[ -n \"\$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.ListNames | grep -o 'org.kde.StatusNotifierItem-$APP-')\" ]"
ok "a copy from elsewhere replaced the running one"

timeout 10 "$UPDATE" > "$WORK/app-second.log" 2>&1 || fail "opening the update again did not exit by itself"
running || fail "opening the update again replaced it"
ok "opening the same copy again leaves it running"

click "Quit"
wait_for "the program to quit" stopped
wait_for "the previous default to come back" default_is fake_speakers
ok "quitting the update restores the previous default"

# --- Closing quits when asked to.
sed -i 's/^keep_running = true/keep_running = false/' "$SETTINGS"
grep -qx 'keep_running = false' "$SETTINGS" || fail "keep_running is not in the settings file"
launch app-quit
wait_for "the window" has_window
wait_for "Sounds Good to become the default" default_is sounds-good
wait_for "the window manager to know the window" has_window
wmctrl -c 'Sounds Good' || fail "could not ask the window to close"
wait_for "closing to quit" stopped
wait_for "the previous default to come back" default_is fake_speakers
ok "with keep_running = false, closing the window quits"

echo PASS
