# The vuna site

A static page with no build step. Open it through any web server, for example
`python3 -m http.server -d docs/site`, and visit `http://localhost:8000/`.

It is an ordinary scrolling page. Nothing on it is tied to the scroll position. The 3D scenes
move with time and can be dragged; what is let go stays where it comes to rest. The page loads
nothing from other hosts.

| File | What it does |
| --- | --- |
| `index.html` | The words, in English, with Japanese beside them in `data-ja` |
| `css/site.css` | The layout, the player window and the assistant's sample, both in CSS 3D |
| `js/main.js` | Language, dragging, the buttons below the scenes, and when each scene loads and draws |
| `js/lake.js` | The first scene: aurora, mountains, forest, water, beech leaves and the glass logo |
| `js/deck.js` | The sample of the player: chapters, seek bar and YouTube's keys |
| `js/wall.js` | The library as a wall of tiles that sorts, searches and finds duplicates |
| `js/strip.js` | The editor as a strip of film that can be cut, blurred and titled |
| `js/music.js`, `js/tune.js` | A shelf of records, and the tune they play, made on the spot |
| `js/glsl.js` | The shaders of the lake |
| `js/kit.js` | What the scenes share: renderer, pictures, noise, glow and finish |
| `video/vuna.mp4` | The introduction video, 1600×900 |

A scene is drawn as fine as the screen itself. It loads shortly before it is seen and draws only while it is on the screen. On a slow
computer it lowers its resolution a little. Without WebGL the page keeps plain backgrounds, and
with reduced motion set the scenes are still pictures. Sound starts only when it is asked for.

`img/photos` holds the pictures of all the scenes, by number, made by `scripts/demo-media` and
saved at 1600×900.

The typeface is [Ninter P](https://github.com/ykuwai/ninter), cut down to the characters in use
and to the weights 400 to 750. After changing Japanese text, cut it again, or new characters
fall back to a system font.

```bash
pyftsubset NinterPVariable.ttf --text-file=<the text> --layout-features='*' --output-file=sub.ttf
fonttools varLib.instancer sub.ttf wght=400:750 -o cut.ttf
fonttools ttLib.woff2 compress -o docs/site/fonts/ninter-p.woff2 cut.ttf
```

`vendor/three.min.js` is [three.js](https://threejs.org) 0.187.0 (MIT), bundled with only the
parts in use. The typeface is under the SIL Open Font License.
