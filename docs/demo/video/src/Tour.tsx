// The longer animation further down the README: the app's features in the
// real app, how it works, where it runs. About 50 s, and it loops.
import React from 'react';
import {AbsoluteFill, Freeze, Sequence} from 'remotion';
import {AppView, CamKey, eventAt, Spot} from './app';
import {TOUR} from './content';
import {D} from './data';
import {C, FONT, MONO} from './theme';
import {Backdrop, Body, easeInOut, Eyebrow, Headline, Logo, Mono, ramp, Reveal, Scene, Shown, useFrames, useT} from './ui';

// ------------------------------------------------------------------ Layout
const M = 130; // the margin
const APP = {w: 840, h: 920}; // the view of the app
const APP_X = 1920 - M - APP.w;
const APP_Y = (1080 - APP.h) / 2;
const TEXT_W = APP_X - 70 - M;
export const FULL = 880; // a camera that shows the window's full width

/** A scene with the app: its title and words on the left, a take on the right. */
const WithApp: React.FC<{
  take: string;
  from: number; // the take time at which the scene starts
  n: string;
  label: string;
  title: string;
  cam: CamKey[];
  spots?: Spot[];
  children?: React.ReactNode;
}> = ({take, from, n, label, title, cam, spots, children}) => (
  <AbsoluteFill>
    <div style={{position: 'absolute', left: M, top: 0, bottom: 0, width: TEXT_W, display: 'flex', flexDirection: 'column', justifyContent: 'center'}}>
      <Reveal at={0.05}>
        <Eyebrow n={n}>{label}</Eyebrow>
      </Reveal>
      <Reveal at={0.2}>
        <Headline style={{marginTop: 22}}>{title}</Headline>
      </Reveal>
      <div style={{marginTop: 44}}>{children}</div>
    </div>
    <Reveal at={0} dy={20}>
      <AppView take={take} from={from} left={APP_X} top={APP_Y} width={APP.w} height={APP.h} cam={cam} spots={spots} />
    </Reveal>
  </AbsoluteFill>
);

/** A take time on the clock of a scene that starts at take time `from`. */
const local = (from: number) => (takeTime: number) => takeTime - from;
const eventsOf = (take: string) => D.takes[take].events;

// ------------------------------------------------------------------ 01 Presets
const PRESETS_FROM = 0.5;
const Presets: React.FC = () => {
  const tt = useT() + PRESETS_FROM;
  // Which preset is on: Movie (the take's settings) at first, then each click's.
  const clicks = [{t: -1e9, label: 'Movie'}, ...eventsOf('presets').filter((e) => e.what === 'click').map((e) => ({t: e.t, label: e.label}))];
  const lit = (name: string) => {
    let cur = 0;
    clicks.forEach((c, j) => tt >= c.t && (cur = j));
    const p = ramp(tt, clicks[cur].t, clicks[cur].t + 0.25);
    const now = clicks[cur].label === name;
    const before = cur > 0 && clicks[cur - 1].label === name;
    if (now) return before ? 1 : cur === 0 ? 1 : p;
    return before ? 1 - p : 0;
  };
  return (
    <WithApp take="presets" from={PRESETS_FROM} cam={[{t: 0, x: 0, y: 0, w: FULL}]} {...TOUR.presets}>
      {TOUR.presets.items.map(([name, text], i) => {
        const l = lit(name);
        return (
          <Reveal key={name} at={0.35 + i * 0.08}>
            <div style={{position: 'relative', padding: '14px 0 14px 30px', fontFamily: FONT}}>
              <div style={{position: 'absolute', left: 0, top: 16, bottom: 16, width: 3, background: C.text, opacity: l}} />
              <div style={{fontSize: 44, fontWeight: 500, letterSpacing: -1, color: C.text, opacity: 0.4 + 0.6 * l}}>{name}</div>
              <div style={{fontSize: 30, color: C.text, opacity: 0.32 + 0.4 * l, marginTop: 2}}>{text}</div>
            </div>
          </Reveal>
        );
      })}
    </WithApp>
  );
};

