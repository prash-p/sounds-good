// The promo: a video with sound, to share. The opening plays with Sounds Good
// off (the film's sound as released), runs back, and plays again with it on
// (what the app played). Then a quick look at the app, and where to get it.
// About 40 s.
import React from 'react';
import {AbsoluteFill, Audio, Sequence, staticFile, useVideoConfig} from 'remotion';
import {AppView, CamKey, eventAt, Spot} from './app';
import {HERO, PROMO} from './content';
import {D} from './data';
import {Film} from './film';
import {blast, CLIP, Credit, CUT, FILM_TOP, Lines, Meter, PASS, Result, RewindMark, Switch} from './opening';
import {C, FONT} from './theme';
import {End, FULL} from './Tour';
import {Backdrop, Body, easeInOut, Headline, ramp, Reveal, Scene, useFrames, useT} from './ui';

// ------------------------------------------------------------------ The opening, twice
const REWIND = PASS; // the first pass ends and the film runs back...
const REWIND_LEN = 0.9;
const PASS2 = REWIND + REWIND_LEN; // ...to play again, through the app
const RESULT = PASS2 + PASS + 0.1;
const OPENING = RESULT + 3.2;

/** The clip time the film shows at time `t` of the opening. */
const clipTime = (t: number) => {
  if (t < REWIND) return CLIP.from + t;
  if (t < PASS2) return CLIP.to - PASS * easeInOut((t - REWIND) / REWIND_LEN);
  return CLIP.from + Math.min(t - PASS2, PASS);
};

const Opening: React.FC = () => {
  const t = useT();
  const ct = clipTime(t);
  const on = ramp(t, REWIND + 0.1, REWIND + 0.4, easeInOut);
  return (
    <AbsoluteFill>
      <Lines
        t={t}
        lines={[
          {text: HERO.whisper, at: 0},
          {text: HERO.gunfight, at: CUT, snap: true},
          {text: PROMO.on, at: REWIND + 0.15},
          {text: PROMO.calm, at: PASS2 + CUT, snap: true},
          {text: HERO.fixed, at: RESULT},
        ]}
      />
      <Switch on={on} label={PROMO.app} />
      <Film left={0} top={FILM_TOP} width={1920} ct={ct} hit={blast(t - CUT)} />
      <RewindMark o={Math.min(ramp(t, REWIND, REWIND + 0.12), 1 - ramp(t, PASS2 - 0.2, PASS2))} />
      <Credit />
      <Result t={t} at={RESULT} />
      {/* As released all along: in the second pass, what it would have been. */}
      <Meter which="orig" row={0} ct={ct} figureAt={CUT + 0.4} />
      <Meter which="proc" row={1} ct={ct} show={ramp(t, REWIND + 0.2, REWIND + 0.6)} figureAt={PASS2 + CUT + 0.4} />
    </AbsoluteFill>
  );
};

/** The film's sound from CLIP.from, fading out from `fadeAt` seconds. */
const ClipSound: React.FC<{src: string; fadeAt: number; fadeLen: number}> = ({src, fadeAt, fadeLen}) => {
  const {fps} = useVideoConfig();
  return (
    <Audio
      src={staticFile(src)}
      trimBefore={Math.round(CLIP.from * fps)}
      volume={(f) => Math.min(ramp(f / fps, 0, 0.04), 1 - ramp(f / fps, fadeAt, fadeAt + fadeLen))}
    />
  );
};

// ------------------------------------------------------------------ A quick look at the app
const APP = {w: 860, h: 940};
const APP_X = 1920 - 120 - APP.w;
const APP_Y = (1080 - APP.h) / 2;
const TEXT = {x: 120, w: APP_X - 80 - 120};

/** One feature: a big line on the left, the app doing it on the right. */
const Beat: React.FC<{
  take: string;
  from: number; // the take time at which the beat starts
  title: string;
  cam: CamKey[];
  spots?: Spot[];
  children?: React.ReactNode;
}> = ({take, from, title, cam, spots, children}) => (
  <AbsoluteFill>
    <div style={{position: 'absolute', left: TEXT.x, top: 0, bottom: 0, width: TEXT.w, display: 'flex', flexDirection: 'column', justifyContent: 'center'}}>
      <Reveal at={0.04} dur={0.4} dy={18}>
        <Headline size={92}>{title}</Headline>
      </Reveal>
      <Reveal at={0.16} dur={0.4} dy={12} style={{marginTop: 36}}>
        {children}
      </Reveal>
    </div>
    <Reveal at={0} dur={0.4} dy={30}>
      <AppView take={take} from={from} left={APP_X} top={APP_Y} width={APP.w} height={APP.h} cam={cam} spots={spots} />
    </Reveal>
  </AbsoluteFill>
);

const PRESETS_FROM = 2.0;
const Presets: React.FC = () => {
  const tt = useT() + PRESETS_FROM;
  const B = PROMO.beats.presets;
  // The preset that is on: Movie (the take's settings), then each click's.
  let current = 'Movie';
  for (const e of D.takes.presets.events) if (e.what === 'click' && tt >= e.t && e.label) current = e.label;
  return (
    <Beat take="presets" from={PRESETS_FROM} title={B.title} cam={[{t: 0, x: 0, y: 0, w: FULL}]}>
      <div style={{display: 'flex', gap: 30, fontFamily: FONT, fontSize: 40, fontWeight: 500}}>
        {B.items.map((name) => (
          <span key={name} style={{color: name === current ? C.text : C.faint}}>
            {name}
          </span>
        ))}
      </div>
    </Beat>
  );
};

