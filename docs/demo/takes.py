"""What the real app does in each take, and what it hears meanwhile.

A take films the app's window while a piece of the film plays through it,
and performs clicks, scrolls and drags at set times. The animation then
shows the recording and draws a pointer that replays those actions.

Coordinates are pixels of the window at scale 2 (880x1380), as on
`python3 make.py shot`'s screenshots. If the window's layout changes, update
them here and film again (`python3 make.py takes`).

Times are seconds from the start of the recording. `play_at` is when the
sound starts, also from the start of the recording: negative values start
it earlier, so the app's loudness graph has a history when filming starts.
"""

# The window at scale 2, after launching.
PRESET_BUTTONS = {'Leveling': (115, 211), 'Gentle': (332, 211), 'Movie': (548, 211), 'Night': (764, 211)}
SECTIONS = {'Fine tuning': (104, 1047), 'Automatic presets': (157, 1095), 'Devices and routing': (165, 1143)}
# While a rule for automatic presets applies, the two-line note "Automatic:
# rule 4 applies..." under the presets pushes everything below it down.
AUTOMATIC_NOTE = 87
SCROLL_AT = (440, 900)  # anywhere on the scrolling part of the window
SCROLL_NOTCHES = 12  # enough to reach the end of any opened section
# After opening "Fine tuning" and scrolling down:
DIALOGUE_BOOST = (442, 416)  # the slider's handle at 4 dB
# After opening "Devices and routing" and scrolling down:
SURROUND_MENU = (470, 1132)

# Settings files, as the app writes them (crates/app/src/config.rs).
MOVIE = """
[params]
"""  # an empty file means the defaults: the Movie preset

AUTO_RULES = """
[profiles]
enabled = true

[[profiles.rules]]
preset = "night"
output = "Laptop speakers"
between = ["22:00", "07:00"]

[[profiles.rules]]
preset = "gentle"
output = "Headphones"

[[profiles.rules]]
preset = "leveling"
app = "Firefox"

[[profiles.rules]]
preset = "movie"
app = "mpv"
"""


def _open_and_scroll(section, at, shift=0):
    x, y = SECTIONS[section]
    return [
        (at, 'click', x, y + shift, section),
        (at + 0.8, 'scroll', *SCROLL_AT, SCROLL_NOTCHES),
    ]


TAKES = {
    # The hero: the whisper, then the gunfight (see HERO in make.py), live
    # through the Movie preset. The app's output is recorded too: it gives
    # the "with Sounds Good" loudness.
    'hero': dict(settings=MOVIE, sound='hero', play_at=0.5, length='sound', actions=[]),
    # Clicks through the presets while the film plays.
    'presets': dict(
        settings=MOVIE,
        sound=('beds', 95.0),
        play_at=-26.0,
        length=10.5,
        actions=[
            (1.6, 'click', *PRESET_BUTTONS['Leveling'], 'Leveling'),
            (3.8, 'click', *PRESET_BUTTONS['Gentle'], 'Gentle'),
            (6.0, 'click', *PRESET_BUTTONS['Night'], 'Night'),
            (8.2, 'click', *PRESET_BUTTONS['Movie'], 'Movie'),
        ],
    ),
    # Opens Fine tuning and raises the dialogue boost.
    'fine': dict(
        settings=MOVIE,
        sound=('beds', 125.0),
        play_at=-20.0,
        length=8.5,
        actions=[
            *_open_and_scroll('Fine tuning', 1.0),
            (3.3, 'drag', *DIALOGUE_BOOST, DIALOGUE_BOOST[0] + 106, 1.3),
        ],
    ),
    # Rules for automatic presets; the last one applies while mpv plays.
    'auto': dict(
        settings=AUTO_RULES,
        sound=('beds', 140.0),
        play_at=-8.0,
        length=7.5,
        actions=_open_and_scroll('Automatic presets', 1.0, shift=AUTOMATIC_NOTE),
    ),
    # Opens the surround sound menu (Linux, PipeWire route) and closes it.
    'surround': dict(
        settings=MOVIE,
        sound=('beds', 155.0),
        play_at=-8.0,
        length=7.5,
        actions=[
            *_open_and_scroll('Devices and routing', 1.0),
            (3.2, 'click', *SURROUND_MENU, 'Surround sound'),
            (6.4, 'key', 'Escape'),
        ],
    ),
}