// ------------------------------------------------------------------ 02 Fine tuning
const FINE_FROM = 0.5;
const Fine: React.FC = () => {
  const scroll = eventAt('fine', 'scroll');
  const drag = eventAt('fine', 'drag');
  const at = local(FINE_FROM);
  return (
    <WithApp
      take="fine"
      from={FINE_FROM}
      {...TOUR.fine}
      cam={[
        {t: scroll + 0.1, x: 0, y: 416, w: FULL}, // the window's lower half, with the sections
        {t: scroll + 0.7, x: 0, y: 160, w: FULL}, // Fine tuning, opened
      ]}
      spots={[{x: 16, y: 388, w: 848, h: 56, from: drag - 0.3, to: 99}]}
    >
      <Reveal at={0.35}>
        <Body>{TOUR.fine.body}</Body>
      </Reveal>
      <Reveal at={at(drag)}>
        <Body color={C.text} style={{marginTop: 30}}>
          {TOUR.fine.then}
        </Body>
      </Reveal>
    </WithApp>
  );
};

// ------------------------------------------------------------------ 03 Automatic presets
const AUTO_FROM = 0.5;
const Auto: React.FC = () => {
  const t = useT();
  const scroll = eventAt('auto', 'scroll');
  const at = local(AUTO_FROM);
  return (
    <WithApp
      take="auto"
      from={AUTO_FROM}
      {...TOUR.auto}
      cam={[
        {t: scroll + 0.1, x: 0, y: 416, w: FULL},
        {t: scroll + 0.7, x: 0, y: 200, w: FULL}, // the rules
      ]}
      spots={[{x: 20, y: 862, w: 844, h: 196, from: scroll + 0.9, to: 99}]}
    >
      <Reveal at={0.35}>
        <Body>{TOUR.auto.body}</Body>
      </Reveal>
      <div style={{marginTop: 30}}>
        {TOUR.auto.rules.map(([when, preset], i) => {
          const now = i === TOUR.auto.rules.length - 1;
          const lit = now ? ramp(t, at(scroll + 0.9), at(scroll + 1.4)) : 0;
          return (
            <Reveal key={when} at={0.5 + i * 0.08}>
              <div style={{position: 'relative', display: 'flex', alignItems: 'baseline', padding: '12px 0 12px 30px', fontFamily: FONT, fontSize: 32}}>
                <div style={{position: 'absolute', left: 0, top: 14, bottom: 14, width: 3, background: C.text, opacity: lit}} />
                <span style={{width: 400, color: C.text, opacity: 0.45 + 0.55 * lit}}>{when}</span>
                <span style={{fontWeight: 500, color: C.text, opacity: 0.45 + 0.55 * lit}}>{preset}</span>
                {now && <span style={{marginLeft: 22, fontFamily: MONO, fontSize: 22, color: C.sub, opacity: lit}}>{TOUR.auto.now}</span>}
              </div>
            </Reveal>
          );
        })}
      </div>
    </WithApp>
  );
};

// ------------------------------------------------------------------ 04 Surround sound
const SURROUND_FROM = 0.5;
const Surround: React.FC = () => {
  const menu = eventAt('surround', 'Surround sound');
  const close = eventAt('surround', 'key');
  return (
    <WithApp
      take="surround"
      from={SURROUND_FROM}
      {...TOUR.surround}
      cam={[
        {t: menu - 0.6, x: 0, y: 416, w: FULL},
        {t: menu + 0.1, x: 0, y: 640, w: 800}, // closer, on the menu
      ]}
      spots={[{x: 24, y: 1100, w: 836, h: 200, from: menu + 0.1, to: close + 0.3}]}
    >
      <Reveal at={0.35}>
        <Body>{TOUR.surround.body}</Body>
      </Reveal>
    </WithApp>
  );
};

