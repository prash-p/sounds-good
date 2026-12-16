// Every word on screen. Numbers measured by `make.py prepare` (the loudness
// jumps) are filled in by the scenes from data.gen.json.

export const HERO = {
  whisper: 'You turn it up to hear the whispers…',
  gunfight: '…then the gunfight blasts you.',
  fixed: 'Sounds Good evens it out, live.',
  legend: {orig: 'As released', proc: 'With Sounds Good'},
  jump: 'Jump in loudness, whisper → gunfight', // under the "+19 dB" figures
};

// The promo (a video with sound): the opening plays twice, with the app off and
// on, then a quick look at the app.
export const PROMO = {
  app: 'Sounds Good', // by the on/off switch
  on: 'Again, with Sounds Good on.',
  calm: 'Same gunfight. No blast.',
  beats: {
    presets: {title: 'Four presets. One click.', items: ['Leveling', 'Gentle', 'Movie', 'Night']},
    fine: {title: 'Every setting, if you want it.', body: 'Heard at once, saved as you go.'},
    auto: {title: 'Picks the preset for you.', body: 'By output device, app and time of day.'},
    surround: {title: '5.1 and 7.1, dialogue first.', body: 'Mixed down to stereo with the dialogue up front.'},
  },
  platforms: {title: 'For everything your computer plays.', items: ['Linux', 'macOS', 'Windows']},
};

export const TOUR = {
  presets: {
    n: '01',
    label: 'Presets',
    title: 'Four presets, one click.',
    items: [
      ['Leveling', 'One volume for everything'],
      ['Gentle', 'Softens loud scenes'],
      ['Movie', 'Clear dialogue, tamed action'],
      ['Night', 'Quiet and even, for late nights'],
    ] as [string, string][],
  },
  fine: {
    n: '02',
    label: 'Fine tuning',
    title: 'Every setting, if you want it.',
    body: 'How much the dialogue is lifted, how fast it levels, the compressor, the ceiling.',
    then: 'Heard at once, saved as you go.',
  },
  auto: {
    n: '03',
    label: 'Automatic presets',
    title: 'Picks the preset for you.',
    body: 'By output device, app and time of day.',
    rules: [
      ['Laptop speakers, 22–07', 'Night'],
      ['Headphones', 'Gentle'],
      ['Firefox playing', 'Leveling'],
      ['mpv playing', 'Movie'],
    ] as [string, string][],
    now: 'applies now',
  },
  surround: {
    n: '04',
    label: 'Surround sound · Linux',
    title: '5.1 and 7.1, dialogue first.',
    body: 'Mixed down to stereo with the dialogue up front, or kept for a surround system.',
  },
  hood: {
    n: '05',
    label: 'Under the hood',
    title: 'It listens for speech, then shapes the sound.',
    detector: ['Speech detector', 'A small neural network (Silero VAD) hears when someone speaks.'],
    stages: [
      ['Dialogue boost', 'Lifts speech while someone talks'],
      ['Leveler', 'Rides the volume, in LUFS'],
      ['Compressor', 'Catches shouts and slams'],
      ['Limiter', 'Peaks never pass −1 dBFS'],
    ] as [string, string][],
    stats: [
      ['1.5 ms', 'added delay on Linux and Windows'],
      ['< 1 %', 'of one CPU core'],
      ['Local', 'nothing leaves your computer'],
    ] as [string, string][],
  },
  platforms: {
    n: '06',
    label: 'Whole system',
    title: 'Works on everything your computer plays.',
    body: 'Browser, video player, games, any app.',
    columns: [
      ['Linux', 'A virtual output device.', 'Adds 1.5 ms.'],
      ['macOS 14.2+', 'Taps system audio.', 'Nothing to install.'],
      ['Windows', 'Inside the audio engine.', 'Adds 1.5 ms.'],
    ] as [string, string, string][],
  },
  end: {
    name: 'Sounds Good',
    url: ['github.com/', 'prash-p/sounds-good'],
    line: 'Free and open source · Linux, macOS, Windows',
    credit: 'Film: Tears of Steel, (CC) Blender Foundation | mango.blender.org, CC BY 3.0',
  },
};
