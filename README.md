# Sounds Good

Evens out the volume of whatever your computer is playing. Quiet dialogue comes up, loud action
scenes and soundtracks come down, and nothing ever jumps out at you, so you can stop riding the
volume control during a film.

It works on the sound of the whole system (browser, video player, games, anything) and adds
1.5 ms of delay, far below anything that can be seen as a lip-sync error.

<img src="docs/screenshot.png" width="330" alt="The Sounds Good window: an on/off switch, three presets, a graph of loudness before and after, and gain meters">

## What it does to the sound

Three stages, in this order:

1. **Leveler.** Measures loudness the way broadcast standards do (ITU-R BS.1770, the "LUFS" scale)
   and slowly turns the volume up or down towards a target. This is the hand on the volume knob.
   It holds still during pauses so the room noise in a quiet scene is not pumped up.
2. **Compressor.** Catches what is too fast for the leveler: a shout, a door slam, the first
   second of a loud scene.
3. **Limiter.** Looks 1.5 ms ahead and guarantees that the output never exceeds the ceiling
   (−1 dBFS), so the gain added by the first two stages can never clip.

Three presets set how hard they work:

| Preset     | For                                                      | Loudness range of a test film (22 LU) |
|------------|----------------------------------------------------------|---------------------------------------|
| **Gentle** | Taking the edge off loud scenes, keeping most dynamics   | 15 LU                                 |
| **Movie**  | Clear dialogue, tamed action. The default                | 8 LU                                  |
| **Night**  | Nearly constant volume: late nights, laptops, small speakers | 4 LU                              |

The window also has a volume control, a target loudness, and a "Fine tuning" section with every
parameter for those who want them. Switching the processing off is click-free and keeps the timing
the same.

## Delay

