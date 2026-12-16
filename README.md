# Sounds Good

<img src="docs/demo.webp" width="100%" alt="Demo: a film's whispered dialogue, then a gunfight. Live loudness meters under the film show the gunfight slamming in 19 dB louder as released, while through Sounds Good the jump is only 6 dB.">

<sub>Film: <i>Tears of Steel</i>, (CC) Blender Foundation, <a href="https://creativecommons.org/licenses/by/3.0/">CC BY 3.0</a>.</sub>

Evens out the volume of whatever your computer is playing. Quiet dialogue comes up and stands out
from the music and effects around it, loud action scenes and soundtracks come down, and nothing
ever jumps out at you, so you can stop riding the volume control during a film.

It works on the sound of the whole system (browser, video player, games, anything). The
processing itself delays the sound by 1.5 ms. On Linux and Windows that is all there is; on macOS
the operating system adds a good deal more on the way through, see [Delay](#delay).

<img src="docs/tour.webp" width="100%" alt="A tour of the app: clicking through the four presets, raising the dialogue boost under Fine tuning, rules that pick a preset by output device, app and time of day, the surround sound setting on Linux, the stages the sound goes through, and the systems it runs on.">

## What it does to the sound

It listens for speech all the time, with a small neural network: the
[Silero](https://github.com/snakers4/silero-vad) voice activity detector, version 6, rewritten in
plain Rust so that nothing else needs installing (it agrees with the original to 0.001 and takes
about 0.3 % of one processor core). What it hears steers the four stages the sound goes through:

1. **Dialogue enhancement.** While someone speaks, the range that carries speech (around 2 kHz) is
   raised in the centre of the stereo image, where films and videos put their dialogue, and the
   sides are lowered a little. With 5.1 or 7.1 sound the centre channel is raised instead. Nothing
   changes while nobody speaks, and the change fades in and out. Measured with music and speech
   mixed at the same loudness, a boost of 4 dB (the Movie preset) lifts the speech 1.6 dB above
   the music on a wide stereo mix, 9 dB lifts it 4.4 dB; music mixed to the centre gains less.
2. **Leveler.** Measures loudness the way broadcast standards do (ITU-R BS.1770, the "LUFS" scale)
   and slowly turns the volume up or down towards a target. This is the hand on the volume knob.
   It holds still during pauses so the room noise in a quiet scene is not pumped up. *Following
   the dialogue* (on in every preset), it brings the dialogue to the target and leaves the music,
   ambience and room tone between the lines where the mix put them relative to the dialogue,
   instead of turning those up to the target too. Loud effects between lines come down to the
   level of the dialogue (Movie, Night) or a few dB above it (Gentle, Leveling).
3. **Compressor.** Catches what is too fast for the leveler: a shout, a door slam, the first
   second of a loud scene.
4. **Limiter.** Looks 1.5 ms ahead and guarantees that the output never exceeds the ceiling
   (−1 dBFS), so the gain added by the earlier stages can never clip.

Four presets set how hard they work:

| Preset       | For                                                                     | Loudness range of a test film (22 LU) |
|--------------|-------------------------------------------------------------------------|---------------------------------------|
| **Leveling** | One volume for videos, adverts and apps one after another; scenes and songs keep their own ups and downs | left as it is   |
| **Gentle**   | Taking the edge off loud scenes, keeping most dynamics                  | 16 LU                                 |
| **Movie**    | Clear dialogue, tamed action. The default                               | 9 LU                                  |
| **Night**    | Nearly constant volume: late nights, laptops, small speakers            | 5 LU                                  |

Leveling turns slowly and has no compressor: two videos 12 dB apart end up within 3 dB of each
other, while loud and soft phrases 8 dB apart within each keep more than 6 dB of that. On 14 minutes of a real
film (*His Girl Friday*, 1940), Movie took the loudness range from 8.6 to 5.6 LU and Leveling to
7.9 LU, and the speech detector heard speech in 80 % of it.

The window also has a volume control, a target loudness, and a "Fine tuning" section with every
parameter for those who want them, including how much the dialogue is raised. A *Dialogue* meter
lights up while speech is heard and shows the boost. Switching the processing off is click-free
and keeps the timing the same. The presets can also be picked automatically, by the device the
sound plays on, the app playing and the time of day: see [Automatic presets](#automatic-presets).

## Delay

How much later the sound arrives with Sounds Good in the path than without it. The figures were
measured by playing clicks and recording what reaches the output device, except the one for
Windows' audio engine, which follows from how that route works (see below):

| System  | How audio is routed                                     | Added delay            |
|---------|---------------------------------------------------------|------------------------|
| Linux   | A virtual output device inside PipeWire                 | **1.5 ms**, exact to the sample |
| Windows | Inside Windows' audio engine (nothing else to install)  | **1.5 ms**             |
| macOS   | A tap on the output device (nothing to install)         | **75–100 ms**          |
| macOS   | Through the BlackHole loopback driver                   | **26 ms**              |
| Windows | Through the VB-CABLE virtual cable (ARM computers)      | 110–135 ms             |
| Linux   | Between two devices (only needed without PipeWire)      | 28–30 ms               |

The 1.5 ms is the limiter's look-ahead, the one delay that is needed for the result to be clean.
Everything above that is time the sound spends in the operating system on its way to the program
and back:

- **Linux.** Capture and playback run in the same PipeWire cycle. Nothing is added.
- **Windows, audio engine.** The processing runs inside Windows' audio engine, as one of its
  effects, on the same buffer in the same cycle: it adds its look-ahead and nothing else. It
  tells Windows that delay, and reports it to the window (`sounds-good apo status` shows it). It
  has not been measured with clicks: on the test machine, the cable the sound is recorded from
  varies by more than 1.5 ms from one start to the next.
- **macOS, tap.** Core Audio hands a tap's sound over late and plays the result late (it reports
  1024 frames of safety margin each way). The figure changes from start to start and with the
  player, most often landing near 89 ms; neither a smaller buffer of ours nor a different kind of
  tap moves it much.
- **macOS, BlackHole.** The sound crosses from one device to another, which costs a few short
  buffers. This is the faster way on a Mac, at the price of installing a driver.
- **Windows, cable.** Of the 110–135 ms, a little over 100 ms are spent in the virtual cable and
  in Windows' own buffers before and after the program (measured with nothing in between: about
  60 ms inside the cable, 35 ms of output buffer, 10 ms of input buffer). The program's share is
  about 22 ms. Sounds Good takes this way only where the audio engine route is not possible
  (Windows on ARM), or when it is chosen.

For scale: viewers start to notice sound that is *late* at around 125 ms and sound that is *early*
at around 45 ms (ITU-R BT.1359), and 30 ms is the delay of sitting 10 m from a loudspeaker. So
Linux, Windows' audio engine and the BlackHole route are far on the safe side, the macOS tap is
under the threshold but not by a wide margin, and **the Windows cable is at the threshold:
lip-sync can be visibly off there.** A video player with an audio-delay setting can cancel it
exactly (VLC: *Tools › Track Synchronization*, mpv: `--audio-delay=-0.12`, IINA: *Audio › Audio
Delay*); a browser cannot.

The macOS and Windows cable figures come from the virtual machines the tests run on (see
[What has been tested](#what-has-been-tested)), not from a physical Mac or PC. The parts that
dominate them are in the operating system and the drivers, so real machines should be close, but
that has not been measured. `tests/e2e/` has the scripts to repeat the measurement on your own.

Processing is cheap: a 24-second stereo test file is processed about 480 times faster than real
time on one core of an ordinary machine, which is 0.2 % of one core while playing.

## Getting it

Ready-made builds are on the [Releases](https://github.com/prash-p/sounds-good/releases) page:
Linux (x86-64 and ARM64; Ubuntu 24.04, Fedora 40, Debian 13 or newer), Windows (x86-64) and
macOS 14.2 or later (one app for Apple silicon and Intel). Every push to `main` is also built by CI; those builds are attached to the runs on the
*Actions* tab.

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

**Surround sound.** Normally the device is stereo, so a player mixes a film's 5.1 or 7.1 sound
down to stereo before Sounds Good gets it, and the centre channel, which carries the dialogue,
ends up 3 dB down like everything else. Under *Devices and routing › Surround sound* the device
can take 7.1 instead, and then

- *Mix it down to stereo, dialogue first* mixes it down here, with the centre at full level (the
  surround channels 3 dB down, the LFE 6 dB down), before processing: dialogue comes out 3 dB
  clearer against the rest before the dialogue enhancement even starts. For stereo speakers and
  headphones.
- *Keep it, for a surround system* processes all the channels and plays them on as they are,
  with the dialogue enhancement raising the centre channel. For a 5.1 or 7.1 system.

Stereo played into the 7.1 device arrives on its front pair only and comes out unchanged, unless
PipeWire was set up to spread stereo over all the channels (upmixing, off by default since
PipeWire 0.3.68).

### macOS (14.2 or later)

There are two ways. The first needs nothing installed; the second has a third of the delay.

**Without installing anything.** Start it, and allow it when macOS asks whether Sounds Good may
record system audio. If you said no or were never asked: *System Settings › Privacy & Security ›
Screen & System Audio Recording › System Audio Recording Only*. If you start the bare
`sounds-good` program from a terminal, it is the terminal application that needs this permission.
Your output device stays what it was. While it runs, macOS may show its indicator that system
audio is being captured; nothing is recorded or leaves the program.

**With less delay, through BlackHole.**

1. Install [BlackHole 2ch](https://existential.audio/blackhole/) (free; `brew install --cask
   blackhole-2ch`).
2. In *System Settings › Sound*, make **BlackHole 2ch** the output.
3. Start Sounds Good and allow the microphone permission it asks for (to macOS, listening to
   BlackHole is listening to a microphone). It sees that the system plays into a loopback device,
   captures that and plays on your first real output device; pick another under *Devices and
   routing* if that is the wrong one.

The volume keys now act on BlackHole rather than on your speakers. Sounds Good reads BlackHole's
volume and applies it to what it plays, after the processing, so the keys keep working as a volume
control and the leveler does not turn a change back up. (Should your loopback device have no volume
control, the keys do nothing; use the *Volume* slider in the window.) To go back, make your
speakers the output again.

**The first start.** A downloaded copy of the app is not yet signed with an Apple developer
certificate, so macOS refuses to open it the first time ("Apple could not verify…"). How to let
it through depends on the version:

- **macOS 15 (Sequoia) and later.** Try to open it once and close the warning with *Done*. Then
  go to *System Settings › Privacy & Security*, scroll down to *Security*, click *Open Anyway*
  next to the line about Sounds Good, and confirm with your password. (Right-click › *Open*,
  which used to do this, no longer does since macOS 15.)
- **macOS 14.** Right-click the app › *Open*, then *Open* in the dialog.

Either way this is needed once; after that it opens normally. If you prefer the terminal,
`xattr -dr com.apple.quarantine "/Applications/Sounds Good.app"` does the same.

### Windows

Sounds Good works inside Windows' own audio engine. It adds itself to the effects of your output
devices, the way an equalizer or the "sound enhancements" of a sound card's maker do (Windows calls
such an effect an *audio processing object*, or APO). Nothing else needs installing, and the sound
is 1.5 ms later than without it, as on Linux.

1. Unpack the zip file and run `sounds-good.exe`. Keep `sounds_good_apo.dll` in the same folder:
   it is the part that goes into the audio engine.
2. The window sets Sounds Good up in the audio engine by itself. Windows asks for permission,
   once, and the sound stops for a moment while Windows restarts its audio.

If you say no, nothing is processed: the window then has a *Set it up* button for when you are
ready, and asks again the next time Sounds Good starts.

The program is not yet signed with a code-signing certificate, so the first time Windows may show
"Windows protected your PC". Click *More info*, then *Run anyway*.

What setting it up does:

- copies `sounds_good_apo.dll` to `C:\Program Files\Sounds Good` and registers it with Windows;
- adds it to the effects of every output device (speakers, headphones, HDMI, …), but not to
  virtual cables. Where a device already has an effect of its maker's in that place, Sounds Good
  runs that effect right after itself, so nothing is lost. What it changes is recorded, so that
  removing it puts back exactly what was there;
- makes `C:\ProgramData\Sounds Good`, where the window and the audio engine exchange settings and
  meters;
- copies `sounds-good.exe` next to the DLL, and lists Sounds Good in *Settings › Apps › Installed
  apps*.

To take it all away, uninstall Sounds Good there like any other app (or run `sounds-good
uninstall`). That closes Sounds Good, puts the devices' effects back as they were, removes
everything listed above and the login item, and says when it is done; the folder you unpacked
Sounds Good into can then be deleted. *Devices and routing › Remove from Windows* in the window
(or `sounds-good apo uninstall`) takes it out of the audio engine the same way while the program
stays, to go back to the cable for instance. Removed from the window, it is set up again only when
you click *Set it up*.

The sound is processed while the app runs, in the window or in the notification area. While it
does not run, the sound passes through unchanged (still 1.5 ms later). Windows' sound settings
choose which device plays, as always, and the volume keys work as usual: Windows applies the
volume after its effects, so after the processing.

A device added later (a USB headset, Bluetooth headphones) needs setting up too. When Windows
plays on one that is not set up, the window says so and has a button for it. *Devices and
routing* lists the output devices and where Sounds Good is set up.

Good to know:

- **Audio enhancements.** Windows loads effects only for a device whose *Audio enhancements* are
  on (in *Settings › System › Sound*, under the device). Where they were off, setting up switches
  them on for Sounds Good and takes the device's own effects out, so that those stay off; removing
  it puts all of that back.
- **Driver updates** can rewrite a device's effects and take Sounds Good out. The window then says
  so and offers to set it up again.
- **Updating Sounds Good.** Unpack the new version and run it. If the old one is running, in the
  notification area for instance, it quits and the new one takes its place (a version before 0.4.1
  cannot be asked to: quit that one first). When its window opens, it puts its own part of the
  audio engine in place; Windows asks for permission again for that. If it starts at login, it now
  starts the new version.
- **Exclusive mode.** A program that takes a device for itself (some music players' "WASAPI
  exclusive" or ASIO output) bypasses Windows' audio engine with all its effects, this one
  included.
- **Calls and raw sound.** Sounds Good processes the mix of ordinary playback. Some drivers give
  calls, or sound that is to stay unprocessed ("raw"), a separate path through the audio engine;
  on those devices, programs that ask for it (some voice-chat apps, some audio tools) pass by
  Sounds Good.
- **One setting for everyone.** The processing follows the last Sounds Good window started on the
  computer, whoever started it.
- **Windows on ARM.** The download is built for Intel and AMD processors, and the audio engine of
  an ARM computer cannot load its component. There, Sounds Good uses the cable described below.

#### Through a virtual cable (the earlier way)

Before the audio engine route, Sounds Good needed a virtual audio cable, and it still works that
way (choose *Between two devices* under *Devices and routing*). It is far slower: see
[Delay](#delay).

1. Install [VB-CABLE](https://vb-audio.com/Cable/) (free) and restart.
2. In Windows sound settings, make the cable's playback end the default output device. It is
   called **CABLE Input**.
3. Start Sounds Good. It listens at the cable's other end (**CABLE Output**) and plays the
   processed sound on your first real output device. If that is the wrong one (a monitor without
   speakers, for instance), pick the right one under *Devices and routing*.

The Windows volume keys then act on the cable rather than on your speakers. Sounds Good reads the
cable's volume and applies it to what it plays, after the processing, so the keys keep working as
a volume control. (Without that, Windows would turn the sound down before it reaches the program
and the leveler would turn most of it back up.)

**Coming from the cable?** As long as the cable is Windows' output and the audio engine route is
not set up, *Automatic* keeps using the cable, and the window offers the new way. Once that is set
up, make your speakers or headphones Windows' output again (the window has a button for the sound
settings). VB-CABLE can stay installed, or be removed under *Settings › Apps*.

Instead of a cable you can try any output device you are not listening to: make it the default
and select it under *Devices and routing › Capture from*, where it appears with "(what it plays)".
This way of capturing gave silence on the one machine it was tried on (with the cable's playback
end), so treat it as an experiment.

## Using it

Run it without arguments for the window. Settings are saved as you change them.

**Closing the window does not stop it.** The sound stays processed, and an icon stays in the
notification area by the clock (Windows; perhaps behind the ^ arrow), in the menu bar (macOS) or
in the panel (Linux). Its menu switches the processing on and off, picks a preset, opens the
window and quits. Opening Sounds Good again also brings the window back; it never runs twice.
Opening another version, or a copy in another folder, replaces the one running instead: that is
how an update starts. To stop it, use *Quit*: in the icon's menu, at the bottom of the window, or
⌘Q on macOS. If you would rather have the window's close button quit, untick *Startup and
background › Keep processing when the window is closed*.

*Startup and background › Start at login* starts it whenever you log in, processing, with only the
icon showing. Your system lists it with the others that start at login, and you can switch it off
there too: on Windows in Task Manager's *Startup apps*, on macOS under *System Settings › General ›
Login Items* (move the app to Applications first), on Linux in your desktop's startup settings
(it is `~/.config/autostart/sounds-good.desktop`). When you update by unpacking the new version
somewhere else, the login item follows: each time Sounds Good starts, it points the login item at
the copy that is running, and leaves it switched on or off as it was.

On Linux the icon needs a desktop that shows apps' icons in its panel. KDE, Cinnamon, Xfce, MATE,
Budgie and Ubuntu's GNOME do; for GNOME elsewhere install the *AppIndicator and KStatusNotifierItem
Support* extension. Without such a panel, open Sounds Good again to get the window back.

### Automatic presets

Under *Automatic presets*, rules pick the preset by what is going on. A rule has a preset and up to
three conditions, all of which must hold:

- *Playing on* a device: laptop speakers → Night, headphones → Gentle, the AV receiver → Leveling;
- *While playing* an app: part of its name is enough ("chrome" also finds "Google Chrome Helper");
- *From* one time of day *to* another, across midnight if need be.

The first rule that fits applies; when none does, your own choice does. A rule's preset is applied
when the rule starts to fit, so you can still pick another one meanwhile: that lasts until the
situation changes (another rule fits, or none). The window and the icon's menu say when a preset
was picked automatically, and the section shows what the rules see right now. In the settings
file the rules look like this:

```toml
[[profiles.rules]]
preset = "night"
output = "Speakers"
between = ["22:00", "07:00"]

[[profiles.rules]]
preset = "leveling"
app = "Firefox"
```

Which apps are playing is known on Linux (PipeWire route), on macOS and on Windows; not on Linux's
route between two devices.

### Command line

```text
sounds-good run [--preset leveling|gentle|movie|night] [--route auto|pipewire|tap|devices|apo]
                [--capture ID] [--output ID] [--volume DB] [--buffer-frames N]
                [--surround off|mix-down|keep] [--bypass] [--duration SECONDS] [--quiet]
                               process system audio without a window, until Ctrl-C
sounds-good devices            list the routes and devices on this system
sounds-good process IN.wav OUT.wav [--preset NAME]
                               process a file and report loudness, range and peak before and after
sounds-good config-path        print where the settings file is
sounds-good diagnostics [--run SECONDS]
                               print a report to attach when something is wrong; with --run,
                               start the route first and report how it runs
sounds-good apo install [--device ID]...
sounds-good apo uninstall [--device ID]...
sounds-good apo status         Windows: set up, remove or check the audio engine route; without
                               --device, install sets up every output device but virtual cables,
                               and uninstall removes it from all of them and from Windows
sounds-good uninstall [--quiet]
                               Windows: remove Sounds Good from the computer, as uninstalling
                               it in Settings › Apps does
```

`--bypass` passes the sound through unprocessed, which is what the delay measurements use.
`apo install`, `apo uninstall` and `uninstall` ask for administrator rights when they do not have
them (Windows shows its prompt); the first two print what they did, and `uninstall` says how it
went in a message unless `--quiet`. `apo status` lists the output devices with their ids,
whether Sounds Good is set up on each and what it last did there: playing or not, processed or
passed through, sample rate and delay. On the audio engine route `run` does not process anything
itself: it hands the settings to the audio engine and shows its meters.
`--surround` is the Linux setting described above. Automatic presets apply in the app, not in
`run`, which uses the preset it is given.
`--buffer-frames` sets the size of the audio cycle on the routes where the program has a say (the
macOS tap, default 256; between two devices, default 256 at 48 kHz); smaller is a little faster
and more likely to crackle. `RUST_LOG=info` (or `debug`) makes it say more about what it is doing.

The status line of the window and of `run` shows the added delay. On Linux with PipeWire and in
Windows' audio engine that figure is exact. On the other routes it reads "at least": it is the part the program can see, and
the operating system adds to it as described under [Delay](#delay).

## What has been tested

It is worth being exact about this, because audio routing is different on every system. No
physical Mac or Windows PC was available while this was written; what is reported for those two
comes from GitHub's hosted test machines, which are virtual machines with virtual audio devices.
Nobody has yet *listened* to it on macOS or Windows.

**Linux: tested end to end, on every push.** `tests/e2e/linux-pipewire.sh` starts a private
PipeWire session and checks that the device appears and becomes the default, that sound arrives
exactly 72 samples (1.5 ms) later than without the program, that quiet sound is raised and loud
sound is lowered with the peak at the ceiling, that the program knows which device it plays on and
which apps play into it, that the previous default is restored on exit, and that with surround
sound mixed down each of six channels arrives in the stereo output at its intended level.
System volume and mute, switching output devices, restarting the PipeWire daemon while running,
and the two-device route were tested by hand. `tests/e2e/linux-background.sh` runs the window on
a virtual display and checks that closing it keeps the sound processed, that opening the program
again brings the window back instead of starting a second copy, that the panel icon's menu works
with and without the window (driven over D-Bus the way a panel does), that a start with
`--background` (the login item) processes without a window, that a copy of the program in another
folder replaces a running one (which quits) instead, and that quitting restores the previous
default output. The icon has not yet been looked at in a real desktop's panel.

**macOS: tested end to end on a hosted Mac (macOS 15, Apple silicon).**
`tests/e2e/macos-tap.sh` installs BlackHole as a stand-in for loudspeakers that can be recorded,
plays a loud tone with another program and records what reaches the device. It checks that the
tone arrives at its own level before Sounds Good starts, 14 dB lower while it runs (which shows
that the original was muted, that the tap delivered it and that the processed sound was played
instead), and at its own level again after it quits; then it measures the added delay with clicks,
for the tap and for the BlackHole route. The permission dialog cannot be clicked on such a
machine, so the test grants the permission behind the system's back; the dialog itself, real
loudspeakers, Bluetooth and AirPlay devices, and sleep and wake are untested.

**Windows: tested end to end on a hosted Windows Server machine (Windows Server 2025, the same
audio engine as Windows 11 24H2) with VB-CABLE.** `tests/e2e/windows-apo.sh` sets the audio engine
route up on the cable, plays a quiet tone into it and records what comes out at the cable's other
end. It checks that setting up without naming a device leaves a virtual cable alone, that setting
up again changes nothing, that Windows' audio engine loads the component, that the tone comes
through untouched while no window runs and while the processing is switched off, that the Night
preset raises it by about 19 dB, that `apo status` and the window report playing, processing and
the 1.5 ms delay, that Sounds Good is listed in *Settings › Apps*, and that the command listed
there for a quiet removal puts the cable's effects back exactly as they were, takes out the
registration, the listing, the program's copy and the shared folder, and leaves the tone as it
was. The cable passes the system volume on unchanged, so where Windows applies it relative to the
processing could not be checked there (Windows applies it after its effects, by Microsoft's
account). Version 0.4.0 was also set up from its window, through Windows' administrator prompt,
and used on a physical Windows PC. A device with effects of its maker's, which Sounds Good then
runs after itself, the window setting it up by itself when it opens, removal from *Settings ›
Apps* with its message, and Windows 10 have not been tried.
`tests/e2e/windows-cable.sh` plays clicks into the cable and has Sounds Good pass them from the
cable's recording end back to its playback end 12 dB quieter, so that each click goes round and
round. That every round is exactly 12 dB below the last shows that the sound passes through at
the right level and without gaps; the spacing of the rounds is the delay. It also checks that the
program finds the cable's recording end by itself and stops cleanly. Playing on real loudspeakers
and the window have not been tried on Windows, and the hosted machine has no devices other than
the cable.

**All systems: the signal processing and the plumbing around it.** About 150 unit tests cover the
speech detector (against the original model's output for four seconds of a recorded reading, and
against music, noise and silence, at several sample rates and levels), the dialogue enhancement,
the speech-steered leveler, the rules for automatic presets, the loudness measurement against the
standard's reference values, the limiter's guarantee
for hostile input at every look-ahead and sample rate, click-free bypass, the clock-drift
compensation between two devices (simulated for two minutes with clocks 300 ppm apart: no
dropouts, no discontinuities), the handling of Core Audio buffer lists, and how the route between
two devices follows the system volume (a turned-down cable or loopback device is divided out
before processing and applied afterwards, in step with the sound that carries the change). They
run in CI on Linux, Windows and macOS. Reading that volume from Windows and macOS has been
compiled for both but not yet tried with real volume keys. The same goes for the icon in the
notification area and the menu bar, hiding the window, and starting at login on those two systems.

The macOS route follows the construction used by other pass-through tools
([FineTune](https://github.com/ronitsingh10/FineTune),
[AudioCap](https://github.com/insidegui/AudioCap)). If something is off on either system,
`sounds-good run` with `RUST_LOG=debug` shows where it stops.

**Help wanted: try it on your computer.** Every report from a real Mac or PC, whether it works or
not, fills in what is missing above. There is a short form for it:
[Tried it on my computer](https://github.com/prash-p/sounds-good/issues/new?template=hardware_report.yml)
(also under *Help* in the window).

### What would make macOS as fast as Linux and Windows

On Linux the program sits *inside* the audio system's own processing cycle, and on Windows it
does the same as an audio processing object (an "APO", the mechanism behind
[Equalizer APO](https://sourceforge.net/projects/equalizerapo/)). The equivalent on macOS is an
audio driver of one's own in place of the tap, which would bring the delay there down to the
1.5 ms of the look-ahead too. It is a system component that has to be installed with
administrator rights and signed by Apple's rules; it is not part of this version.

Windows' way of adding an effect to a device is meant for the makers of its drivers: Sounds Good
writes the device's effect settings in the registry itself, as Equalizer APO does, which
Microsoft does not document for that purpose. A Windows update could change how those settings
are read; the end-to-end test above would show it.

## If something is wrong

To report a problem, open *Help › Copy diagnostics* in the window (or run
`sounds-good diagnostics --run 10` while it happens) and paste the result into
[a new issue](https://github.com/prash-p/sounds-good/issues/new?template=bug_report.yml). It lists
the system, the route, the devices, the settings and the recent log, and nothing else; look it
over before posting, since device names can contain your name. Common problems first:

- **No sound at all (macOS).** The permission is missing; see above. Quitting the program brings
  the normal sound back.
- **Lips and sound do not match.** See [Delay](#delay): use the audio engine route on Windows, the
  BlackHole route on a Mac, and the player's audio-delay setting where there is one.
- **The sound is not processed (Windows).** `sounds-good apo status` (or the window's *Devices and
  routing*) says, for each output device, whether Sounds Good is set up there and what it last
  did. "Not set up": set it up for that device. "Has not played since it was set up": Windows did
  not load it; restarting the computer loads every device's effects afresh, and if that does not
  help, please report it with the diagnostics. "Passed through": no window runs, or the processing
  is switched off. What the component itself says can be read with
  [DebugView](https://learn.microsoft.com/sysinternals/downloads/debugview), run as administrator
  with *Capture › Capture Global Win32* on: its lines start with "Sounds Good APO".
- **No sound at all after setting it up (Windows).** Uninstall Sounds Good in *Settings › Apps*
  (or use *Remove from Windows* in its window), which puts back the devices' effects as they
  were, and please report it with the diagnostics.
- **Windows asks for permission when the window opens (Windows).** Sounds Good is not set up in
  the audio engine yet, or a new version's part needs putting in place. Saying yes once is
  enough. After a no, nothing changes, and the window has a *Set it up* button.
- **No sound, "nothing playing" (Windows, cable).** Windows is not playing to the cable: check
  that *CABLE Input* is the default output. Or the program may not listen to the cable: *Settings ›
  Privacy & security › Microphone › Let desktop apps access your microphone* must be on, because
  to Windows the cable's recording end is a microphone.
- **Echo or doubled sound (Windows, cable).** "Listen to this device" is switched on for the cable
  in the Windows recording settings. Switch it off; Sounds Good does that job.
- **Crackling on the two-device route.** Raise *Safety buffer* under *Devices and routing* a
  little. The status line counts dropouts.
- **Linux without PipeWire.** Choose the *Between two devices* route and capture from the monitor
  source of your output.

## How the code is organised

```text
crates/dsp   the signal processing: no dependencies, no unsafe code, no allocation while running
  speech/               the speech detector: Silero VAD's network in plain Rust, and its weights
  dialogue.rs           dialogue enhancement
  leveler.rs, compressor.rs, limiter.rs, surround.rs
crates/link  what the window and the Windows audio engine component share: the layout of the
             shared file (settings, heartbeat, a slot of meters per device) and the processing
             as the component runs it
crates/apo   Windows: the audio processing object, a DLL that Windows' audio engine loads
  object.rs             the COM object: format negotiation, processing, hosting the device's own effect
  hosted.rs             the device's own effect, run after ours
crates/app   routing, settings, command line and window
  profiles.rs           automatic presets
  apo/                  Windows: setting the component up on the output devices and removing it
                        (plan.rs decides what to change in the registry, and is tested everywhere)
  backend/apo.rs        Windows: the route inside the audio engine (settings out, meters in)
  backend/apps.rs       which apps are playing (Windows, macOS; PipeWire follows its own graph)
  backend/pipewire.rs   Linux: virtual sink and output stream driven in the same graph cycle
  backend/tap.rs        macOS: process tap and output device in one private aggregate device
  backend/devices.rs    any system: capture device to playback device
  bridge.rs             lock-free ring and drift-compensating resampler for the two-device route
  background.rs, tray.rs, login.rs
                        running without the window: one copy at a time, the icon and its menu,
                        starting at login
docs/demo    the animations on this page and a promo video with sound: films the real app
             headless, animates with Remotion (python3 docs/demo/make.py all; see its README)
```

```sh
cargo test                        # unit tests
cargo clippy --all-targets
cargo build -p sounds-good-apo --profile apo   # Windows: the component, in target/apo/
tests/e2e/linux-pipewire.sh       # Linux end-to-end test (needs pipewire, wireplumber, pipewire-pulse)
tests/e2e/linux-background.sh     # Linux: window, panel icon and background (also needs xvfb, openbox, wmctrl, xdotool)
tests/e2e/macos-tap.sh            # macOS; changes system settings, for throw-away machines only
tests/e2e/windows-cable.sh        # Windows with VB-CABLE as the default output, in Git Bash
tests/e2e/windows-apo.sh          # the same, for the audio engine route; as administrator, changes system settings
tests/e2e/loop-delay.sh           # the delay of the two-device route, on any system
```

The Windows component has a build profile of its own, `apo`, in which a panic can be caught (the
release profile aborts on one): whatever goes wrong inside it must not take Windows' audio engine
down, so each of its entry points catches failures and passes the sound through. Built any other
way it refuses to compile. The program looks for it next to itself, or in `target/apo/` when run
from `target/release/`.

The speech detector's weights (`crates/dsp/src/speech/silero_vad_16k.bin`) and the reference
output its test compares against are made from the released model with
`scripts/export-silero.py`; the script says how.

CI (`.github/workflows/ci.yml`) runs all of this on every push. To publish a release, open the
*Actions* tab, choose *Release › Run workflow* and enter a version such as `v0.1.0`:
`.github/workflows/release.yml` builds every download, creates the tag and publishes the release
with `.github/release-notes.md` as its text. Pushing a tag does the same. It also signs the
Windows program and signs and notarizes the macOS app once the accounts and secrets described in
[docs/signing.md](docs/signing.md) are set up.

## Licence

MIT. See [LICENSE](LICENSE). The speech detector's network and weights come from
[Silero VAD](https://github.com/snakers4/silero-vad), © Silero Team, also under the MIT licence;
see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
