// The short animation at the top of the README: a whisper, then a gunfight,
// with the app running. About 18 s, and it loops.
import React from 'react';
import {AbsoluteFill, Freeze, Sequence} from 'remotion';
import {AppView} from './app';
import {Chart, Jump, Key} from './chart';
import {HERO} from './content';
import {D} from './data';
import {Film, FILM_ASPECT, FilmCredit} from './film';
import {C, FONT, SIZE} from './theme';
import {Backdrop, easeInOut, Headline, ramp, Reveal, useFrames, useT} from './ui';

// The timeline, in seconds.
const OPEN = 1.0; // the opening frame is held this long before the film plays
const FILM = OPEN;
const CUT = FILM + D.hero.cutAt;
const FILM_END = FILM + D.hero.clipLen;
const RESULT = FILM_END + 0.15; // the jumps in loudness are shown
const END = RESULT + 4.6; // everything fades out...
const LOOP = END + 0.45; // ...and the opening frame fades back in
export const HERO_LENGTH = LOOP + 0.5;

// The layout, on the 1920x1080 canvas.
const M = 100; // the margin
const TOP = 190; // the top of the film and the app
const APP = {w: 700, h: 720}; // the app, its top part: the presets, graph and meters
const APP_X = 1920 - M - APP.w;
const LEFT_W = APP_X - 80 - M; // the film and the chart
const FILM_H = LEFT_W * FILM_ASPECT;
const CHART = {top: TOP + FILM_H + 110, h: 240, w: LEFT_W - 70};

const Body: React.FC = () => {
  const t = useT();
  const {orig, proc} = D.hero.stats;
  const jump = (v: number) => `+${Math.round(v)} dB`;
  return (
    <AbsoluteFill>
      {/* The headline changes at the cut, and when the film ends. */}
      <div style={{position: 'absolute', left: M, top: 64, width: 1920 - 2 * M, height: 100}}>
        <Reveal at={-1} out={CUT - 0.3} style={{position: 'absolute'}}>
          <Headline size={SIZE.headline}>{HERO.whisper}</Headline>
        </Reveal>
        <Reveal at={CUT + 0.05} out={FILM_END - 0.2} style={{position: 'absolute'}}>
          <Headline size={SIZE.headline}>{HERO.gunfight}</Headline>
        </Reveal>
        <Reveal at={RESULT} style={{position: 'absolute'}}>
          <Headline size={SIZE.headline}>{HERO.fixed}</Headline>
        </Reveal>
      </div>

      <Film left={M} top={TOP} width={LEFT_W} start={FILM} />
      {/* When the film ends, its last frame dims and the jumps are shown on it. */}
      <div
        style={{
          position: 'absolute',
          left: M,
          top: TOP,
          width: LEFT_W,
          height: FILM_H,
          borderRadius: 10,
          background: C.bg,
          opacity: 0.86 * ramp(t, RESULT - 0.1, RESULT + 0.5, easeInOut),
        }}
      />
      <div style={{position: 'absolute', left: M, top: TOP, width: LEFT_W, height: FILM_H, display: 'flex', alignItems: 'center', justifyContent: 'center', gap: 110}}>
        {[
          [orig.jump, HERO.legend.orig, C.orig, RESULT + 0.3],
          [proc.jump, HERO.legend.proc, C.proc, RESULT + 0.9],
        ].map(([v, label, color, at]) => (
          <Reveal key={label as string} at={at as number}>
            <div style={{fontFamily: FONT, fontSize: 120, fontWeight: 500, letterSpacing: -5, lineHeight: 1, color: color as string}}>
              {jump(v as number)}
            </div>
            <div style={{fontFamily: FONT, fontSize: SIZE.label, color: C.sub, marginTop: 14}}>{label as string}</div>
          </Reveal>
        ))}
      </div>
      <Reveal at={RESULT + 1.5} style={{position: 'absolute', left: M, top: TOP + FILM_H - 64, width: LEFT_W, textAlign: 'center'}}>
        <div style={{fontFamily: FONT, fontSize: SIZE.label, color: C.faint}}>{HERO.jump}, whisper → gunfight</div>
      </Reveal>

      <div style={{position: 'absolute', left: M, top: CHART.top - 62, display: 'flex', gap: 40, fontFamily: FONT, fontSize: SIZE.label}}>
        <Key color={C.orig}>{HERO.legend.orig}</Key>
        <Key color={C.proc}>{HERO.legend.proc}</Key>
      </div>
      <Chart left={M} top={CHART.top} width={CHART.w} height={CHART.h} upto={t - FILM} />
      <Jump x={M + CHART.w + 30} top={CHART.top} h={CHART.h} from={orig.whisper} to={orig.gunfight} at={RESULT + 0.3} color={C.orig} />
      <Jump x={M + CHART.w + 58} top={CHART.top} h={CHART.h} from={proc.whisper} to={proc.gunfight} at={RESULT + 0.9} color={C.proc} />

      <AppView
        take={D.hero.take}
        from={D.hero.filmAt - FILM}
        freezeAt={D.hero.filmAt + D.hero.clipLen}
        left={APP_X}
        top={TOP}
        width={APP.w}
        height={APP.h}
        cam={{x: 0, y: 0, w: 880}}
        pointer={false}
      />
      <FilmCredit style={{right: M, top: 1012}} />
    </AbsoluteFill>
  );
};

/** Ends by fading back into its first frame, so that it loops smoothly. */
export const Hero: React.FC = () => {
  const t = useT();
  const f = useFrames();
  return (
    <AbsoluteFill>
      <Backdrop />
      <Sequence durationInFrames={f(LOOP)}>
        <AbsoluteFill style={{opacity: 1 - ramp(t, END, LOOP - 0.05, easeInOut)}}>
          <Body />
        </AbsoluteFill>
      </Sequence>
      <Sequence from={f(LOOP)}>
        <AbsoluteFill style={{opacity: ramp(t, LOOP, HERO_LENGTH, easeInOut)}}>
          <Freeze frame={0}>
            <Body />
          </Freeze>
        </AbsoluteFill>
      </Sequence>
    </AbsoluteFill>
  );
};

