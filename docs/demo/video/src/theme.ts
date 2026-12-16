// The look of the animations: monochrome, flat, one typeface. The only
// colour on screen is the app's own.

export const C = {
  bg: '#070707',
  text: '#f4f4f4',
  sub: '#8d8d8d',
  faint: '#4d4d4d',
  hair: 'rgba(255,255,255,0.13)',
  orig: '#6e6e6e', // the film as released
  proc: '#ffffff', // the film through Sounds Good
};

export const FONT = "'Geist Variable', system-ui, sans-serif";
export const MONO = "'Geist Mono Variable', ui-monospace, monospace";

// Everything is laid out on a 1920x1080 canvas; make.py renders it smaller.
// The README shows the animations about 830 px wide (a phone: about 360), so
// a 1920 px design is shown at 0.43 (0.19): keep text at these sizes or larger.
export const SIZE = {
  headline: 84, // one line at the top of the hero
  title: 76, // a scene's title
  body: 36,
  label: 28,
  small: 22, // credits and footnotes only
  eyebrow: 26, // "01  Presets"
};
