# The README's animations, and the promo

[`docs/demo.webp`](../demo.webp) (about 13 s, at the top of the README),
[`docs/tour.webp`](../tour.webp) (about 50 s, further down) and a promo video
with sound (`cache/sounds-good.mp4`, about 40 s, not committed) are made entirely by
the code here. The real app is filmed in a private, headless Linux desktop
while a film plays through it. The animation around it is
[Remotion](https://www.remotion.dev) (React). Every word on screen and every
number comes from code or from measurements.

```sh
cd docs/demo
python3 make.py all      # everything, from nothing: about 15 minutes
```

## Changing something

| To change                                    | Edit                                          | Then run                                  |
|----------------------------------------------|-----------------------------------------------|-------------------------------------------|
| Any word on screen                           | `video/src/content.ts`                        | `make.py render encode`                   |
| Timing, layout, camera moves                 | `video/src/Hero.tsx`, `Tour.tsx`, `Promo.tsx` | `make.py render encode`                   |
| The opening: film, meters, the blast, result | `video/src/opening.tsx` (hero and promo)      | `make.py render encode`                   |
| Colours, typefaces, text sizes               | `video/src/theme.ts`                          | `make.py render encode`                   |
| Size, frame rate, quality of each output     | `OUTPUTS` in `make.py`                        | `make.py render encode`                   |
| What the app does in a take (clicks, scrolls) | `TAKES` in `takes.py`                        | `make.py takes --only NAME prepare render encode` |
| The app itself (a new version)               | the app's code                                | `make.py takes prepare render encode`     |
| Which moments of the film the hero plays     | `HERO` in `make.py`                           | `make.py takes --only hero prepare render encode` |

`prepare` prints the jumps in loudness it measured. The alt text of `docs/demo.webp` in the
top-level README quotes them, so update it when they change.

To try changes to the animation live, run `python3 make.py studio`. It opens
Remotion's editor in a browser, which reloads on every save. Add `--only hero`,
`--only tour` or `--only promo` to `render` or `encode` to do just one of them.

The promo plays the opening twice with sound: first the film as released, then,
after the app's switch flips on, what the app played. Then come a few seconds
of each feature, with what the app played during that take. It is kept under
10 MB (`crf` in `OUTPUTS`), the largest video GitHub takes on a free plan. Drop
it into an issue or into the README in GitHub's web editor to get a player with
sound.

`npm run check` in `video/` type-checks the animations' code.

Coordinates in `takes.py` are pixels of the app's window at scale 2. If the
window's layout changes, `python3 make.py shot` saves a screenshot
(`cache/shot.png`) to read new ones from.

## The steps

Each step keeps its results in `cache/` (and `video/public/`, `video/src/data.gen.json`),
none of which is committed, and the next step starts from them.

1. **fetch** downloads the parts of the film it uses (about 50 s of picture and
   two minutes of sound, by seeking into the files on media.xiph.org) and its
   subtitles.
2. **takes** builds the app (`cargo build --release`), starts a private desktop
   (`stage.py`: its own Xvfb display, D-Bus, PipeWire and WirePlumber, with a
   fake output device called "Speakers"; nothing touches your own session)
   and films each take in `takes.py`. The film is played with mpv into the
   app, which processes it like any other app's sound. The window and the
   app's processed output are recorded.
3. **prepare** cuts the hero's film clip and converts the takes for the
   animation. It measures the loudness of the clip as released and as the app
   played it (EBU R128: momentary loudness for the meters, integrated loudness
   of the whisper and of the gunfight for the "+19 dB" and "+6 dB"), aligns
   the two recordings by cross-correlation, and writes it all to
   `video/src/data.gen.json`. It also cuts the sound for the promo: the clip as
   released and as the app played it, and what the app played in each take.
4. **render** draws every frame with Remotion (`video/`) at the size and frame
   rate in `OUTPUTS`. The promo is rendered straight to an MP4 with its sound.
5. **encode** makes the animated WebP files in `docs/` with `webpanim.py`.
   Unlike `img2webp`, it never lets slow changes such as fades leave stale
   patches behind; see its docstring.

## What it needs

- **Linux** for `takes`: the app's build dependencies (as in
  `.github/workflows/ci.yml`), and the programs the desktop runs. On Debian or
  Ubuntu:

  ```sh
  sudo apt-get install libpipewire-0.3-dev libasound2-dev libclang-dev pkg-config \
    pipewire pipewire-bin pipewire-pulse wireplumber pulseaudio-utils dbus \
    xvfb xdotool mpv ffmpeg libgl1-mesa-dri
  ```

  The other steps work wherever the earlier ones' results are in `cache/`.
- **Python 3** with numpy and Pillow (`pip install numpy pillow`).
- **Node.js 18 or later**; `render` runs `npm ci` in `video/` the first time.
  Remotion uses a Chrome headless shell from Playwright if one is installed
  (or the one in `REMOTION_BROWSER`), and downloads one otherwise.
- **Network** for `fetch` (media.xiph.org) and for npm.

## Files

- `make.py`: the steps above, and the film's excerpts and hero clip (`EXCERPTS`, `HERO`).
- `stage.py`: the headless desktop, and the mouse and keyboard.
- `takes.py`: what the app does, and hears, in each take.
- `webpanim.py`: the WebP encoder.
- `video/src/`: the animations. `Hero.tsx`, `Tour.tsx` and `Promo.tsx` are the
  three compositions; `content.ts` holds the words; `theme.ts` the look;
  `app.tsx` shows a take with a camera, spotlights and a drawn pointer that
  replays the take's clicks; `film.tsx` the film clip, at any moment and
  shaken by the blast; `opening.tsx` the line above the film, the loudness
  meters, the app's switch and the jumps in loudness.

The film is *Tears of Steel*, (CC) Blender Foundation | mango.blender.org,
under [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/). Remotion has
its own licence, free for individuals and small teams:
[remotion.dev/license](https://www.remotion.dev/license).