const FINE_FROM = 3.6;
const Fine: React.FC = () => {
  const scroll = eventAt('fine', 'scroll');
  const drag = eventAt('fine', 'drag');
  return (
    <Beat
      take="fine"
      from={FINE_FROM}
      title={PROMO.beats.fine.title}
      cam={[
        {t: scroll + 0.1, x: 0, y: 416, w: FULL},
        {t: scroll + 0.7, x: 0, y: 160, w: FULL},
      ]}
      spots={[{x: 16, y: 388, w: 848, h: 56, from: drag - 0.3, to: 99}]}
    >
      <Body size={40}>{PROMO.beats.fine.body}</Body>
    </Beat>
  );
};

const AUTO_FROM = 3.3;
const Auto: React.FC = () => {
  const scroll = eventAt('auto', 'scroll');
  return (
    <Beat
      take="auto"
      from={AUTO_FROM}
      title={PROMO.beats.auto.title}
      cam={[
        {t: scroll + 0.1, x: 0, y: 416, w: FULL},
        {t: scroll + 0.7, x: 0, y: 200, w: FULL},
      ]}
      spots={[{x: 20, y: 862, w: 844, h: 196, from: scroll + 0.9, to: 99}]}
    >
      <Body size={40}>{PROMO.beats.auto.body}</Body>
    </Beat>
  );
};

const SURROUND_FROM = 3.7;
const Surround: React.FC = () => {
  const menu = eventAt('surround', 'Surround sound');
  const close = eventAt('surround', 'key');
  return (
    <Beat
      take="surround"
      from={SURROUND_FROM}
      title={PROMO.beats.surround.title}
      cam={[
        {t: menu - 0.6, x: 0, y: 416, w: FULL},
        {t: menu + 0.1, x: 0, y: 640, w: 800},
      ]}
      spots={[{x: 24, y: 1100, w: 836, h: 200, from: menu + 0.1, to: close + 0.3}]}
    >
      <Body size={40}>{PROMO.beats.surround.body}</Body>
    </Beat>
  );
};

const Platforms: React.FC = () => {
  const P = PROMO.platforms;
  return (
    <AbsoluteFill style={{alignItems: 'center', justifyContent: 'center'}}>
      <Reveal at={0.04} dur={0.4} dy={18}>
        <Headline size={92}>{P.title}</Headline>
      </Reveal>
      <div style={{display: 'flex', gap: 90, marginTop: 70}}>
        {P.items.map((os, i) => (
          <Reveal key={os} at={0.3 + i * 0.18} dur={0.4} dy={18}>
            <div style={{fontFamily: FONT, fontSize: 72, fontWeight: 500, letterSpacing: -2, color: C.text}}>{os}</div>
          </Reveal>
        ))}
      </div>
    </AbsoluteFill>
  );
};

// ------------------------------------------------------------------ The timeline

/** After the opening: each scene, how long it lasts, and the take it plays the sound of. */
const SCENES: [React.FC, number, string?, number?][] = [
  [Presets, 3.4, 'presets', PRESETS_FROM],
  [Fine, 3.2, 'fine', FINE_FROM],
  [Auto, 3.0, 'auto', AUTO_FROM],
  [Surround, 3.4, 'surround', SURROUND_FROM],
  [Platforms, 2.8],
  [End, 4.4],
];
export const PROMO_LENGTH = OPENING + SCENES.reduce((s, [, len]) => s + len, 0);

const TakeSound: React.FC<{take: string; from: number; len: number}> = ({take, from, len}) => {
  const {fps} = useVideoConfig();
  return (
    <Audio
      src={staticFile(`takes/${take}.wav`)}
      trimBefore={Math.round(from * fps)}
      volume={(f) => Math.min(ramp(f / fps, 0, 0.08), 1 - ramp(f / fps, len - 0.12, len))}
    />
  );
};

export const Promo: React.FC = () => {
  const f = useFrames();
  let at = OPENING;
  return (
    <AbsoluteFill>
      <Backdrop />
      <Sequence durationInFrames={f(OPENING)}>
        <Scene len={OPENING} fadeIn={0} fadeOut={0.25}>
          <Opening />
        </Scene>
      </Sequence>
      <Sequence durationInFrames={f(PASS + 0.1)}>
        <ClipSound src="audio/released.wav" fadeAt={PASS - 0.2} fadeLen={0.25} />
      </Sequence>
      <Sequence from={f(PASS2)} durationInFrames={f(PASS + 2.0)}>
        <ClipSound src="audio/through.wav" fadeAt={PASS} fadeLen={1.6} />
      </Sequence>
      {SCENES.map(([S, len, take, from], i) => {
        const start = at;
        at += len;
        return (
          <Sequence key={i} from={f(start)} durationInFrames={f(start + len) - f(start)}>
            <Scene len={len} fadeIn={0.12} fadeOut={i === SCENES.length - 1 ? 0.6 : 0.12}>
              <S />
            </Scene>
            {take && <TakeSound take={take} from={from!} len={len} />}
          </Sequence>
        );
      })}
    </AbsoluteFill>
  );
};
