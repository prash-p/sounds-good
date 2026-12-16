# Third-party notices

## Demo animations

The demo animations (`docs/demo.webp`, `docs/tour.webp`), the promo video made by the same code,
and that code (`docs/demo/`) are not part of the program. They show excerpts of the film
*Tears of Steel*, (CC) Blender Foundation | [mango.blender.org](https://mango.blender.org),
licensed under [Creative Commons Attribution 3.0](https://creativecommons.org/licenses/by/3.0/).
The excerpts are shortened and shown both as released and as processed by Sounds Good, and their
sound is played through Sounds Good while the app is filmed. The text in the animations is set in
[Geist](https://vercel.com/font) (SIL Open Font License 1.1).

## In the program

Sounds Good includes the following, compiled into the program.

### Silero VAD

The speech detector is a Rust rewrite of the network of [Silero VAD](https://github.com/snakers4/silero-vad)
version 6 (the 16 kHz model), and uses its trained weights.

```text
MIT License

Copyright (c) 2020-present Silero Team

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.```
