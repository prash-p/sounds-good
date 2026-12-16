import React from 'react';
import {D} from './data';
import {C, FONT, MONO, SIZE} from './theme';
import {ramp, useT} from './ui';

const STEP = 0.1; // seconds between loudness values

/** The loudness scale of the chart, in LUFS. */
export const RANGE = {lo: -35, hi: 0, grid: [-30, -20, -10, 0]};

export const yOf = (lufs: number, h: number) => (1 - (Math.min(RANGE.hi, Math.max(RANGE.lo, lufs)) - RANGE.lo) / (RANGE.hi - RANGE.lo)) * h;

/** The loudness at clip time `s`, between the measured points. */
export const valueAt = (vals: number[], s: number) => {
  const i = Math.max(0, Math.min(vals.length - 1, s / STEP));
  const a = Math.floor(i);
  const b = Math.min(vals.length - 1, a + 1);
  return vals[a] + (vals[b] - vals[a]) * (i - a);
};

const path = (vals: number[], upto: number, w: number, h: number) => {
  const len = D.hero.clipLen;
  const end = Math.min(upto, len);
  if (end <= 0) return '';
  const pts: string[] = [];
  for (let s = 0; s < end; s += STEP) pts.push(`${((s / len) * w).toFixed(1)},${yOf(valueAt(vals, s), h).toFixed(1)}`);
  pts.push(`${((end / len) * w).toFixed(1)},${yOf(valueAt(vals, end), h).toFixed(1)}`);
  return 'M' + pts.join(' L');
};

/**
 * Loudness over the hero's film clip: as released (grey) and as Sounds Good
 * played it (white), drawn up to clip time `upto`. Coordinates: the plot area.
 */
export const Chart: React.FC<{left: number; top: number; width: number; height: number; upto: number}> = ({
  left,
  top,
  width: w,
  height: h,
  upto,
}) => {
  const len = D.hero.clipLen;
  const cutX = (D.hero.cutAt / len) * w;
  const label = {fontFamily: MONO, fontSize: SIZE.small, fill: C.faint};
  const head = (vals: number[], color: string) =>
    upto > 0 && upto < len ? <circle cx={(upto / len) * w} cy={yOf(valueAt(vals, upto), h)} r={6} fill={color} /> : null;
  return (
    <svg style={{position: 'absolute', left, top, overflow: 'visible'}} width={w} height={h}>
      {RANGE.grid.map((g) => (
        <g key={g}>
          <line x1={0} x2={w} y1={yOf(g, h)} y2={yOf(g, h)} stroke={C.hair} strokeWidth={1.5} />
          <text x={-16} y={yOf(g, h) + 7} textAnchor="end" {...label}>
            {g}
          </text>
        </g>
      ))}
      <line x1={cutX} x2={cutX} y1={0} y2={h} stroke={C.hair} strokeWidth={1.5} strokeDasharray="3 7" />
      <text x={0} y={h + 40} {...label} fontSize={SIZE.label} fill={C.sub} fontFamily={FONT}>
        whisper
      </text>
      <text x={cutX + 14} y={h + 40} {...label} fontSize={SIZE.label} fill={C.sub} fontFamily={FONT}>
        gunfight
      </text>
      <text x={w} y={h + 40} textAnchor="end" {...label}>
        LUFS
      </text>
      <path d={path(D.hero.orig, upto, w, h)} fill="none" stroke={C.orig} strokeWidth={4} strokeLinejoin="round" strokeLinecap="round" />
      <path d={path(D.hero.proc, upto, w, h)} fill="none" stroke={C.proc} strokeWidth={4.5} strokeLinejoin="round" strokeLinecap="round" />
      {head(D.hero.orig, C.orig)}
      {head(D.hero.proc, C.proc)}
    </svg>
  );
};

/** A short line and a word: the chart's legend. */
export const Key: React.FC<{color: string; children: React.ReactNode}> = ({color, children}) => (
  <span style={{display: 'inline-flex', alignItems: 'center', gap: 14, color}}>
    <span style={{display: 'inline-block', width: 30, height: 4, borderRadius: 2, background: color}} />
    {children}
  </span>
);

/**
 * A bracket from one loudness to another, growing from `at`, with a label.
 * `x`, `top` and `h`: the bracket's place and the chart's plot area.
 */
export const Jump: React.FC<{x: number; top: number; h: number; from: number; to: number; at: number; color: string}> = ({
  x,
  top,
  h,
  from,
  to,
  at,
  color,
}) => {
  const p = ramp(useT(), at, at + 0.7);
  if (p <= 0) return null;
  const y1 = top + yOf(from, h);
  const y2 = top + yOf(from + (to - from) * p, h);
  return (
    <svg style={{position: 'absolute', left: 0, top: 0, overflow: 'visible'}} width={1} height={1}>
      <g stroke={color} strokeWidth={2.5}>
        <line x1={x} x2={x} y1={y1} y2={y2} />
        <line x1={x - 9} x2={x + 9} y1={y1} y2={y1} />
        <line x1={x - 9} x2={x + 9} y1={y2} y2={y2} />
      </g>
    </svg>
  );
};
