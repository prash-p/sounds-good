Evens out the volume of whatever your computer is playing: quiet dialogue comes up, loud scenes
come down. See the [README](https://github.com/prash-p/sounds-good#readme) for the full story.

## New in this version

- **Windows: it sets itself up.** Opening Sounds Good sets it up inside Windows' audio engine
  straight away; Windows' permission prompt is the only step, where before there was a *Set it
  up* button to notice first. If you say no, the window keeps that button, and asks again the
  next time Sounds Good starts.
- **Windows: in Settings › Apps.** Sounds Good is now listed under *Settings › Apps › Installed
  apps*, and uninstalling it there takes all of it away: it closes Sounds Good, gives your output
  devices their own effects back, and removes its part in the audio engine and the login item.
  Before, deleting the unpacked folder left the part in the audio engine behind.
- **Coming from 0.4.0:** run the new version. When its window opens, it puts its part of the audio
  engine in place and adds the listing; Windows asks for permission for that.

**Coming from 0.3.0 on Windows?** The window offers the new way: click *Set it up*, then make
your speakers or headphones Windows' output again instead of *CABLE Input* (the window has a
button for the sound settings). VB-CABLE can stay installed, or be removed under *Settings › Apps*.

## Downloads

| System | File | Then |
|---|---|---|
| Linux, x86-64 | `sounds-good-…-linux-x86_64.tar.gz` | Unpack, run `./sounds-good`. Needs PipeWire and a distribution from 2024 or later (Ubuntu 24.04, Fedora 40, Debian 13 or newer). |
| Linux, ARM64 | `sounds-good-…-linux-aarch64.tar.gz` | The same. |
| Windows, x86-64 | `sounds-good-…-windows-x86_64.zip` | Unpack, keep `sounds_good_apo.dll` beside `sounds-good.exe`, and run `sounds-good.exe`: it sets itself up, and Windows asks for permission once. To remove it, uninstall it in *Settings › Apps*. The program is not code-signed yet: if Windows says it protected your PC, choose *More info › Run anyway*. |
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
