# The vuna site

A static page with no build step. Open it through any web server, for example
`python3 -m http.server -d docs/site`, and visit `http://localhost:8000/`.

It is an ordinary scrolling page. Nothing on it is tied to the scroll position. The lake at the
top and the aurora at the bottom move with time and follow the mouse. It loads nothing from
other hosts.

| File | What it does |
| --- | --- |
| `index.html` | The words, in English, with Japanese beside them in `data-ja` |
| `css/site.css` | The layout, in light and dark |
| `js/main.js` | Language, the copy button, and when each landscape loads and draws |
| `js/scene.js` | Draws one landscape, with its leaves and the logo |
| `js/shaders.js` | GLSL for the depth, water, clouds, aurora and glow |
| `img/*-depth.png` | Red is nearness, green is water, blue is sky |
| `video/vuna.mp4` | The introduction video, 1600×900 |

The landscapes come from `scripts/demo-media`; the depth is measured from the same scenes. Each
landscape draws only while it is on the screen. Without WebGL its still picture stays, and with
reduced motion set it does not move.

The screenshots in `img/app` come from `docs/images`, some of them cropped. `song.webp` and
`assistant.webp` are frames of the introduction video.

The Japanese fonts are cut down to the characters in use. After changing Japanese text, cut them
again with `pyftsubset` from the full Zen Kaku Gothic New (500 and 700), or new characters fall
back to a system font.

`vendor/three.min.js` is [three.js](https://threejs.org) 0.187.0 (MIT), bundled with only the
parts in use. The fonts are under the SIL Open Font License.
