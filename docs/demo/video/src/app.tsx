import React from 'react';
import {Freeze, OffthreadVideo, staticFile, useVideoConfig} from 'remotion';
import {D, Event} from './data';
import {easeInOut, keyframes, ramp, useT} from './ui';

/** The app's window in the takes: pixels at scale 2. */
export const WIN = {w: 880, h: 1380};

/**
 * Which part of the window fills the view: its left edge, top edge and width,
 * in window pixels (the height follows from the view's shape). With `t`, a
 * camera move: the view eases from one key to the next.
 */
export type Cam = {x: number; y: number; w: number};
export type CamKey = Cam & {t: number};

/** Dims the window except this rectangle (window pixels), between two take times. */
export type Spot = {x: number; y: number; w: number; h: number; from: number; to: number};

/**
 * A take of the real app. All times here are take times: seconds from the
 * start of the take's video (as in its events). `from` is the take time shown
 * at the start of the enclosing Sequence.
 */
export const AppView: React.FC<{
  take: string;
  from: number;
  left: number;
  top: number;
  width: number;
  height: number;
  cam: Cam | CamKey[];
  spots?: Spot[];
  pointer?: boolean;
  fadeBottom?: number; // px of the view's bottom edge that fade out
  freezeAt?: number; // take time to stop at (default: the end of the take)
}> = ({take, from, left, top, width, height, cam, spots = [], pointer = true, fadeBottom = 0, freezeAt}) => {
  const {fps} = useVideoConfig();
  const tk = D.takes[take];
  const stop = Math.min(freezeAt ?? Infinity, tk.duration - 0.1);
  const tt = Math.min(from + useT(), stop);

  const c = Array.isArray(cam) ? keyframes(tt, cam) : cam;
  const s = width / c.w;
  const x = Math.max(0, Math.min(WIN.w - c.w, c.x));
  const y = Math.max(0, Math.min(WIN.h - height / s, c.y));

  const video = (
    <OffthreadVideo
      src={staticFile(tk.src)}
      trimBefore={Math.round(from * fps)}
      muted
      style={{position: 'absolute', left: 0, top: 0, width: WIN.w, height: WIN.h}}
    />
  );
  const mask = fadeBottom ? `linear-gradient(to bottom, #000 calc(100% - ${fadeBottom}px), transparent)` : undefined;
  return (
    <div style={{position: 'absolute', left, top, width, height, borderRadius: 14, overflow: 'hidden', background: '#1b1b1b', maskImage: mask}}>
      <div style={{position: 'absolute', left: 0, top: 0, width: WIN.w, height: WIN.h, transformOrigin: '0 0', transform: `scale(${s}) translate(${-x}px, ${-y}px)`}}>
        {from + useT() > stop ? <Freeze frame={Math.round((stop - from) * fps)}>{video}</Freeze> : video}
        {spots.map((sp, i) => {
          const o = Math.min(ramp(tt, sp.from, sp.from + 0.5, easeInOut), 1 - ramp(tt, sp.to - 0.5, sp.to, easeInOut));
          return o <= 0 ? null : (
            <div
              key={i}
              style={{
                position: 'absolute',
                left: sp.x,
                top: sp.y,
                width: sp.w,
                height: sp.h,
                borderRadius: 10,
                boxShadow: `0 0 0 4000px rgba(7,7,7,${0.6 * o})`,
              }}
            />
          );
        })}
      </div>
      {pointer && <Pointer events={tk.events} tt={tt} map={(px, py) => [(px - x) * s, (py - y) * s]} />}
      <div style={{position: 'absolute', inset: 0, borderRadius: 14, boxShadow: 'inset 0 0 0 1px rgba(255,255,255,0.10)'}} />
    </div>
  );
};

/** A pointer that glides to each recorded click, drag and scroll of a take. */
const Pointer: React.FC<{events: Event[]; tt: number; map: (x: number, y: number) => [number, number]}> = ({events, tt, map}) => {
  const evs = events.filter((e) => e.what !== 'key');
  if (!evs.length) return null;
  type P = {t: number; x: number; y: number};
  const pts: P[] = [{t: -1e9, x: evs[0].x + 150, y: evs[0].y + 240}];
  let last = -1e9;
  for (const e of evs) {
    const arrive = e.t - 0.1;
    const leave = Math.max(last + 0.25, arrive - 0.75);
    const prev = pts[pts.length - 1];
    pts.push({t: leave, x: prev.x, y: prev.y}, {t: arrive, x: e.x, y: e.y});
    if (e.what === 'drag') {
      const end = e.t + (e.seconds ?? 1);
      pts.push({t: e.t, x: e.x, y: e.y}, {t: end, x: e.x1 ?? e.x, y: e.y});
      last = end;
    } else last = e.t;
  }
  let {x, y} = pts[0];
  for (let i = 1; i < pts.length; i++) {
    const a = pts[i - 1];
    const b = pts[i];
    if (tt >= b.t) {
      ({x, y} = b);
      continue;
    }
    if (tt > a.t) {
      // A drag moves the mouse at an even pace; the pointer glides elsewhere.
      const lin = evs.some((e) => e.what === 'drag' && Math.abs(e.t - a.t) < 1e-6);
      const p = lin ? (tt - a.t) / (b.t - a.t) : easeInOut((tt - a.t) / Math.max(0.001, b.t - a.t));
      x = a.x + (b.x - a.x) * p;
      y = a.y + (b.y - a.y) * p;
    }
    break;
  }
  let press = 0;
  let ripple: Event | null = null;
  for (const e of evs) {
    if (e.what === 'scroll') continue;
    const end = e.what === 'drag' ? e.t + (e.seconds ?? 1) : e.t + 0.12;
    if (tt >= e.t - 0.04 && tt <= end + 0.08) press = 1;
    if (tt >= e.t && tt < e.t + 0.5) ripple = e;
  }
  const appear = ramp(tt, evs[0].t - 1.5, evs[0].t - 1.1);
  const [sx, sy] = map(x, y);
  const r = ripple ? map(ripple.x, ripple.y) : null;
  const rp = ripple ? (tt - ripple.t) / 0.5 : 0;
  return (
    <>
      {r && (
        <div
          style={{
            position: 'absolute',
            left: r[0] - 34,
            top: r[1] - 34,
            width: 68,
            height: 68,
            borderRadius: 34,
            border: '2px solid rgba(255,255,255,0.9)',
            opacity: 1 - rp,
            transform: `scale(${0.3 + rp * 0.8})`,
          }}
        />
      )}
      <svg
        width={34}
        height={40}
        viewBox="0 0 17 20"
        style={{
          position: 'absolute',
          left: sx - 3,
          top: sy - 2,
          opacity: appear,
          transform: `scale(${1 - 0.12 * press})`,
          transformOrigin: '3px 2px',
          filter: 'drop-shadow(0 2px 4px rgba(0,0,0,0.6))',
        }}
      >
        <path d="M1.5 1.5 L1.5 16 L5.2 12.6 L7.8 18.4 L10.4 17.3 L7.9 11.6 L13 11.6 Z" fill="white" stroke="#000" strokeWidth={1} strokeLinejoin="round" />
      </svg>
    </>
  );
};

/** The take time of a take's first event of a kind (or with a label). */
export const eventAt = (take: string, match: string) => {
  const e = D.takes[take].events.find((ev) => ev.label === match || ev.what === match);
  if (!e) throw new Error(`no event "${match}" in take ${take}`);
  return e.t;
};
