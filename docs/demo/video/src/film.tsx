import React from 'react';
import {Freeze, OffthreadVideo, staticFile, useCurrentFrame, useVideoConfig} from 'remotion';
import {D} from './data';
import {C, FONT, MONO, SIZE} from './theme';

export const FILM_ASPECT = 800 / 1920;

/** A number in -1..1 that changes every frame, the same on every render. */
const jitter = (n: number) => {
  const x = Math.sin(n * 12.9898) * 43758.5453;
  return 2 * (x - Math.floor(x)) - 1;
};

/**
 * The hero's film clip (the whisper, then the gunfight), with subtitles,
 * showing the frame at clip time `ct` (seconds): a scene drives it, so it can
 * play, hold or run backwards. `hit` (0-1) shakes the picture, for the blast.
 */
export const Film: React.FC<{left: number; top: number; width: number; ct: number; hit?: number; radius?: number}> = ({
  left,
  top,
  width,
  ct,
  hit = 0,
  radius = 0,
}) => {
  const {fps} = useVideoConfig();
  const n = useCurrentFrame();
  const height = width * FILM_ASPECT;
  const c = Math.max(0, Math.min(D.hero.clipLen - 1 / 24, ct));
  const sub = D.hero.subtitles.find(([a, b]) => c >= a && c < b);
  const fill = {position: 'absolute', left: 0, top: 0, width, height} as const;
  // The picture is enlarged a little while it shakes, so its edges stay out of view.
  const shake = `translate(${hit * 16 * jitter(n)}px, ${hit * 10 * jitter(n + 101)}px) scale(${1 + 0.045 * hit})`;
  return (
    <div style={{position: 'absolute', left, top, width, height, borderRadius: radius, overflow: 'hidden', background: '#000'}}>
      <div style={{...fill, transform: shake}}>
        <Freeze frame={Math.round(c * fps)}>
          <OffthreadVideo src={staticFile('film.mp4')} muted style={fill} />
        </Freeze>
      </div>
      {sub && (
        <div
          style={{
            position: 'absolute',
            bottom: height * 0.075,
            width: '100%',
            textAlign: 'center',
            fontFamily: FONT,
            fontWeight: 500,
            fontSize: Math.round(width * 0.028),
            color: '#fff',
            textShadow: '0 1px 6px rgba(0,0,0,0.9)',
          }}
        >
          {sub[2]}
        </div>
      )}
    </div>
  );
};

export const FilmCredit: React.FC<{style?: React.CSSProperties}> = ({style}) => (
  <div style={{position: 'absolute', fontFamily: MONO, fontSize: SIZE.small, color: C.faint, ...style}}>
    Tears of Steel · (CC) Blender Foundation · CC BY 3.0
  </div>
);
