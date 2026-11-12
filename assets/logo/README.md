# Logo

The icon is a beech leaf (the name comes from ブナ, beech) that is also a play button, in two greens.
The wordmark spells "vuna" with only two drawn letters: `v` and `u` come from the font, and `n` and
`a` are those two letters turned 180°, so the whole word is point-symmetric.

| File | What it is |
| --- | --- |
| `vuna.svg` | The app icon alone, with its shadow. Source of the large PNGs. |
| `vuna-small.svg` | The icon for 48 px and below: drawn a little larger, without the hairline highlight and the shadow. |
| `vuna-logo.svg` | Icon and wordmark side by side (the README header). The letters turn white on a dark background. It has no shadow: it is plain shapes and gradients only, so it stays sharp at any zoom. |
| `vuna-logo-light.png`, `vuna-logo-dark.png` | The same at 2048 × 597 on a transparent background: dark letters for light backgrounds, white letters for dark ones. |
| `vuna-wordmark.svg` | The wordmark alone, same colour behaviour. |
| `vuna-{16,32,64,128,256,512,1024}.png` | The icon as PNG. 16 and 32 use the small drawing; 64 and up use the full one. |
| `vuna.ico` | The mark alone as an icon file (9 sizes). Not used by the build; the app icon below is. |
| `app/icon.svg`, `app/icon-small.svg` | **The app icon for Windows and Linux**: the mark alone on a transparent canvas, with no plate, the way taskbars and docks there show icons. It fills the canvas with 7% free on each side; the small drawing (32 px and below) leaves 5% and has no hairline. No shadow: it would be clipped at the edge and cannot be seen on a dark taskbar. |
| `app/icon-{16,24,32,48,64,128,256,512}.png` | The Windows and Linux icon as PNG. |
| `app/icon.ico` | Windows: 16, 20, 24, 32, 40, 48, 64, 128 and 256 px (PNG inside) in one file, embedded into `vuna.exe` by `crates/vuna-app/build.rs` (taskbar, Alt+Tab, Explorer). |
| `app/macos/icon.svg`, `app/macos/icon-small.svg` | **The app icon for macOS**: the mark on a white rounded square (a superellipse) that follows Apple's icon grid: the plate is 824 px in the 1024 px canvas, with a soft shadow in the free margin. The mark is 60% of the plate's height (66% in the small drawing for 16 and 32 px, which has no hairline or mark shadow). |
| `app/macos/icon-{16,32,64,128,256,512,1024}.png` | The macOS icon as PNG. |

All the app icon files are rendered from the four SVGs by `cargo xtask icons` (with resvg, the renderer Slint uses);
`cargo xtask icons --sheet preview.png` also draws them on light and dark Dock and taskbar backgrounds.

Where the icon is used on each system:

- **Windows**: `app/icon.ico` is embedded into the `.exe`. The window itself uses `app/icon-256.png` (`Icons.app-icon` in `ui/icons.slint`).
- **macOS**: `cargo xtask dist` builds `vuna.icns` for `vuna.app` (and so the dmg) from `app/macos/icon-*.png` (16 to 1024 px). While the app runs it also sets `app/macos/icon-1024.png` as the Dock icon (`menubar/macos.rs`), so a bare binary looks the same.
- **Linux**: `cargo xtask install-desktop` copies `app/icon-*.png` (16 to 512 px) and `app/icon.svg` into the user's `hicolor` icon theme. The window (X11) uses `app/icon-256.png`, like Windows.
- **Inside the app** (title bar, About): the mark alone, `vuna-256.png` (`Icons.logo`).

The mark is centred halfway between the middle of its box and its centre of mass, because a play triangle looks
left-heavy when only the box is centred.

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

## Drawing

The darker lower half is its own path, cut along the dividing curve, rather than a large shape clipped to the
leaf: some viewers turn clipped and filtered parts into pixels, which shows jagged edges when zoomed in. Its
gradient keeps the box it had before (`gradientTransform`), so the colours did not change. The light line along
the divide is a thin filled shape that narrows to the tip and ends on the outline. The soft shadow in `vuna.svg` and
the macOS icon is an SVG filter, which is always drawn in pixels. SVG gradients are only straight or
round, so none can follow the leaf's outline as a shadow; `vuna-logo.svg` therefore has none.
