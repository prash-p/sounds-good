"""A private, headless desktop to film the real app in.

Starts its own D-Bus, X display (Xvfb, no window manager), PipeWire,
WirePlumber and pipewire-pulse, with one fake output device called
"Speakers". Nothing here touches the session of the person running it:
every runtime and config directory is a temporary one.

The app runs at twice the scale (as on a high-resolution screen), so the
window is filmed at 880x1380 pixels. Filming records the window (without
the real mouse pointer: the video draws its own) and what the fake
speakers play, which is the app's processed output.

Times are wall-clock seconds (time.time()); the take's JSON relates them
to the recordings.
"""

import os
import re
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path

DISPLAY = ':77'
SCREEN = (1400, 1500)
WINDOW = (880, 1380)  # the app's window at scale 2
SPEAKERS = 'speakers'  # the fake output device's PipeWire name


def _wait(what, check, timeout=20.0):
    end = time.time() + timeout
    while time.time() < end:
        try:
            if check():
                return
        except Exception:
            pass
        time.sleep(0.1)
    raise RuntimeError(f'timed out waiting for {what}')


def _ok(*cmd):
    return subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def _evening():
    """A time zone in which it is now about 21:00, for the clock that
    automatic presets show (a POSIX TZ: "X-3" is three hours ahead of UTC)."""
    ahead = (21 - time.gmtime().tm_hour) % 24
    if ahead > 12:
        ahead -= 24
    return f'DEMO{-ahead:+d}'


