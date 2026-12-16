// The short animation at the top of the README: a whisper, then a gunfight,
// full width, with live meters of its loudness as released and through Sounds
// Good. About 13 s, and it loops. It is silent: the meters carry the sound.
import React from 'react';
import {AbsoluteFill, Freeze, Sequence} from 'remotion';
import {HERO} from './content';
import {Film} from './film';
import {blast, CLIP, Credit, CUT, FILM_TOP, Lines, Meter, PASS, Result} from './opening';
import {Backdrop, easeInOut, ramp, useFrames, useT} from './ui';

// The timeline, in seconds.
const RESULT = PASS + 0.1; // the film has played: the jumps in loudness are shown
const END = RESULT + 4.0; // everything fades out...
const LOOP = END + 0.45; // ...and the opening frame fades back in
export const HERO_LENGTH = LOOP + 0.5;

const Body: React.FC = () => {
  const t = useT();
  const ct = CLIP.from + Math.min(t, PASS);
  return (
    <AbsoluteFill>
      <Lines
        t={t}
        lines={[
          {text: HERO.whisper, at: 0},
          {text: HERO.gunfight, at: CUT, snap: true},
          {text: HERO.fixed, at: RESULT},
        ]}
      />
      <Film left={0} top={FILM_TOP} width={1920} ct={ct} hit={blast(t - CUT)} />
      <Credit />
      <Result t={t} at={RESULT} />
      <Meter which="orig" row={0} ct={ct} figureAt={CUT + 0.4} />
      <Meter which="proc" row={1} ct={ct} figureAt={CUT + 0.8} />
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
