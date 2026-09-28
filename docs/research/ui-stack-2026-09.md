# Research: Rust UI stack + libmpv (2026-09-28)

Tags: **[V]** verified at the linked source, **[I]** inference.

## Key constraint

- [V] mpv's `--wid` embedding is documented only for X11, win32 and Android — not Wayland or macOS.
  <https://github.com/mpv-player/mpv/blob/master/DOCS/man/options.rst>
  → "same window + overlay" on all three OSes requires the **render API (OpenGL)**, not `--wid`.
- [V] `render.h` on master has only `MPV_RENDER_API_TYPE_OPENGL` and `_SW` (client API 2.5).
  gpu-next render backend PR #16818 still open; Vulkan render API RFC closed unmerged (#18343).
  Latest stable mpv: v0.41.0 (2025-12-21).

## UI candidates

| Stack | Integration | Status / risk |
|---|---|---|
| **Slint 1.18** + FemtoVG (OpenGL) | `set_rendering_notifier` → `GraphicsAPI::NativeOpenGL`; mpv renders into FBO 0 in `BeforeRendering` [V] | Best fit. macOS OpenGL deprecated; Slint moving Skia to wgpu (PR #12819, "OpenGL stays as fallback on non-Apple unixes") [V]. Precedent: Lumiere PoC. License GPL-3.0 option [V] |
| Tauri 2 + tauri-plugin-libmpv 0.3.2 | `--wid` under transparent webview | README: Windows "fully tested", Linux "window embedding is not working", macOS "not tested" [V] <https://github.com/nini22P/tauri-plugin-libmpv> |
| egui (eframe/glow) | egui-sharkplayer 0.5.1 (libmpv2 + glow) [V] | Works; all polish hand-built |
| iced 0.14 (wgpu only) | mpv-engine: side GL context + zero-copy export to wgpu [V] (created 2026-09-05) | Young interop code |
| GTK4 / Qt (cxx-qt + MpvQt) | GtkGLArea / QtQuick | Foreign look (GTK), heavy + C++ toolchain (Qt) |

Slint details:
- <https://docs.rs/slint/latest/slint/enum.GraphicsAPI.html>
- <https://docs.slint.dev/latest/docs/slint/guide/backends-and-renderers/backends_and_renderers/>
- `BorrowedOpenGLTextureBuilder` can wrap a GL texture as an `Image` — useful for thumbnails / hover previews.

## Rust bindings

- [V] `libmpv2` 6.0.0 (2026-05) — active, libmpv ≥ 2.0 (mpv 0.35+), safe render wrapper is OpenGL only; SW via `libmpv2-sys`. <https://github.com/kohsine/libmpv2-rs>
- [V] `libmpv` (ParadoxSpiral) — last release 2020, stale.

## Distributing libmpv

- [V] mpv.io: all binaries third-party except GitHub CI builds; `git-release` has Windows `libmpv-*-gpl.zip` / `-lgpl.zip`. <https://mpv.io/installation/>
- [V] dvdnav/dvda only in GPL builds; libbluray always on. <https://github.com/mpv-player/mpv/blob/master/ci/build-mingw64-full.sh>
- [V] shinchiro / zhongfly: GPL and LGPL `mpv-dev` variants; package list includes libdvdnav, libdvdread, libdvdcss, libbluray. <https://github.com/zhongfly/mpv-winbuild>
- [V] Homebrew mpv 0.41.0: libbluray yes, libdvdnav no; FFmpeg GPL-3.0+.
- [V] Debian sid libmpv2 0.41.0 links libdvdnav4 + libbluray. Flathub io.mpv.Mpv builds libdvdnav/libdvdcss/libaacs/libbluray.

## DVD / Blu-ray

- [V] PR #18080 "Add DVD / Blu-Ray menu and DVD-Audio support" merged 2026-08-25 — **after v0.41.0**, so menus only in git builds for now. <https://github.com/mpv-player/mpv/pull/18080>
- [V] `dvd://menu`, `bd://menu`, `--disc-menu`, `discnav` command (normalized x/y mouse), `disc-menu-active` property.
- [V] BD-J menus need a JVM + `libbluray.jar`; otherwise no menus.
- [V] libdvdcss is legally contested; Debian/Ubuntu/Fedora/openSUSE don't ship it.
- [I] Hide our overlay while `disc-menu-active`; forward pointer as `discnav mouse-move/mouse-click`. Never bundle libdvdcss/libaacs.

## MCP

- [V] `rmcp` 3.5.0 (2026-09-28), MCP 2026-07-28 (compatible with 2025-11-25). Transports: stdio, Streamable HTTP server (Tower service), client, child-process. <https://github.com/modelcontextprotocol/rust-sdk>
- [V] Claude Code: `claude mcp add --transport http <name> http://127.0.0.1:PORT/mcp`, or `.mcp.json` `{"type":"http","url":...}`. <https://code.claude.com/docs/en/mcp>

## Thumbnails / previews

- [V] `screenshot-raw` returns w/h/stride/data (bgr0/bgra/rgba/rgba64).
- [V] thumbfast: second paused mpv, no audio, `--hr-seek=no`, `--vd-lavc-skiploopfilter=all`, `--sws-scaler=fast-bilinear`. <https://github.com/po5/thumbfast>
- [V] ffmpeg-next 9.0.0 is in maintenance mode.
- [I] Use a second in-process libmpv for thumbnails and one pooled muted instance for grid hover previews; avoid ffmpeg-next (a second FFmpeg on Windows).

## Our own spike (2026-09-28)

`spikes/slint-mpv` — Slint 1.18.1 + libmpv2 6.0 + system libmpv 0.37 on Ubuntu X11, RTX 4080 SUPER:
4K H.264 at 30 fps with nvdec, ~0–10% CPU, translucent animated overlay, chapters, ASS subtitles, fullscreen and resize all OK.
Gotcha: `loadfile` before the render context exists makes `vo=libmpv` fail ("No render context set") and video is disabled.