// ------------------------------------------------------------------ 05 Under the hood
const Hood: React.FC = () => {
  const t = useT();
  const H = TOUR.hood;
  const W = 380;
  const G = 66;
  const X0 = (1920 - (4 * W + 3 * G)) / 2;
  const Y = 560; // the stages
  // The stages light up one after another.
  const CYCLE = 0.9;
  const active = t > 2.0 ? Math.floor((t - 2.0) / CYCLE) % 4 : -1;
  const since = t > 2.0 ? (t - 2.0) % CYCLE : 0;
  const lum = (i: number) => {
    if (active < 0) return 1;
    if (i === active) return 0.45 + 0.55 * ramp(since, 0, 0.25);
    if (i === (active + 3) % 4) return 1 - 0.55 * ramp(since, 0, 0.25);
    return 0.45;
  };
  const bracketY = Y - 74;
  return (
    <AbsoluteFill>
      <div style={{position: 'absolute', left: X0, top: 96}}>
        <Reveal at={0.05}>
          <Eyebrow n={H.n}>{H.label}</Eyebrow>
        </Reveal>
        <Reveal at={0.2}>
          <Headline style={{marginTop: 22}}>{H.title}</Headline>
        </Reveal>
      </div>
      <Reveal at={0.5} style={{position: 'absolute', left: X0, top: 330, width: 2 * W + G + 200}}>
        <div style={{fontFamily: FONT, fontSize: 40, fontWeight: 500, color: C.text, letterSpacing: -0.8}}>{H.detector[0]}</div>
        <Body size={30} style={{marginTop: 8}}>
          {H.detector[1]}
        </Body>
      </Reveal>
      <svg style={{position: 'absolute', left: 0, top: 0, overflow: 'visible'}} width={1} height={1}>
        <g opacity={ramp(t, 0.9, 1.3)} stroke="rgba(255,255,255,0.35)" strokeWidth={2} fill="none">
          <path d={`M ${X0 + (W + G) / 2} ${bracketY - 44} V ${bracketY}`} />
          <path d={`M ${X0} ${bracketY} H ${X0 + W + G}`} />
          <path d={`M ${X0 + 1} ${bracketY} V ${Y - 26}`} />
          <path d={`M ${X0 + W + G + 1} ${bracketY} V ${Y - 26}`} />
        </g>
        {[0, 1, 2].map((i) => {
          const x = X0 + (i + 1) * W + i * G + 14;
          const y = Y + 26;
          return (
            <g key={i} opacity={ramp(t, 0.9 + i * 0.15, 1.2 + i * 0.15)} stroke={C.faint} strokeWidth={2.5} fill="none">
              <path d={`M ${x} ${y} H ${x + G - 28}`} />
              <path d={`M ${x + G - 36} ${y - 8} L ${x + G - 28} ${y} L ${x + G - 36} ${y + 8}`} />
            </g>
          );
        })}
      </svg>
      {H.stages.map(([title, text], i) => (
        <Reveal key={title} at={0.7 + i * 0.15} style={{position: 'absolute', left: X0 + i * (W + G), top: Y, width: W}}>
          <div style={{opacity: lum(i)}}>
            <div style={{fontFamily: FONT, fontSize: 40, fontWeight: 500, color: C.text, letterSpacing: -0.8}}>{title}</div>
            <Body size={30} style={{marginTop: 10}}>
              {text}
            </Body>
          </div>
        </Reveal>
      ))}
      <Reveal at={1.6} style={{position: 'absolute', left: X0, top: 790, width: 4 * W + 3 * G}}>
        <div style={{height: 1.5, background: C.hair, marginBottom: 40}} />
        <div style={{display: 'flex'}}>
          {H.stats.map(([v, l]) => (
            <div key={v} style={{flex: 1, fontFamily: FONT}}>
              <div style={{fontSize: 64, fontWeight: 500, color: C.text, letterSpacing: -2, lineHeight: 1}}>{v}</div>
              <Body size={30} style={{marginTop: 12}}>
                {l}
              </Body>
            </div>
          ))}
        </div>
      </Reveal>
    </AbsoluteFill>
  );
};