| System  | How audio is routed                              | Added delay                                   |
|---------|--------------------------------------------------|-----------------------------------------------|
| Linux   | A virtual output device inside PipeWire          | **1.5 ms**, measured to the sample            |
| macOS   | A tap on the output device (macOS 14.2 or later) | 1.5 ms plus what Core Audio adds; see [status](#what-has-been-tested) |
| Windows | Capture from a virtual cable, play on the speakers | roughly 30 ms (expected, not yet measured)   |

The 1.5 ms is the limiter's look-ahead, the one delay that is needed for the result to be clean.
On Linux and macOS, capture and playback happen in the same audio cycle, so there is no buffer
between them at all.

On Windows the sound has to cross from one device to another, which costs two device periods and a
small safety buffer. For scale: viewers start to notice sound that is *late* at around 125 ms
(ITU-R BT.1359), and 30 ms is the delay you get from sitting 10 m from a loudspeaker.

Processing is cheap: a 24-second stereo test file is processed about 480 times faster than real
time on one core of an ordinary machine, which is 0.2 % of one core while playing.

## Getting it

Every push is built for all three systems; the builds are attached to the runs on the repository's
*Actions* tab (`sounds-good-linux-x86_64`, `sounds-good-windows-x86_64`, `sounds-good-macos-arm64`).

To build it yourself you need [Rust](https://rustup.rs) 1.85 or later:

```sh
cargo build --release          # the program is target/release/sounds-good
scripts/bundle-macos.sh        # macOS only: wraps it as "Sounds Good.app"
```

Linux also needs the PipeWire and ALSA headers:
`sudo apt install libpipewire-0.3-dev libasound2-dev libclang-dev pkg-config` (Debian/Ubuntu) or
`sudo dnf install pipewire-devel alsa-lib-devel clang-devel` (Fedora).

## Setting it up

### Linux

Start it. That is all: an output device called "Sounds Good" appears and becomes the default, and
everything that plays goes through it to the speakers or headphones you were using. When you quit,
your previous default device comes back.

This needs PipeWire, which every current desktop distribution uses. The system volume keys keep
working as usual: they control the "Sounds Good" device, and the leveler is not fooled by them.

### macOS (14.2 or later)

Start it, and allow it when macOS asks whether Sounds Good may record system audio. If you said no
or were never asked: *System Settings › Privacy & Security › Screen & System Audio Recording ›
System Audio Recording Only*. If you start the bare `sounds-good` program from a terminal, it is
the terminal application that needs this permission.

Nothing is installed and your output device stays what it was. While it runs, macOS may show its
indicator that system audio is being captured; nothing is recorded or leaves the program.

A copy of the app downloaded from the Actions tab is not signed with an Apple developer
certificate, so the first time it has to be opened with right-click › *Open*.

### Windows

Windows has no way for a program to step into the path between applications and the speakers
without installing an audio driver, so one small extra piece is needed: a virtual audio cable.

1. Install [VB-CABLE](https://vb-audio.com/Cable/) (free) and restart.
2. In Windows sound settings, make **CABLE Input** the default output device.
3. Start Sounds Good. It finds the cable by itself and plays the processed sound on your first
   real output device. If that is the wrong one (a monitor without speakers, for instance), pick
   the right one under *Devices and routing*.

The Windows volume keys now act on the cable rather than on your speakers, so use the *Volume*
slider in the window or the volume control of the speakers themselves.

Instead of a cable you can use any output device you are not listening to: make it the default and
select it under *Devices and routing › Capture from*.

## Using it

Run it without arguments for the window. Settings are saved as you change them.

There is also a command line:

```text
sounds-good run [--preset gentle|movie|night] [--route auto|pipewire|tap|devices]
                [--capture ID] [--output ID] [--quiet]
                               process system audio without a window, until Ctrl-C
sounds-good devices            list the routes and devices on this system
sounds-good process IN.wav OUT.wav [--preset NAME]
                               process a file and report loudness, range and peak before and after
sounds-good config-path        print where the settings file is
```

`RUST_LOG=info` (or `debug`) makes it say more about what it is doing.

## What has been tested

It is worth being exact about this, because audio routing is different on every system and only
one of the three could be run where this was developed.

**Linux: tested end to end.** `tests/e2e/linux-pipewire.sh` starts a private PipeWire session and
checks that the device appears and becomes the default, that sound arrives exactly 72 samples
(1.5 ms) later than without the program, that quiet sound is raised and loud sound is lowered with
the peak at the ceiling, and that the previous default is restored on exit. It runs in CI on every
push. System volume and mute, switching output devices, restarting the PipeWire daemon while
running, and the two-device route were tested by hand.

**All systems: the signal processing and the plumbing around it.** About a hundred unit tests
cover the loudness measurement against the standard's reference values, the limiter's guarantee
for hostile input at every look-ahead and sample rate, click-free bypass, the clock-drift
compensation between two devices (simulated for two minutes with clocks 300 ppm apart: no
dropouts, no discontinuities), and the handling of Core Audio buffer lists. They run in CI on
Linux, Windows and macOS.

**Windows and macOS: built and unit-tested in CI, not listened to.** The Windows route uses the
same two-device code that was tested on Linux, on top of [cpal](https://github.com/RustAudio/cpal)'s
WASAPI backend. The macOS route is written against Apple's documented process-tap API and follows
the construction used by other pass-through tools
([FineTune](https://github.com/ronitsingh10/FineTune),
[AudioCap](https://github.com/insidegui/AudioCap)), but no one has heard it run yet. If something
is off on either system, `sounds-good run` with `RUST_LOG=debug` shows where it stops.

## If something is wrong

- **No sound at all (macOS).** The permission is missing; see above. Quitting the program brings
  the normal sound back.
- **Sound is unprocessed (Windows).** Windows is not playing to the cable. Check that *CABLE Input*
  is the default output.
- **Echo or doubled sound (Windows).** "Listen to this device" is switched on for the cable in the
  Windows recording settings. Switch it off; Sounds Good does that job.
- **Crackling on the two-device route.** Raise *Safety buffer* under *Devices and routing* a
  little. The status line counts dropouts.
- **Linux without PipeWire.** Choose the *Between two devices* route and capture from the monitor
  source of your output.

## How the code is organised

```text
crates/dsp   the signal processing: no dependencies, no unsafe code, no allocation while running
crates/app   routing, settings, command line and window
  backend/pipewire.rs   Linux: virtual sink and output stream driven in the same graph cycle
  backend/tap.rs        macOS: process tap and output device in one private aggregate device
  backend/devices.rs    any system: capture device to playback device
  bridge.rs             lock-free ring and drift-compensating resampler for the two-device route
```

```sh
cargo test                        # unit tests
tests/e2e/linux-pipewire.sh       # Linux end-to-end test (needs pipewire, wireplumber, pipewire-pulse)
cargo clippy --all-targets
```

## Licence

MIT. See [LICENSE](LICENSE).
