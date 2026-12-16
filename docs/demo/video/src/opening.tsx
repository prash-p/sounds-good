// The pieces of the opening that the hero and the promo share: the film full
// width, a line of text above it, live loudness meters below it, and the jumps
// in loudness over its last frame.
import React from 'react';
import {interpolateColors} from 'remotion';
import {HERO} from './content';
import {D} from './data';
import {FILM_ASPECT} from './film';
import {C, FONT, MONO, SIZE} from './theme';
import {easeInOut, Headline, ramp, Reveal} from './ui';

// The part of the film clip that is played, in clip seconds: a line or two of
// the whisper, the cut, a few seconds of the gunfight.
export const CLIP = {from: 1.9, to: 9.6};
export const PASS = CLIP.to - CLIP.from; // how long it plays
export const CUT = D.hero.cutAt - CLIP.from; // the cut, seconds into the pass

// The layout, on the 1920x1080 canvas: a line of text, the film, two meters.
export const M = 100;
export const FILM_TOP = 150;
export const FILM_H = 1920 * FILM_ASPECT; // 800
const ROWS = [990, 1042]; // the meters' centre lines
const TRACK = {x0: 470, x1: 1560, h: 14};
const FIGURE_X = 1610;

/** How hard the blast shakes the picture, `s` seconds after the cut. */
export const blast = (s: number) => (s < 0 || s > 0.5 ? 0 : Math.exp(-s / 0.13));

// ------------------------------------------------------------------ The line at the top

/** A line of text, and the time it appears. A `snap` line cuts in hard, with a jolt. */
export type Line = {text: string; at: number; snap?: boolean};

export const Lines: React.FC<{lines: Line[]; t: number}> = ({lines, t}) => (
  <div style={{position: 'absolute', left: M, top: 0, height: FILM_TOP, right: M}}>
    {lines.map((l, i) => {
      const next = lines[i + 1];
      if (t < l.at - 0.01 || (next && t >= next.at + (next.snap ? 0 : 0.2))) return null;
      const out = next && !next.snap ? 1 - ramp(t, next.at - 0.05, next.at + 0.15, easeInOut) : 1;
      const p = l.snap ? 1 : l.at <= 0 ? 1 : ramp(t, l.at, l.at + 0.4);
      const pop = l.snap ? 1 + 0.07 * Math.max(0, 1 - (t - l.at) / 0.25) ** 2 : 1;
      return (
        <div
          key={i}
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            bottom: 0,
            display: 'flex',
            alignItems: 'center',
            opacity: Math.min(p, out),
            transform: `translateY(${(1 - p) * 12}px) scale(${pop})`,
            transformOrigin: '0 50%',
          }}
        >
          <Headline size={SIZE.headline} style={{whiteSpace: 'nowrap'}}>
            {l.text}
          </Headline>
        </div>
      );
    })}
  </div>
);

// ------------------------------------------------------------------ Meters

const STEP = 0.1; // seconds between loudness values

/** The loudness at clip time `s`, between the measured points. */
const valueAt = (vals: number[], s: number) => {
  const i = Math.max(0, Math.min(vals.length - 1, s / STEP));
  const a = Math.floor(i);
  const b = Math.min(vals.length - 1, a + 1);
  return vals[a] + (vals[b] - vals[a]) * (i - a);
};

/**
 * What a meter shows at clip time `ct`: the momentary loudness, rising at once
 * and falling back at `fall` dB a second, like a meter's needle.
 */
const reading = (vals: number[], ct: number, fall = 24) => {
  let v = -70;
  for (let k = 0; k <= 16; k++) {
    const s = ct - k * 0.05;
    if (s < 0) break;
    v = Math.max(v, valueAt(vals, s) - fall * k * 0.05);
  }
  return v;
};

// How far a meter reaches: loudness as heard, which doubles every 10 dB, so
// that a sound twice as loud fills twice as much. Full at -3 LUFS.
const TOP = -3;
const reach = (lufs: number) => Math.min(1, 2 ** ((lufs - TOP) / 10));

/**
 * A live loudness meter under the film: the film as released (`which`
 * 'orig') or through Sounds Good ('proc'), at clip time `ct`. `figure`: its
 * jump in loudness, shown from `figureAt`.
 */
