Evens out the volume of whatever your computer is playing: quiet dialogue comes up, loud scenes
come down. See the [README](https://github.com/prash-p/sounds-good#readme) for the full story.

## Downloads

| System | File | Then |
|---|---|---|
| Linux, x86-64 | `sounds-good-…-linux-x86_64.tar.gz` | Unpack, run `./sounds-good`. Needs PipeWire and a distribution from 2024 or later (Ubuntu 24.04, Fedora 40, Debian 13 or newer). |
| Linux, ARM64 | `sounds-good-…-linux-aarch64.tar.gz` | The same. |
| Windows, x86-64 | `sounds-good-…-windows-x86_64.zip` | Install [VB-CABLE](https://vb-audio.com/Cable/), make *CABLE Input* the default output, run `sounds-good.exe`. |
| macOS 14.2+, Apple silicon and Intel | `sounds-good-…-macos-universal.zip` | Unpack, right-click *Sounds Good* › *Open* the first time (the app is not signed with an Apple developer certificate), allow the system audio permission. |

`SHA256SUMS.txt` lists the checksums of all four.

## Delay, measured

| System | Route | Added delay |
|---|---|---|
| Linux | virtual device inside PipeWire | 1.5 ms |
| macOS | system audio tap, nothing to install | 75–100 ms |
| macOS | through the free BlackHole driver | 26 ms |
| Windows | through VB-CABLE | 110–135 ms |

On Windows the delay is at the point where lip-sync can be seen to be off; a video player's
audio-delay setting can cancel it. The macOS and Windows figures were measured on GitHub's hosted
virtual machines, not on physical computers. Details in the README.