class Stage:
    def __init__(self, app_binary):
        self.app_binary = str(app_binary)
        self.procs = []
        self.app = None

    # ------------------------------------------------------------- set up

    def __enter__(self):
        self.work = Path(tempfile.mkdtemp(prefix='sounds-good-demo-'))
        run = self.work / 'run'
        run.mkdir(mode=0o700)
        self.config = self.work / 'config'
        wp = self.config / 'wireplumber'
        (wp / 'main.lua.d').mkdir(parents=True)
        (wp / 'bluetooth.lua.d').mkdir(parents=True)
        (wp / 'main.lua.d' / '80-disable.lua').write_text(
            'alsa_monitor.enabled = false\nv4l2_monitor.enabled = false\nlibcamera_monitor.enabled = false\n'
        )
        (wp / 'bluetooth.lua.d' / '80-disable.lua').write_text('bluez_monitor.enabled = false\n')
        self.env = dict(
            os.environ,
            XDG_RUNTIME_DIR=str(run),
            XDG_CONFIG_HOME=str(self.config),
            XDG_STATE_HOME=str(self.work / 'state'),
            DBUS_SESSION_BUS_ADDRESS=f'unix:path={run}/bus',
            DISPLAY=DISPLAY,
            LIBGL_ALWAYS_SOFTWARE='1',
        )
        self.env.pop('PULSE_SERVER', None)
        self.env.pop('WAYLAND_DISPLAY', None)
        try:
            self._start('dbus', 'dbus-daemon', '--session', f'--address={self.env["DBUS_SESSION_BUS_ADDRESS"]}', '--nofork')
            _wait('D-Bus', lambda: (run / 'bus').exists())
            self._start('xvfb', 'Xvfb', DISPLAY, '-screen', '0', f'{SCREEN[0]}x{SCREEN[1]}x24', '-nolisten', 'tcp')
            _wait('the display', lambda: self._ok('xdotool', 'getmouselocation'))
            self._start('pipewire', 'pipewire')
            _wait('PipeWire', lambda: (run / 'pipewire-0').exists())
            self._start('wireplumber', 'wireplumber')
            self._start('pipewire-pulse', 'pipewire-pulse')
            _wait('pipewire-pulse', lambda: self._ok('pactl', 'info'))
            _wait(
                'the fake speakers',
                lambda: self._ok(
                    'pactl', 'load-module', 'module-null-sink', f'sink_name={SPEAKERS}', 'rate=48000', 'channels=2',
                    'sink_properties=device.description=Speakers',
                ),
            )
            _wait('the speakers to be the default', lambda: self._ok('pactl', 'set-default-sink', SPEAKERS)
                  and self.sh('pactl', 'get-default-sink') == SPEAKERS)
            # Park the real pointer out of the window.
            self.sh('xdotool', 'mousemove', str(SCREEN[0] - 5), str(SCREEN[1] - 5))
        except Exception:
            self.__exit__(None, None, None)
            raise
        return self

    def __exit__(self, *exc):
        self.quit_app()
        for p in reversed(self.procs):
            if p.poll() is None:
                p.terminate()
        for p in reversed(self.procs):
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()
        shutil.rmtree(self.work, ignore_errors=True)

    def _start(self, name, *cmd, env=None):
        log = open(self.work / f'{name}.log', 'wb')
        p = subprocess.Popen(cmd, env=env or self.env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        self.procs.append(p)
        return p

    def _ok(self, *cmd):
        return subprocess.run(cmd, env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0

    def sh(self, *cmd):
        return subprocess.run(cmd, env=self.env, check=True, capture_output=True, text=True).stdout.strip()

    # ------------------------------------------------------------- the app

    def launch_app(self, settings_toml):
        """Starts the app with these settings and waits until it processes."""
        cfg = self.config / 'sounds-good'
        cfg.mkdir(parents=True, exist_ok=True)
        (cfg / 'config.toml').write_text(settings_toml)
        env = dict(self.env, WINIT_X11_SCALE_FACTOR='2', RUST_LOG='sounds_good=info', TZ=_evening())
        log = open(self.work / 'app.log', 'wb')
        self.app = subprocess.Popen([self.app_binary], env=env, stdout=log, stderr=subprocess.STDOUT,
                                    start_new_session=True)
        _wait('the window', lambda: self.sh('xdotool', 'search', '--name', '^Sounds Good$') != '', 30)
        _wait('Sounds Good to be the default output', lambda: self.sh('pactl', 'get-default-sink') == 'sounds-good', 30)
        win = self.sh('xdotool', 'search', '--name', '^Sounds Good$').split()[0]
        geo = self.sh('xdotool', 'getwindowgeometry', win)
        pos = tuple(int(v) for v in re.search(r'Position: (\d+),(\d+)', geo).groups())
        size = tuple(int(v) for v in re.search(r'Geometry: (\d+)x(\d+)', geo).groups())
        if pos != (0, 0) or size != WINDOW:
            self.sh('xdotool', 'windowmove', win, '0', '0')
            self.sh('xdotool', 'windowsize', win, str(WINDOW[0]), str(WINDOW[1]))
        time.sleep(1.5)  # first frames, fonts

    def quit_app(self):
        if self.app and self.app.poll() is None:
            self.app.send_signal(signal.SIGTERM)
            try:
                self.app.wait(10)
            except subprocess.TimeoutExpired:
                self.app.kill()
        self.app = None

    def app_log(self):
        p = self.work / 'app.log'
        return p.read_text(errors='replace') if p.exists() else ''

    # ------------------------------------------------------------- filming

    def screenshot(self, path):
        subprocess.run(['ffmpeg', '-loglevel', 'error', '-y', '-f', 'x11grab', '-draw_mouse', '0',
                        '-video_size', f'{WINDOW[0]}x{WINDOW[1]}', '-i', f'{DISPLAY}+0,0', '-frames:v', '1', str(path)],
                       env=self.env, check=True)

    def record(self, stem):
        """Starts filming the window and recording the speakers.
        Returns a function that stops both and returns their start times."""
        stem = Path(stem)
        video = subprocess.Popen(
            ['ffmpeg', '-y', '-f', 'x11grab', '-draw_mouse', '0', '-framerate', '30',
             '-video_size', f'{WINDOW[0]}x{WINDOW[1]}', '-i', f'{DISPLAY}+0,0',
             '-c:v', 'libx264', '-preset', 'ultrafast', '-qp', '0', '-pix_fmt', 'yuv444p', f'{stem}.mkv'],
            env=self.env, stdin=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        audio = subprocess.Popen(
            ['ffmpeg', '-y', '-f', 'pulse', '-sample_rate', '48000', '-channels', '2', '-i', f'{SPEAKERS}.monitor',
             '-c:a', 'pcm_f32le', f'{stem}.wav'],
            env=self.env, stdin=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        time.sleep(1.0)

        def stop():
            out = {}
            for name, p in (('video', video), ('audio', audio)):
                try:
                    _, err = p.communicate('q', timeout=30)
                except subprocess.TimeoutExpired:
                    p.kill()
                    _, err = p.communicate()
                m = re.search(r'Input #0.*?start: ([\d.]+)', err, re.S)
                if not m:
                    raise RuntimeError(f'no start time from the {name} recording:\n{err[-2000:]}')
                out[name] = float(m.group(1))
            return out

        return stop

    def play(self, wav, start=0.0):
        """Plays a file, from `start` seconds, into the default output (the
        app). The app sees it as "mpv" playing."""
        return subprocess.Popen(['mpv', '--no-video', '--really-quiet', '--ao=pulse', f'--start={start:.3f}', str(wav)],
                                env=self.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                start_new_session=True)

    # ------------------------------------------------------------- the pointer
    # Coordinates are window pixels at scale 2; the window sits at 0,0.

    def move(self, x, y):
        self.sh('xdotool', 'mousemove', str(int(x)), str(int(y)))

    def click(self, x, y):
        self.move(x, y)
        time.sleep(0.05)
        self.sh('xdotool', 'click', '1')

    def scroll(self, x, y, notches):
        self.move(x, y)
        button = '5' if notches > 0 else '4'
        for _ in range(abs(notches)):
            self.sh('xdotool', 'click', button)
            time.sleep(0.02)

    def drag(self, x0, y, x1, seconds):
        self.move(x0, y)
        time.sleep(0.05)
        self.sh('xdotool', 'mousedown', '1')
        steps = max(2, int(seconds * 30))
        t0 = time.time()
        for i in range(1, steps + 1):
            self.move(x0 + (x1 - x0) * i / steps, y)
            time.sleep(max(0.0, t0 + seconds * i / steps - time.time()))
        self.sh('xdotool', 'mouseup', '1')

    def key(self, name):
        self.sh('xdotool', 'key', name)
