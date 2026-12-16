#!/usr/bin/env python3
"""Builds the README's animations, docs/demo.webp and docs/tour.webp, and a
promo video with sound, cache/sounds-good.mp4.

    python3 make.py all              # everything, from nothing (about 15 minutes)
    python3 make.py fetch            # the film's excerpts (kept in cache/film)
    python3 make.py takes            # film the real app (kept in cache/takes)
    python3 make.py prepare          # clips, loudness and data for the animations
    python3 make.py render           # the animations as PNG frames, and the promo as an MP4
    python3 make.py encode           # the WebP files in docs/
    python3 make.py shot             # a screenshot of the app's window, to read coordinates from
    python3 make.py studio           # edit the animations live in a browser

    --only NAME (repeatable) limits takes to those takes, render and encode
    to those outputs (hero, tour, promo). Steps can be combined: `render encode`.

Each step uses what the earlier ones left in cache/ and video/, so to change
only words or timing, edit video/src/ and run `render encode`. README.md here
says what to edit for what, and what each step needs.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
CACHE = HERE / 'cache'
VIDEO = HERE / 'video'
PUBLIC = VIDEO / 'public'
DATA = VIDEO / 'src' / 'data.gen.json'
APP = REPO / 'target' / 'release' / 'sounds-good'

# Tears of Steel, (CC) Blender Foundation | mango.blender.org, CC BY 3.0.
FILM_VIDEO = 'https://media.xiph.org/tearsofsteel/tears_of_steel_1080p.webm'
FILM_AUDIO = 'https://media.xiph.org/tearsofsteel/tearsofsteel-stereo.flac'
FILM_SUBTITLES = 'https://media.xiph.org/tearsofsteel/subtitles/TOS-en.srt'
FPS_FILM = 24
RATE = 48000

# Excerpts to download: name -> (start, length in seconds, with picture).
EXCERPTS = {
    'whisper': (226.0, 30.0, True),  # a whispered scene, about -28 LUFS
    'gunfight': (429.0, 12.0, True),  # a gunfight, about -5 LUFS
    'beds': (90.0, 100.0, False),  # dialogue and music, heard during the tour's takes
}

# The hero clip, in film seconds (snapped to the film's frames).
HERO = dict(
    whisper=(232.8, 238.667),  # "Now." "You love her." "She is your passion!"
    gunfight=(431.458, 437.5),
    # Played before the clip, so the app has settled on the whisper level, as it
    # would have a few seconds into the scene. More of the same whispered scene.
    preroll=(241.5, 253.0),
    tail=1.5,  # more gunfight after the clip, so the loudness of its end is measured over real sound
    crossfade=0.012,
)

# What to render. The design is 1920x1080; `width` is the output size: the
# README shows it about 830 px wide, so 1600 stays sharp on high-density screens.
# `quality` is the WebP quality (0-100) of each frame; `crf` the MP4's (lower is
# better). The promo is a video with sound, to share; it is not committed.
OUTPUTS = {
    'hero': dict(composition='Hero', file=REPO / 'docs' / 'demo.webp', width=1440, fps=12, quality=65),
    'tour': dict(composition='Tour', file=REPO / 'docs' / 'tour.webp', width=1600, fps=12, quality=65),
    'promo': dict(composition='Promo', file=CACHE / 'sounds-good.mp4', width=1920, fps=30, crf=27),
}


def is_video(name):
    return OUTPUTS[name]['file'].suffix == '.mp4'


def log(*a):
    print('·', *a, flush=True)


def run(cmd, **kw):
    kw.setdefault('check', True)
    return subprocess.run([str(c) for c in cmd], **kw)


def ffmpeg(*args):
    run(['ffmpeg', '-loglevel', 'error', '-nostdin', '-y', *args])


def snap(t):
    return round(t * FPS_FILM) / FPS_FILM


# ----------------------------------------------------------------- audio helpers

def duration(path):
    out = run(['ffprobe', '-v', 'error', '-show_entries', 'format=duration', '-of', 'csv=p=0', path],
              capture_output=True, text=True).stdout
    return float(out)


def read_audio(path, start=None, length=None):
    import numpy as np
    cmd = ['ffmpeg', '-loglevel', 'error', '-nostdin']
    if start is not None:
        cmd += ['-ss', f'{start:.6f}']
    cmd += ['-i', str(path)]
    if length is not None:
        cmd += ['-t', f'{length:.6f}']
    cmd += ['-f', 'f32le', '-ac', '2', '-ar', str(RATE), '-']
    raw = subprocess.run(cmd, check=True, capture_output=True).stdout
    return np.frombuffer(raw, dtype='<f4').reshape(-1, 2).copy()


def write_audio(path, samples):
    p = subprocess.Popen(['ffmpeg', '-loglevel', 'error', '-nostdin', '-y', '-f', 'f32le', '-ac', '2', '-ar', str(RATE),
                          '-i', '-', '-c:a', 'pcm_f32le', str(path)], stdin=subprocess.PIPE)
    p.communicate(samples.astype('<f4').tobytes())
    if p.returncode:
        raise RuntimeError(f'writing {path}')


def momentary(path):
    """EBU R128 momentary loudness (400 ms window), every 0.1 s: M[i] covers (i+1)/10 - 0.4 .. (i+1)/10."""
    err = run(['ffmpeg', '-nostats', '-hide_banner', '-nostdin', '-v', 'verbose', '-i', path, '-af', 'ebur128', '-f',
               'null', '-'], capture_output=True, text=True).stderr
    return [float(m.group(1)) for m in re.finditer(r' t: [\d.]+\s+TARGET:\S+ LUFS\s+M:\s*(-?[\d.]+)', err)]


def loudness_at(series, t):
    """Momentary loudness of the 400 ms up to time t (seconds into the file), as a meter shows it."""
    i = round(t * 10) - 1
    return series[max(0, min(len(series) - 1, i))]


def integrated(path, start, end):
    """EBU R128 integrated loudness of a part of a file."""
    err = run(['ffmpeg', '-nostats', '-hide_banner', '-nostdin', '-i', path, '-af',
               f'atrim=start={start:.4f}:end={end:.4f},ebur128', '-f', 'null', '-'],
              capture_output=True, text=True).stderr
    summary = err[err.rindex('Summary:'):]
    return float(re.search(r'I:\s*(-?[\d.]+) LUFS', summary).group(1))


def find_lag(played, recorded):
    """Where `played` starts in `recorded`, in samples, by cross-correlation.
    The app changes the level slowly, so the waveforms still line up."""
    import numpy as np
    a = played[: RATE * 20].mean(axis=1)
    b = recorded.mean(axis=1)
    n = 1 << int(np.ceil(np.log2(len(a) + len(b))))
    c = np.fft.irfft(np.fft.rfft(b, n) * np.conj(np.fft.rfft(a, n)), n)
    lag = int(np.argmax(c[: len(b)]))
    peak = c[lag] / (np.sqrt((a ** 2).sum() * (b[lag:lag + len(a)] ** 2).sum()) + 1e-12)
    if peak < 0.5:
        raise RuntimeError(f'the recording does not match what was played (correlation {peak:.2f})')
    return lag


# ----------------------------------------------------------------- steps

def fetch(_args):
    out = CACHE / 'film'
    out.mkdir(parents=True, exist_ok=True)
    for name, (start, length, picture) in EXCERPTS.items():
        wav = out / f'{name}.wav'
        if not wav.exists():
            log(f'film sound {name}: {start}-{start + length} s')
            ffmpeg('-ss', start, '-i', FILM_AUDIO, '-t', length, '-c:a', 'pcm_f32le', out / 'tmp.wav')
            (out / 'tmp.wav').rename(wav)
        mp4 = out / f'{name}.mp4'
        if picture and not mp4.exists():
            log(f'film picture {name}: {start}-{start + length} s')
            ffmpeg('-ss', start, '-i', FILM_VIDEO, '-t', length, '-an', '-c:v', 'libx264', '-crf', '12', '-preset',
                   'medium', '-pix_fmt', 'yuv420p', out / 'tmp.mp4')
            (out / 'tmp.mp4').rename(mp4)
    srt = out / 'en.srt'
    if not srt.exists():
        run(['curl', '-sSfL', '--retry', '3', '-o', srt, FILM_SUBTITLES])


def excerpt(name, start, end):
    """Film sound from `start` to `end` (film seconds), from the downloaded excerpt."""
    first, length, _ = EXCERPTS[name]
    assert first <= start < end <= first + length, (name, start, end)
    a = read_audio(CACHE / 'film' / f'{name}.wav')
    return a[round((start - first) * RATE): round((end - first) * RATE)]


def hero_parts():
    w0, w1 = (snap(t) for t in HERO['whisper'])
    g0, g1 = (snap(t) for t in HERO['gunfight'])
    return w0, w1, g0, g1


def sounds(_args):
    """What is played to the app in each take."""
    import numpy as np
    out = CACHE / 'sounds'
    out.mkdir(parents=True, exist_ok=True)
    w0, w1, g0, g1 = hero_parts()
    p0, p1 = HERO['preroll']
    x = round(HERO['crossfade'] * RATE)
    pre = excerpt('whisper', p0, p1)
    whisper = excerpt('whisper', w0, w1)
    gun = excerpt('gunfight', g0, g1 + HERO['tail'])
    ramp = np.linspace(0, 1, x)[:, None]
    joined = np.concatenate([pre[:-x], pre[-x:] * (1 - ramp) + whisper[:x] * ramp, whisper[x:-x],
                             whisper[-x:] * (1 - ramp) + gun[:x] * ramp, gun[x:]])
    write_audio(out / 'hero.wav', joined)
    marks = dict(clip_start=(len(pre) - x) / RATE)
    marks['cut'] = marks['clip_start'] + w1 - w0
    marks['clip_end'] = marks['cut'] + g1 - g0
    (out / 'hero.json').write_text(json.dumps(marks, indent=1))
    beds = read_audio(CACHE / 'film' / 'beds.wav')
    write_audio(out / 'beds.wav', beds)


def takes(args):
    sys.path.insert(0, str(HERE))
    from stage import Stage
    from takes import TAKES
    log('building the app (cargo build --release)')
    run(['cargo', 'build', '--release', '--quiet'], cwd=REPO)  # so the takes show the app as it is now
    sounds(args)
    names = args.names or list(TAKES)
    out = CACHE / 'takes'
    out.mkdir(parents=True, exist_ok=True)
    with Stage(APP) as stage:
        for name in names:
            spec = TAKES[name]
            log(f'take {name}')
            for attempt in range(3):
                try:
                    film_take(stage, name, spec, out)
                    break
                except Exception as e:
                    log(f'take {name} failed ({e}); again')
                    stage.quit_app()
                    if attempt == 2:
                        print(stage.app_log()[-3000:])
                        raise


def film_take(stage, name, spec, out):
    sound = spec['sound']
    if isinstance(sound, tuple):
        bed, film_t = sound
        first = EXCERPTS[bed][0]
        wav, offset = CACHE / 'sounds' / f'{bed}.wav', film_t - first
    else:
        wav, offset = CACHE / 'sounds' / f'{sound}.wav', 0.0
    length = spec['length']
    if length == 'sound':
        length = spec['play_at'] + duration(wav) - offset + 0.5
    stage.launch_app(spec['settings'])
    player = None
    events = []
    try:
        if spec['play_at'] < 0:
            player = stage.play(wav, offset)
            time.sleep(-spec['play_at'])
        stop = stage.record(out / name)
        t0 = time.time()
        pending = sorted(spec['actions'])
        play_t = None
        while True:
            now = time.time() - t0
            if player is None and now >= spec['play_at']:
                player, play_t = stage.play(wav, offset), time.time()
            if pending and now >= pending[0][0]:
                at, what, *a = pending.pop(0)
                ev = dict(what=what, t=time.time())
                if what == 'click':
                    ev.update(x=a[0], y=a[1], label=a[2])
                    stage.click(a[0], a[1])
                elif what == 'scroll':
                    ev.update(x=a[0], y=a[1], notches=a[2])
                    stage.scroll(a[0], a[1], a[2])
                elif what == 'drag':
                    ev.update(x=a[0], y=a[1], x1=a[2], seconds=a[3])
                    stage.drag(a[0], a[1], a[2], a[3])
                elif what == 'key':
                    ev.update(key=a[0])
                    stage.key(a[0])
                events.append(ev)
                continue
            if now >= length:
                break
            time.sleep(0.01)
        starts = stop()
    finally:
        if player and player.poll() is None:
            player.terminate()
        stage.quit_app()
    (out / f'{name}.json').write_text(json.dumps(dict(
        video_start=starts['video'], audio_start=starts['audio'], length=length, play=str(wav.name), play_offset=offset,
        play_start=play_t, events=events), indent=1))


def prepare(_args):
    import numpy as np
    sys.path.insert(0, str(HERE))
    from takes import TAKES
    (PUBLIC / 'takes').mkdir(parents=True, exist_ok=True)
    film = CACHE / 'film'
    data = dict(takes={})

    # The film clip for the hero: the whisper, a hard cut, the gunfight.
    w0, w1, g0, g1 = hero_parts()
    ww, gg = EXCERPTS['whisper'][0], EXCERPTS['gunfight'][0]
    log('film clip')
    ffmpeg('-i', film / 'whisper.mp4', '-i', film / 'gunfight.mp4', '-filter_complex',
           f'[0:v]trim=start={w0 - ww:.6f}:end={w1 - ww:.6f},setpts=PTS-STARTPTS[a];'
           f'[1:v]trim=start={g0 - gg:.6f}:end={g1 - gg:.6f},setpts=PTS-STARTPTS[b];'
           '[a][b]concat=n=2:v=1:a=0[v]',  # full size (1920x800): the promo shows it full width
           '-map', '[v]', '-r', FPS_FILM, '-c:v', 'libx264', '-crf', '14', '-pix_fmt', 'yuv420p', PUBLIC / 'film.mp4')

    # The takes, as the video shows them.
    for name in TAKES:
        log(f'take {name}')
        ffmpeg('-i', CACHE / 'takes' / f'{name}.mkv', '-an', '-c:v', 'libx264', '-crf', '12', '-preset', 'medium',
               '-pix_fmt', 'yuv420p', PUBLIC / 'takes' / f'{name}.mp4')
        t = json.loads((CACHE / 'takes' / f'{name}.json').read_text())
        v0 = t['video_start']
        # What the app played during the take, from the start of its video.
        sound = read_audio(CACHE / 'takes' / f'{name}.wav')
        skip = round((v0 - t['audio_start']) * RATE)
        sound = sound[skip:] if skip >= 0 else np.concatenate([np.zeros((-skip, 2), 'f4'), sound])
        write_audio(PUBLIC / 'takes' / f'{name}.wav', sound)
        events = []
        for e in t['events']:
            e = dict(e, t=round(e['t'] - v0, 3))
            events.append(e)
        data['takes'][name] = dict(src=f'takes/{name}.mp4', duration=round(duration(PUBLIC / 'takes' / f'{name}.mp4'), 3),
                                   events=events)

    # Loudness: the film as released (what was played) and through the app (what it played).
    log('loudness')
    marks = json.loads((CACHE / 'sounds' / 'hero.json').read_text())
    t = json.loads((CACHE / 'takes' / 'hero.json').read_text())
    played_path, rec_path = CACHE / 'sounds' / 'hero.wav', CACHE / 'takes' / 'hero.wav'
    played, recorded = read_audio(played_path), read_audio(rec_path)
    lag = find_lag(played, recorded) / RATE
    m_orig, m_proc = momentary(played_path), momentary(rec_path)
    c0, cut, c1 = marks['clip_start'], marks['cut'], marks['clip_end']
    steps = int(round((c1 - c0) * 10)) + 1
    orig = [round(loudness_at(m_orig, c0 + i / 10), 1) for i in range(steps)]
    proc = [round(loudness_at(m_proc, lag + c0 + i / 10), 1) for i in range(steps)]

    # The sound of the clip for the promo: as released, and as the app played it,
    # both from the clip's start, at one gain that keeps the louder below -1 dBFS.
    (PUBLIC / 'audio').mkdir(parents=True, exist_ok=True)
    n = round((c1 - c0 + HERO['tail']) * RATE)
    released = played[round(c0 * RATE):][:n]
    through = recorded[round((lag + c0) * RATE):][:n]
    gain = min(1.0, 10 ** (-1 / 20) / max(np.abs(released).max(), np.abs(through).max()))
    write_audio(PUBLIC / 'audio' / 'released.wav', released * gain)
    write_audio(PUBLIC / 'audio' / 'through.wav', through * gain)

    def part(path, shift):
        return dict(whisper=integrated(path, shift + c0, shift + cut), gunfight=integrated(path, shift + cut, shift + c1))

    stats = dict(orig=part(played_path, 0.0), proc=part(rec_path, lag))
    for s in stats.values():
        s['jump'] = round(s['gunfight'] - s['whisper'], 1)
    film_at = t['audio_start'] + lag + c0 - t['video_start']  # where the clip starts in the take's video

    # Subtitles within the clip, in clip seconds.
    subs = []
    srt = (film / 'en.srt').read_text(encoding='utf-8-sig').replace('\r', '')
    for m in re.finditer(r'(\d+):(\d+):(\d+)[,.](\d+)\s*-->\s*(\d+):(\d+):(\d+)[,.](\d+)\n(.*?)(?:\n\n|\Z)', srt, re.S):
        g = m.groups()
        a = int(g[0]) * 3600 + int(g[1]) * 60 + int(g[2]) + int(g[3]) / 1000
        b = int(g[4]) * 3600 + int(g[5]) * 60 + int(g[6]) + int(g[7]) / 1000
        for p0, p1, at in ((w0, w1, 0.0), (g0, g1, w1 - w0)):
            if a >= p0 - 0.1 and b <= p1 + 0.3:
                subs.append([round(a - p0 + at, 2), round(min(b, p1) - p0 + at, 2), ' '.join(g[8].split())])

    data['hero'] = dict(take='hero', filmAt=round(film_at, 3), clipLen=round(c1 - c0, 3), cutAt=round(cut - c0, 3),
                        orig=orig, proc=proc, stats=stats, subtitles=subs)
    DATA.parent.mkdir(parents=True, exist_ok=True)
    DATA.write_text(json.dumps(data, indent=1))
    o, p = stats['orig'], stats['proc']
    log(f"as released: whisper {o['whisper']} LUFS, gunfight {o['gunfight']} LUFS, jump {o['jump']} dB")
    log(f"through the app: whisper {p['whisper']} LUFS, gunfight {p['gunfight']} LUFS, jump {p['jump']} dB")


def node_ready():
    if not (VIDEO / 'node_modules').exists():
        log('installing the video tools (npm ci)')
        run(['npm', 'ci', '--no-audit', '--no-fund'], cwd=VIDEO)


def browser():
    """A Chrome headless shell to render with. Remotion downloads one if none is found."""
    if os.environ.get('REMOTION_BROWSER'):
        return os.environ['REMOTION_BROWSER']
    for root in ('/opt/pw-browsers', Path.home() / '.cache' / 'ms-playwright'):
        hits = sorted(Path(root).glob('chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell'))
        if hits:
            return str(hits[-1])
    return None


def frames_dir(name):
    return CACHE / 'frames' / name


def render(args):
    node_ready()
    for name in args.names or list(OUTPUTS):
        o = OUTPUTS[name]
        log(f"render {name}: {o['width']} px wide, {o['fps']} fps")
        if is_video(name):
            # Straight to an MP4 with its sound; `encode` has nothing to do.
            out = o['file']
            fmt = ['--codec=h264', f"--crf={o['crf']}", '--x264-preset=slow', '--audio-codec=aac', '--audio-bitrate=160k']
        else:
            out = frames_dir(name)
            shutil.rmtree(out, ignore_errors=True)
            fmt = ['--sequence', '--image-format=png']
        cmd = ['npx', 'remotion', 'render', 'src/index.ts', o['composition'], out, *fmt,
               f"--scale={o['width'] / 1920}", f"--props={json.dumps(dict(fps=o['fps']))}", '--log=error',
               f'--concurrency={max(1, (os.cpu_count() or 2) - 1)}']
        b = browser()
        if b:
            cmd.append(f'--browser-executable={b}')
        run(cmd, cwd=VIDEO)
        if is_video(name):
            log(f"  {out.relative_to(HERE)}: {duration(out):.1f} s, {out.stat().st_size / 1e6:.1f} MB")


def _encode_one(name):
    sys.path.insert(0, str(HERE))
    import webpanim
    o = OUTPUTS[name]
    frames = sorted(frames_dir(name).glob('*.png'))
    n = webpanim.encode([str(f) for f in frames], o['file'], round(1000 / o['fps']), o['quality'])
    return f"{name}: {len(frames)} frames ({n} stored), {len(frames) / o['fps']:.1f} s, {o['file'].stat().st_size / 1e6:.2f} MB"


def encode(args):
    from concurrent.futures import ProcessPoolExecutor
    names = [n for n in args.names or list(OUTPUTS) if not is_video(n)]
    for name in names:
        if not any(frames_dir(name).glob('*.png')):
            raise SystemExit(f'no frames for {name}: run render first')
        log(f"encode {name} -> {OUTPUTS[name]['file'].relative_to(REPO)}")
    if not names:
        return
    with ProcessPoolExecutor(len(names)) as pool:
        for line in pool.map(_encode_one, names):
            log(f'  {line}')


def shot(_args):
    sys.path.insert(0, str(HERE))
    from stage import Stage
    from takes import MOVIE
    with Stage(APP) as stage:
        stage.launch_app(MOVIE)
        stage.screenshot(CACHE / 'shot.png')
    log(f'saved {CACHE / "shot.png"}')


def studio(_args):
    node_ready()
    cmd = ['npx', 'remotion', 'studio', 'src/index.ts']
    b = browser()
    if b:
        cmd.append(f'--browser-executable={b}')
    run(cmd, cwd=VIDEO)


STEPS = dict(fetch=fetch, takes=takes, prepare=prepare, render=render, encode=encode, shot=shot, studio=studio)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('steps', nargs='+', help='all, or one or more of: ' + ', '.join(STEPS))
    ap.add_argument('--only', dest='names', action='append',
                    help='a take (for takes) or an output (render, encode: hero, tour, promo); repeatable')
    args = ap.parse_args()
    steps = ['fetch', 'takes', 'prepare', 'render', 'encode'] if args.steps == ['all'] else args.steps
    CACHE.mkdir(exist_ok=True)
    for step in steps:
        if step not in STEPS:
            raise SystemExit(f'unknown step {step}')
        STEPS[step](args)


if __name__ == '__main__':
    main()
