# Research: player UI patterns (2026-09-28)

Tags: **[M]** measured live with DevTools on youtube.com (2026-09-28, logged out, player 1261px wide),
**[V]** verified at the linked source, **[G]** general knowledge / inference.

## YouTube desktop player

The live player was the 2025 "modern" redesign (`ytp-delhi-modern`), one arm of an A/B test.

Seek bar [M]:
- Track 6px container; rest `scaleY(.667)` ≈ 4px, hover 6px; hovered chapter segment `scaleY(1.667)` ≈ 10px.
- All transitions `0.2s cubic-bezier(0.05,0,0,1)`.
- Transparent hit pad 16px (22px on hover).
- Unplayed `rgba(40,40,40,.6)`, buffered `rgba(255,255,255,.4)`, played `linear-gradient(90deg,#ff0033 80%,#ff2791)`, 3px end radius.
- Chapter gaps 4px.
- Scrubber 12px circle, ×1.67 (~20px) on hover/drag.
- Hover tooltip: thumbnail (8px radius, ~240×136) + frosted pill "7:28 · Chapter title"; fades in 0.2s.
- "Most replayed" heat map 40px above the bar on hover.

Controls [M]:
- Bottom bar 72px with 48px frosted pill groups (`backdrop-filter: blur(16px)` over `rgba(0,0,0,.6)`), 24px icons.
- Modern player disables the bottom gradient scrim; pills + 2px text-shadow instead. (Legacy: 98px PNG gradient.)
- Auto-hide ≈ 3.0s idle while playing; hides immediately when the mouse leaves.
- Show `opacity .25s cubic-bezier(0,0,.2,1)`, hide `.1s cubic-bezier(.4,0,1,1)` — hide is faster.
- Cursor hidden with controls. Center bezel: 78px frosted circle.
- Button tooltips show the key as a keycap ("Full screen (f)").
- Legacy player: 5px bar at `scaleY(.6)`, 13px scrubber ×1.54, 0.1s transitions.

Theater mode (`t`) [M]: full width, `height:56.25vw`, `max-height: calc(100vh - 169px)`, min 480px.

Shortcut dialog (Shift+?) [M]: k, j/l, Shift+P/N, `,` `.`, `<` `>`, 0–9, Ctrl+←/→ (chapters), f, **t**, i, Esc, m, c, **+/− caption size**, 360°: w/a/s/d and `[` `]`.
Help page only [V] <https://support.google.com/youtube/answer/7631406>: ←/→ 5s, ↑/↓ volume 5%, Home/End, `/`, media keys.

## Other players

- **IINA** [V] <https://iina.io>: several OSC layouts & color schemes, seek-bar thumbnails, native PiP, Music Mode, trackpad pinch → resize/fullscreen, unlimited history. [G] slide-in sidebars for playlist/chapters and quick settings.
- **Haruna** [V] <https://haruna.kde.org/blog/2024-08-26-haruna-1.2.0/>: floating auto-hiding footer (show when mouse anywhere vs. only near the bottom), playlist tabs, middle-click on progress bar → next chapter, modifier mouse bindings.
- **Celluloid** [V]: floating header bar and controls shown only on mouse move; 0.28 shorter bordered floating bar; uses mpv config files.
- **mpv.net** [V] <https://github.com/mpvnet-player/mpv.net/blob/main/docs/manual.md>: searchable command palette listing commands + keys; context menu as main menu; searchable config editor; dark mode always/system/never.
- **Apple TV / Infuse** [G]: big "Up Next" row, frosted panels, swipe-down for info/subtitles/audio.
- **VLC complaints** [V] (<https://www.dedoimedo.com/computers/vlc-4-preview.html>, <https://9to5mac.com/2021/02/16/vlc-4-user-interface/>): dated "Windows 95" look, opened to a blank cone instead of a library; VLC 4 had to fix plain red chapter lines and off-screen tooltips. [G] deep preference trees, scattered windows, no thumbnail preview, inconsistent dark mode.

## Library UIs

- **Jellyfin** [V]: resumable between 5% and 90% played; items < 300s don't resume (`MinResumePct=5`, `MaxResumePct=90`, `MinResumeDurationSeconds=300`). "Continue Watching" separate from "Next Up".
- **Plex** [V]: Continue Watching looks back 16 weeks by default.
- **YouTube hover preview** [M]: activates ~0.2s after hover; video layer fades in `.25s cubic-bezier(0.05,0,0,1)` once frames arrive; muted; shows remaining time. [V] captions auto-on. Third parties describe ~1s dwell / "Keep hovering to play".
- Watched-progress bar on thumbnails [M]: 4px at the bottom, same gradient as the player.
- Chapters [M]: "• Chapter title ›" next to the time opens a Chapters side panel (thumbnail, title, timestamp). [V] YouTube rules: first at 00:00, ≥3 chapters, each ≥10s.

## Motion

Material 3 tokens [V] (androidx `MotionTokens.kt`):
- Durations: short 50/100/150/200, medium 250/300/350/400, long 450–600, extra-long 700–1000 ms.
- Easing: standard `(0.2,0,0,1)`, standard-decelerate `(0,0,0,1)`, standard-accelerate `(0.3,0,1,1)`, emphasized-decelerate `(0.05,0.7,0.1,1)`, emphasized-accelerate `(0.3,0,0.8,0.15)`, legacy `(0.4,0,0.2,1)` / `(0,0,0.2,1)` / `(0.4,0,1,1)`.
- M3 Expressive springs (damping/stiffness): spatial fast 0.6/800, default 0.8/380, slow 0.8/200; effects fast 1.0/3800, default 1.0/1600, slow 1.0/800.

YouTube's legacy show/hide curves equal M3's legacy decelerate/accelerate; the modern `(0.05,0,0,1)` is close to emphasized-decelerate.
