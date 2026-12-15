Evens out the volume of whatever your computer is playing: quiet dialogue comes up, loud scenes
come down. See the [README](https://github.com/prash-p/sounds-good#readme) for the full story.

## New in this version

- **Windows without a virtual cable, and without the delay.** Sounds Good now works inside
  Windows' own audio engine, as one of its effects (an audio processing object). Nothing else
  needs installing, and the sound is 1.5 ms late instead of 110–135 ms, as on Linux. The window
  sets it up for you, with one administrator prompt, and *Remove from Windows* takes it out
  again. The cable remains the way on Windows on ARM.
- **Clearer dialogue.** A speech detector (Silero VAD, rewritten in Rust; about 0.3 % of one
  processor core) listens all the time. While someone speaks, the speech range in the centre of
  the sound is raised; with 5.1 or 7.1, the centre channel. The *Dialogue* meter shows it.
- **The leveler follows the dialogue.** It brings speech to the target loudness and leaves the
  music and ambience between lines where the mix put them, instead of turning them up too.
- **Leveling preset.** One volume for videos, adverts and apps one after another, without
  flattening scenes and songs.
- **Automatic presets.** Rules pick the preset by output device, the app playing and the time of
  day: Night on the laptop speakers after 22:00, Gentle on headphones, and so on.
- **Surround on Linux.** The device can take 7.1 and mix it down to stereo with the dialogue
  first, or keep all the channels for a surround system.

## Downloads

| System | File | Then |
|---|---|---|
| Linux, x86-64 | `sounds-good-…-linux-x86_64.tar.gz` | Unpack, run `./sounds-good`. Needs PipeWire and a distribution from 2024 or later (Ubuntu 24.04, Fedora 40, Debian 13 or newer). |
| Linux, ARM64 | `sounds-good-…-linux-aarch64.tar.gz` | The same. |
| Windows, x86-64 | `sounds-good-…-windows-x86_64.zip` | Unpack, keep `sounds_good_apo.dll` beside `sounds-good.exe`, run `sounds-good.exe` and click *Set it up*; Windows asks for permission once. The program is not code-signed yet: if Windows says it protected your PC, choose *More info › Run anyway*. |
| macOS 14.2+, Apple silicon and Intel | `sounds-good-…-macos-universal.zip` | Unpack and move *Sounds Good* to *Applications*. The app is not signed with an Apple developer certificate yet, so the first start has to be allowed once: on macOS 15 and later, open it, close the warning, then *System Settings › Privacy & Security › Open Anyway*; on macOS 14, right-click › *Open*. Then allow the system audio permission. |

`SHA256SUMS.txt` lists the checksums of all four. Each download includes `THIRD-PARTY-NOTICES.md`
for the speech detector's model.

Closing the window keeps the sound processed, with an icon in the notification area, menu bar or
panel to switch it, change the preset, open the window or quit. *Startup and background › Start at
login* has it start with your session.

## Delay

| System | Route | Added delay |
|---|---|---|
| Linux | virtual device inside PipeWire | 1.5 ms |
| Windows | inside Windows' audio engine, nothing else to install | 1.5 ms (by construction) |
| macOS | system audio tap, nothing to install | 75–100 ms |
| macOS | through the free BlackHole driver | 26 ms |
| Windows on ARM | through VB-CABLE | 110–135 ms |

Through VB-CABLE the delay is at the point where lip-sync can be seen to be off; a video player's
audio-delay setting can cancel it. The macOS and VB-CABLE figures were measured on GitHub's
hosted virtual machines, not on physical computers; the route inside Windows' audio engine was
tested there too. Details in the README.
