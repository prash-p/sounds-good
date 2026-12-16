// What `make.py prepare` measured: the takes of the app, the loudness of the
// hero's film clip as released and as the app played it, and its subtitles.
import raw from './data.gen.json';

export type Event = {
  what: 'click' | 'scroll' | 'drag' | 'key';
  t: number; // seconds from the start of the take's video
  x: number; // window pixels at scale 2 (880x1380)
  y: number;
  x1?: number; // drag: where it ends
  seconds?: number; // drag: how long it takes
  label?: string;
  key?: string;
};

export type Take = {src: string; duration: number; events: Event[]};

type Part = {whisper: number; gunfight: number; jump: number};

export type Data = {
  takes: Record<string, Take>;
  hero: {
    take: string;
    filmAt: number; // where the film clip starts in the hero take's video
    clipLen: number;
    cutAt: number; // the cut from the whisper to the gunfight, in clip seconds
    orig: number[]; // momentary loudness (LUFS, of the 400 ms up to each point) every 0.1 s of the clip, as released
    proc: number[]; // ...and as Sounds Good played it
    stats: {orig: Part; proc: Part}; // integrated loudness of each part, and the jump
    subtitles: [number, number, string][]; // clip seconds
  };
};

export const D = raw as unknown as Data;