export const Meter: React.FC<{which: 'orig' | 'proc'; ct: number; row: 0 | 1; show?: number; figureAt?: number}> = ({
  which,
  ct,
  row,
  show = 1,
  figureAt = Infinity,
}) => {
  const color = which === 'orig' ? C.orig : C.proc;
  const label = HERO.legend[which];
  const lufs = reading(D.hero[which], ct);
  const w = reach(lufs) * (TRACK.x1 - TRACK.x0);
  const y = ROWS[row];
  const jump = D.hero.stats[which].jump;
  return (
    <div style={{position: 'absolute', inset: 0, opacity: show}}>
      <div style={{position: 'absolute', left: M, top: y - 20, fontFamily: FONT, fontSize: SIZE.label, color, lineHeight: '40px', whiteSpace: 'nowrap'}}>
        {label}
      </div>
      <div
        style={{
          position: 'absolute',
          left: TRACK.x0,
          top: y - TRACK.h / 2,
          width: TRACK.x1 - TRACK.x0,
          height: TRACK.h,
          borderRadius: TRACK.h / 2,
          background: C.hair,
        }}
      />
      <div style={{position: 'absolute', left: TRACK.x0, top: y - TRACK.h / 2, width: w, height: TRACK.h, borderRadius: TRACK.h / 2, background: color}} />
      <Reveal at={figureAt} dy={8} style={{position: 'absolute', left: FIGURE_X, top: y - 22}}>
        <div style={{fontFamily: FONT, fontSize: 36, fontWeight: 500, letterSpacing: -0.8, lineHeight: '44px', color, whiteSpace: 'nowrap'}}>
          +{Math.round(jump)} dB
        </div>
      </Reveal>
    </div>
  );
};

// ------------------------------------------------------------------ The app's switch

/** "Sounds Good" and the app's on/off switch, in its own green; `on` 0-1. */
export const Switch: React.FC<{on: number; label: string}> = ({on, label}) => (
  <div style={{position: 'absolute', right: M, top: 0, height: FILM_TOP, display: 'flex', alignItems: 'center', gap: 20}}>
    <div style={{fontFamily: FONT, fontSize: 32, fontWeight: 500, color: interpolateColors(on, [0, 1], [C.sub, C.text])}}>{label}</div>
    <div
      style={{
        position: 'relative',
        width: 84,
        height: 46,
        borderRadius: 23,
        background: interpolateColors(on, [0, 1], ['#3a3a3a', '#2d9e58']),
      }}
    >
      <div style={{position: 'absolute', top: 5, left: 5 + on * 38, width: 36, height: 36, borderRadius: 18, background: '#f4f4f4'}} />
    </div>
  </div>
);

// ------------------------------------------------------------------ Rewind

/** Two triangles over the film while it runs backwards; `o` is their opacity. */
export const RewindMark: React.FC<{o: number}> = ({o}) =>
  o <= 0 ? null : (
    <svg
      style={{position: 'absolute', left: 960 - 80, top: FILM_TOP + FILM_H / 2 - 50, opacity: o, filter: 'drop-shadow(0 2px 10px rgba(0,0,0,0.6))'}}
      width={160}
      height={100}
      viewBox="0 0 160 100"
    >
      <path d="M78 6 L10 50 L78 94 Z M150 6 L82 50 L150 94 Z" fill="#f4f4f4" strokeLinejoin="round" stroke="#f4f4f4" strokeWidth={8} />
    </svg>
  );

// ------------------------------------------------------------------ The result

/** At `at`, the film dims and the two jumps in loudness are shown over it. */
export const Result: React.FC<{t: number; at: number}> = ({t, at}) => {
  const {orig, proc} = D.hero.stats;
  return (
    <>
      <div style={{position: 'absolute', left: 0, top: FILM_TOP, width: 1920, height: FILM_H, background: C.bg, opacity: 0.84 * ramp(t, at - 0.1, at + 0.5, easeInOut)}} />
      <div style={{position: 'absolute', left: 0, top: FILM_TOP, width: 1920, height: FILM_H, display: 'flex', alignItems: 'center', justifyContent: 'center', gap: 160}}>
        {(
          [
            [orig.jump, HERO.legend.orig, C.orig, at + 0.25],
            [proc.jump, HERO.legend.proc, C.proc, at + 0.75],
          ] as const
        ).map(([v, label, color, a]) => (
          <Reveal key={label} at={a}>
            <div style={{fontFamily: FONT, fontSize: 190, fontWeight: 500, letterSpacing: -8, lineHeight: 1, color}}>+{Math.round(v)} dB</div>
            <div style={{fontFamily: FONT, fontSize: 40, color: C.sub, marginTop: 18}}>{label}</div>
          </Reveal>
        ))}
      </div>
      <Reveal at={at + 1.3} style={{position: 'absolute', left: 0, width: 1920, top: FILM_TOP + FILM_H - 110, textAlign: 'center'}}>
        <div style={{fontFamily: FONT, fontSize: 32, color: C.sub}}>{HERO.jump}</div>
      </Reveal>
    </>
  );
};

/** The film's credit, small, in the corner of the picture. */
export const Credit: React.FC = () => (
  <div style={{position: 'absolute', right: M - 60, top: FILM_TOP + FILM_H - 46, fontFamily: MONO, fontSize: SIZE.small, color: 'rgba(255,255,255,0.42)'}}>
    Tears of Steel · (CC) Blender Foundation · CC BY 3.0
  </div>
);
