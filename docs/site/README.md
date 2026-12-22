# The vuna site

A static page with no build step. Open it through any web server, for example
`python3 -m http.server -d docs/site`, and visit `http://localhost:8000/`.

The page is one film. The scroll position is its time, and the player at the bottom plays,
seeks and jumps by moving the scroll. It loads nothing from other hosts.

| File | What it does |
| --- | --- |
| `index.html` | The words, in English, with Japanese beside them in `data-ja` |
| `js/main.js` | Time, player, keys, command palette and what the film shows at each second |
| `js/film.js` | Drawing: the landscapes, the leaf, the cards, the boat |
| `js/shaders.js` | GLSL: depth parallax, water, clouds, aurora, cuts, mask, finish |
| `js/sound.js` | The generated music, off until someone turns it on |
| `img/*-depth.png` | Red is nearness, green is water, blue is sky |

The landscapes come from `scripts/demo-media`; the depth is measured from the same scenes.
`img/preview.webp` holds the seek bar's previews, one frame every 4 seconds, 8 across. Take
the frames again when a scene changes: `?fixed=1` stops the clock and offers `vuna.stateAt`
and `vuna.film.draw` in the console.

The Japanese fonts are cut down to the characters in use. After changing Japanese text, cut them
again with `pyftsubset` from the full Zen Kaku Gothic New (500 and 900), or new characters fall
back to a system font.

Without WebGL each chapter shows a still picture. With reduced motion set, nothing drifts.

`vendor/three.min.js` is [three.js](https://threejs.org) 0.187.0 (MIT), bundled with only the
parts in use. The fonts are under the SIL Open Font License. App screenshots are the ones in
`docs/images`.
