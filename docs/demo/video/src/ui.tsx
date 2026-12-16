import React, {createContext, useContext} from 'react';
import {AbsoluteFill, Easing, interpolate, useCurrentFrame, useVideoConfig} from 'remotion';
import {C, FONT, MONO, SIZE} from './theme';

export const clamp = {extrapolateLeft: 'clamp', extrapolateRight: 'clamp'} as const;
export const ease = Easing.bezier(0.16, 1, 0.3, 1);
export const easeInOut = Easing.bezier(0.65, 0, 0.35, 1);

/** Time in seconds on the enclosing Sequence's clock. */
export const useT = () => useCurrentFrame() / useVideoConfig().fps;

/** Seconds to frames, at the composition's frame rate. */
export const useFrames = () => {
  const {fps} = useVideoConfig();
  return (s: number) => Math.round(s * fps);
};

/** 0 → 1 between two times, eased. */
export const ramp = (t: number, a: number, b: number, e = ease) => interpolate(t, [a, b], [0, 1], {...clamp, easing: e});

/**
 * Inside <Shown upto={s}>, whatever fades in before `s` seconds is already
 * there at the start: the opening frame of an animation is the one people
 * see while it loads, so it should not be half empty.
 */
const ShownCtx = createContext(-Infinity);
export const Shown: React.FC<{upto: number; children: React.ReactNode}> = ({upto, children}) => (
  <ShownCtx.Provider value={upto}>{children}</ShownCtx.Provider>
);
const useShownUpto = () => useContext(ShownCtx);

/** Fades in with a small rise at `at`, and out at `out`. */
export const Reveal: React.FC<{at: number; out?: number; dy?: number; dur?: number; style?: React.CSSProperties; children: React.ReactNode}> = ({
  at,
  out,
  dy = 14,
  dur = 0.7,
  style,
  children,
}) => {
  const t = useT();
  const p = at <= useShownUpto() ? 1 : ramp(t, at, at + dur);
  const o = out !== undefined ? 1 - ramp(t, out, out + 0.35, easeInOut) : 1;
  return <div style={{opacity: Math.min(p, o), transform: `translateY(${(1 - p) * dy}px)`, ...style}}>{children}</div>;
};

/** A scene: fades in and out, on a flat background. */
export const Scene: React.FC<{len: number; fadeIn?: number; fadeOut?: number; children: React.ReactNode}> = ({
  len,
  fadeIn = 0.45,
  fadeOut = 0.35,
  children,
}) => {
  const t = useT();
  const i = useShownUpto() > 0 || !fadeIn ? 1 : ramp(t, 0, fadeIn, easeInOut);
  const o = fadeOut ? 1 - ramp(t, len - fadeOut, len, easeInOut) : 1;
  return <AbsoluteFill style={{opacity: Math.min(i, o)}}>{children}</AbsoluteFill>;
};

export const Backdrop: React.FC = () => <AbsoluteFill style={{background: C.bg}} />;

type TextProps = {children: React.ReactNode; size?: number; color?: string; style?: React.CSSProperties};

export const Headline: React.FC<TextProps> = ({children, size = SIZE.title, color = C.text, style}) => (
  <div style={{fontFamily: FONT, fontSize: size, fontWeight: 500, letterSpacing: -size * 0.035, lineHeight: 1.08, color, textWrap: 'balance', ...style}}>
    {children}
  </div>
);

export const Body: React.FC<TextProps> = ({children, size = SIZE.body, color = C.sub, style}) => (
  <div style={{fontFamily: FONT, fontSize: size, fontWeight: 400, lineHeight: 1.4, letterSpacing: -size * 0.008, color, ...style}}>
    {children}
  </div>
);

/** "01  Presets": a small numbered label over a scene's title. */
export const Eyebrow: React.FC<{n: string; children: React.ReactNode; style?: React.CSSProperties}> = ({n, children, style}) => (
  <div style={{fontFamily: MONO, fontSize: SIZE.eyebrow, letterSpacing: 0.5, color: C.sub, ...style}}>
    <span style={{color: C.faint, marginRight: 22}}>{n}</span>
    {children}
  </div>
);

export const Mono: React.FC<TextProps> = ({children, size = SIZE.small, color = C.faint, style}) => (
  <div style={{fontFamily: MONO, fontSize: size, color, ...style}}>{children}</div>
);

/** The app's icon: five rounded bars. */
export const Logo: React.FC<{size: number; color?: string}> = ({size, color = C.text}) => {
  const heights = [0.42, 0.72, 0.96, 0.72, 0.42];
  const margin = 0.1;
  const bar = (1 - 2 * margin) / (5 + 4 * 0.6);
  const r = bar / 2;
  return (
    <svg width={size} height={size} viewBox="0 0 1 1">
      {heights.map((h, i) => {
        const half = h * (0.5 - margin);
        const cx = margin + r + i * bar * 1.6;
        return <rect key={i} x={cx - r} y={0.5 - half} width={bar} height={half * 2} rx={r} fill={color} />;
      })}
    </svg>
  );
};

/** Piecewise-eased keyframes: the value at `t` of [{t, ...numbers}]. */
export function keyframes<K extends string>(t: number, frames: ({t: number} & Record<K, number>)[]): Record<K, number> {
  const i = frames.findIndex((f) => f.t > t);
  if (i === 0) return frames[0];
  if (i === -1) return frames[frames.length - 1];
  const a = frames[i - 1];
  const b = frames[i];
  const p = easeInOut(Math.min(1, Math.max(0, (t - a.t) / (b.t - a.t))));
  const out = {} as Record<K, number>;
  for (const k of Object.keys(b) as K[]) out[k] = a[k] + (b[k] - a[k]) * p;
  return out;
}
