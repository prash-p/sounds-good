import React from 'react';
import {Img, OffthreadVideo, Sequence, staticFile, useVideoConfig} from 'remotion';
import {D} from './data';
import {C, FONT, MONO, SIZE} from './theme';
import {useT} from './ui';

export const FILM_ASPECT = 800 / 1920;

/**
 * The hero's film clip (the whisper, then the gunfight), with subtitles.
 * `start`: the time on the enclosing Sequence's clock at which it plays. Before
 * that it shows its first frame, after it its last.
 */
export const Film: React.FC<{left: number; top: number; width: number; start: number}> = ({left, top, width, start}) => {
  const {fps} = useVideoConfig();
  const ct = useT() - start;
  const height = width * FILM_ASPECT;
  const len = D.hero.clipLen;
  const sub = D.hero.subtitles.find(([a, b]) => ct >= a && ct < b);
  const fill = {position: 'absolute', left: 0, top: 0, width, height} as const;
  return (
    <div style={{position: 'absolute', left, top, width, height, borderRadius: 10, overflow: 'hidden', background: '#000'}}>
      {ct < 0 && <Img src={staticFile('film_first.jpg')} style={fill} />}
      {ct >= len - 1 / fps && <Img src={staticFile('film_last.jpg')} style={fill} />}
      <Sequence from={Math.round(start * fps)} durationInFrames={Math.floor(len * fps)} layout="none">
        <OffthreadVideo src={staticFile('film.mp4')} muted style={fill} />
      </Sequence>
      {sub && (
        <div
          style={{
            position: 'absolute',
            bottom: height * 0.07,
            width: '100%',
            textAlign: 'center',
            fontFamily: FONT,
            fontWeight: 500,
            fontSize: Math.round(width * 0.036),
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
