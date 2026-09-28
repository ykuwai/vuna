# Spike: Slint + libmpv render API

Question: can libmpv draw video (OpenGL render API) *underneath* a Slint UI, in the same window,
with a translucent animated overlay on top — on Windows, macOS and Linux?

![Linux screenshot](screenshot-linux.png)

## Result so far

| OS | GPU | Result |
|----|-----|--------|
| Linux (X11, Ubuntu) | NVIDIA RTX 4080 SUPER, nvdec | ✅ 4K H.264 at 30 fps, ~0–10% CPU, overlay, chapters, subtitles, fullscreen, resize |
| Linux (Wayland) | — | not tested yet |
| Windows | — | not tested yet |
| macOS | — | not tested yet |

## How it works

- Slint's FemtoVG renderer runs on OpenGL. `set_rendering_notifier` hands us the GL `get_proc_address`.
- On `RenderingSetup` we create an mpv render context (OpenGL); only then do we `loadfile`
  (the `libmpv` video output fails if no render context exists yet).
- On `BeforeRendering` mpv renders into the default framebuffer (FBO 0). FemtoVG has already
  cleared it with the window background and then draws the UI on top.
- mpv's update callback → `slint::invoke_from_event_loop` → `request_redraw()`.

## Run

Needs libmpv:

- Linux: `sudo apt install libmpv-dev` (or your distro's equivalent)
- macOS: `brew install mpv`
- Windows: download a `mpv-dev-x86_64-*.7z` build (e.g. shinchiro/zhongfly), put `libmpv-2.dll`
  next to the exe and an import library where the linker finds it. (`cargo xtask fetch-libmpv` will automate this.)

```sh
cargo run --release -- path/to/video.mkv
```

Keys: `k`/`Space` play/pause, `j`/`l` ±10 s, `←`/`→` ±5 s, `0`–`9` jump, `m` mute, `c` subtitles,
`a` audio track, `,`/`.` frame step, `f` fullscreen. Set `SPIKE_MPV_LOG=/path/mpv.log` for an mpv log.