// ------------------------------------------------------------------ 06 Platforms
const Platforms: React.FC = () => {
  const P = TOUR.platforms;
  const CW = 500;
  const CG = 70;
  const X0 = (1920 - (3 * CW + 2 * CG)) / 2;
  return (
    <AbsoluteFill>
      <div style={{position: 'absolute', left: X0, top: 200, width: 3 * CW + 2 * CG}}>
        <Reveal at={0.05}>
          <Eyebrow n={P.n}>{P.label}</Eyebrow>
        </Reveal>
        <Reveal at={0.2}>
          <Headline style={{marginTop: 22}}>{P.title}</Headline>
        </Reveal>
        <Reveal at={0.4}>
          <Body style={{marginTop: 18}}>{P.body}</Body>
        </Reveal>
      </div>
      <div style={{position: 'absolute', left: X0, top: 600, display: 'flex', gap: CG}}>
        {P.columns.map(([os, a, b], i) => (
          <Reveal key={os} at={0.7 + i * 0.12} style={{width: CW}}>
            <div style={{height: 1.5, background: C.hair, marginBottom: 34}} />
            <div style={{fontFamily: FONT, fontSize: 48, fontWeight: 500, color: C.text, letterSpacing: -1.2}}>{os}</div>
            <Body size={32} style={{marginTop: 14}}>
              {a}
              <br />
              {b}
            </Body>
          </Reveal>
        ))}
      </div>
    </AbsoluteFill>
  );
};

// ------------------------------------------------------------------ End
/** The last card: the name, where to get it. The promo ends on it too. */
export const End: React.FC = () => {
  const E = TOUR.end;
  return (
    <AbsoluteFill style={{alignItems: 'center', justifyContent: 'center'}}>
      <div style={{display: 'flex', alignItems: 'center', gap: 34, marginTop: -90}}>
        <Reveal at={0.05}>
          <Logo size={124} />
        </Reveal>
        <Reveal at={0.2}>
          <Headline size={112}>{E.name}</Headline>
        </Reveal>
      </div>
      <Reveal at={0.45} style={{marginTop: 40}}>
        <div style={{fontFamily: MONO, fontSize: 44, color: C.text, letterSpacing: -0.5}}>
          <span style={{color: C.sub}}>{E.url[0]}</span>
          {E.url[1]}
        </div>
      </Reveal>
      <Reveal at={0.7} style={{marginTop: 26}}>
        <Body size={34}>{E.line}</Body>
      </Reveal>
      <Reveal at={1.0} style={{position: 'absolute', bottom: 60}}>
        <Mono>{E.credit}</Mono>
      </Reveal>
    </AbsoluteFill>
  );
};

// ------------------------------------------------------------------ The timeline
const until = (take: string, from: number, tail = 0) => D.takes[take].duration - from - tail;

/** The scenes in order, and how long each lasts (seconds). */
const SCENES: [React.FC, number][] = [
  [Presets, until('presets', PRESETS_FROM, 0.6)],
  [Fine, until('fine', FINE_FROM, 0.2)],
  [Auto, until('auto', AUTO_FROM, 0.2)],
  [Surround, until('surround', SURROUND_FROM, 0.2)],
  [Hood, 7.0],
  [Platforms, 5.5],
  [End, 4.2],
];
const OPENING = 1.0; // reveals in the first scene's first second are already there at the start
const LOOP_FADE = 0.5; // the end fades back into the opening frame
const BODY_LENGTH = SCENES.reduce((s, [, len]) => s + len, 0);
export const TOUR_LENGTH = BODY_LENGTH + LOOP_FADE;

const Scenes: React.FC = () => {
  const f = useFrames();
  let at = 0;
  return (
    <>
      {SCENES.map(([S, len], i) => {
        const start = at;
        at += len;
        const scene = (
          <Scene len={len}>
            <S />
          </Scene>
        );
        return (
          <Sequence key={i} from={f(start)} durationInFrames={f(start + len) - f(start)}>
            {i === 0 ? <Shown upto={OPENING}>{scene}</Shown> : scene}
          </Sequence>
        );
      })}
    </>
  );
};

export const Tour: React.FC = () => {
  const t = useT();
  const f = useFrames();
  return (
    <AbsoluteFill>
      <Backdrop />
      <Scenes />
      <Sequence from={f(BODY_LENGTH)}>
        <AbsoluteFill style={{opacity: ramp(t, BODY_LENGTH, TOUR_LENGTH, easeInOut)}}>
          <Freeze frame={0}>
            <Scenes />
          </Freeze>
        </AbsoluteFill>
      </Sequence>
    </AbsoluteFill>
  );
};
