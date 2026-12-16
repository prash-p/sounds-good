import '@fontsource-variable/geist';
import '@fontsource-variable/geist-mono';
import React, {useEffect, useState} from 'react';
import {CalculateMetadataFunction, Composition, continueRender, delayRender} from 'remotion';
import {Hero, HERO_LENGTH} from './Hero';
import {Promo, PROMO_LENGTH} from './Promo';
import {Tour, TOUR_LENGTH} from './Tour';

/** Holds the render until the typefaces are loaded. */
const Fonts: React.FC<{children: React.ReactNode}> = ({children}) => {
  const [handle] = useState(() => delayRender('fonts'));
  useEffect(() => {
    Promise.all([
      document.fonts.load("500 80px 'Geist Variable'"),
      document.fonts.load("400 30px 'Geist Variable'"),
      document.fonts.load("400 22px 'Geist Mono Variable'"),
    ])
      .then(() => document.fonts.ready)
      .then(() => continueRender(handle));
  }, [handle]);
  return <>{children}</>;
};

type Props = {fps: number};

// make.py passes the frame rate (--props); the length follows from it.
const metadata =
  (seconds: number): CalculateMetadataFunction<Props> =>
  ({props}) => ({fps: props.fps, durationInFrames: Math.round(seconds * props.fps)});

const withFonts = (C: React.FC) => () => (
  <Fonts>
    <C />
  </Fonts>
);

export const Root: React.FC = () => (
  <>
    <Composition
      id="Hero"
      component={withFonts(Hero)}
      width={1920}
      height={1080}
      fps={15}
      durationInFrames={1}
      defaultProps={{fps: 15}}
      calculateMetadata={metadata(HERO_LENGTH)}
    />
    <Composition
      id="Tour"
      component={withFonts(Tour)}
      width={1920}
      height={1080}
      fps={12}
      durationInFrames={1}
      defaultProps={{fps: 12}}
      calculateMetadata={metadata(TOUR_LENGTH)}
    />
    <Composition
      id="Promo"
      component={withFonts(Promo)}
      width={1920}
      height={1080}
      fps={30}
      durationInFrames={1}
      defaultProps={{fps: 30}}
      calculateMetadata={metadata(PROMO_LENGTH)}
    />
  </>
);
