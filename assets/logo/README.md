# Logo

The icon is a beech leaf (the name comes from ブナ, beech) that is also a play button, in two greens.
The wordmark spells "vuna" with only two drawn letters: `v` and `u` come from the font, and `n` and
`a` are those two letters turned 180°, so the whole word is point-symmetric.

| File | What it is |
| --- | --- |
| `vuna.svg` | The app icon alone, with its shadow. Source of the large PNGs. |
| `vuna-small.svg` | The icon for 48 px and below: drawn a little larger, without the hairline highlight and the shadow. |
| `vuna-logo.svg` | Icon and wordmark side by side (the README header). The letters turn white on a dark background. |
| `vuna-wordmark.svg` | The wordmark alone, same colour behaviour. |
| `vuna-{16,32,64,128,256,512,1024}.png` | The icon as PNG. 16 and 32 use the small drawing; 64 and up use the full one. |
| `vuna.ico` | Windows: 16, 20, 24, 32, 40, 48, 64, 128 and 256 px in one file, embedded into `vuna.exe` by `crates/vuna-app/build.rs` (taskbar, Alt+Tab, Explorer). |

Where the icon is used on each system:

- **Windows**: `vuna.ico` is embedded into the `.exe`. The window itself uses `vuna-256.png` (`ui/icons.slint`).
- **macOS**: `cargo xtask dist` builds `vuna.icns` for `vuna.app` from the PNGs (16 to 1024 px).
- **Linux**: `cargo xtask install-desktop` copies the PNGs (16 to 512 px) and `vuna.svg` into the user's `hicolor` icon theme.

## Colours

| | Light | Dark |
| --- | --- | --- |
| Icon, upper half | `#88f0ad` to `#46bf71` | same |
| Icon, lower half | `#1fc170` to `#008140` | same |
| Wordmark | `#14171f` | `#f5f6f8` |

## Wordmark

The letters are the outlines of [Zain](https://fonts.google.com/specimen/Zain) Bold (700), licensed under the
SIL Open Font License 1.1, which allows using them in a logo. Only the paths of `v` and `u` are in the SVG; the
font itself is not shipped. `u` is stretched by about 2% so that its round bottom reaches slightly past the flat
bottom of `v`, and `v` and `u` sit 0.005 em lower than the common centre (so `n` and `a` sit that much higher),
which makes the four letters look level. The mark stays exactly point-symmetric.

`concepts/` holds the earlier icon studies.
