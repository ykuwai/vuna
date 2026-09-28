# Spike: Slint + libmpv render API

Question: can libmpv draw video (OpenGL render API) *underneath* a Slint UI, in the same window,
with a translucent animated overlay on top — on Windows, macOS and Linux?

![Linux screenshot](screenshot-linux.png)

## Result so far

| OS | Build + link (CI) | Runs on real hardware |
|----|-------------------|------------------------|
| Linux (X11, Ubuntu) | ✅ | ✅ NVIDIA RTX 4080 SUPER, nvdec: 4K H.264 at 30 fps, ~10% CPU windowed, overlay, chapters, subtitles, fullscreen, resize |
| Linux (Wayland) | ✅ | not tested yet |
| Windows (MSVC) | ✅ (`libmpv.dll.a` renamed to `mpv.lib` links fine) | not tested yet |
| macOS (Homebrew mpv) | ✅ | not tested yet |

## How it works

- Slint's FemtoVG renderer runs on OpenGL. `set_rendering_notifier` hands us the GL `get_proc_address`.
- On `RenderingSetup` we create an mpv render context (OpenGL); only then do we `loadfile`
  (the `libmpv` video output fails if no render context exists yet).
- On `BeforeRendering` mpv renders into the default framebuffer (FBO 0). FemtoVG has already
  cleared it with the window background and then draws the UI on top.
- mpv's update callback → `slint::invoke_from_event_loop` → `request_redraw()`.

## Run

Rust is pinned in `rust-toolchain.toml`; the first `cargo` command installs that version automatically.

### Linux

```sh
sudo apt install libmpv-dev        # or your distro's equivalent
cargo run --release -- path/to/video.mkv
```

### macOS

```sh
brew install mpv                   # build.rs adds /opt/homebrew/lib and /usr/local/lib
cargo run --release -- path/to/video.mkv
```

### Windows (MSVC)

1. Download `mpv-dev-x86_64-<date>-git-<hash>.7z` from
   <https://github.com/shinchiro/mpv-winbuild-cmake/releases/latest>
   (or with the GitHub CLI: `gh release download -R shinchiro/mpv-winbuild-cmake -p "mpv-dev-x86_64-2*.7z"`).
2. Extract it to `vendor/libmpv/` at the repository root, so that `vendor/libmpv/libmpv-2.dll` exists
   (or extract anywhere and set `LIBMPV_DIR`).
3. `cargo run --release -- path\to\video.mkv`

`build.rs` copies `libmpv.dll.a` to `mpv.lib` for the MSVC linker and puts `libmpv-2.dll` next to the exe.
(`cargo xtask fetch-libmpv` will automate steps 1–2.)

### Prebuilt binaries

The `spike-slint-mpv` GitHub Actions workflow uploads a build per OS as an artifact
(`spike-Windows` contains the exe and `libmpv-2.dll`; the macOS build needs `brew install mpv`).

### What to check

Keys: `k`/`Space` play/pause, `j`/`l` ±10 s, `←`/`→` ±5 s, `0`–`9` jump, `m` mute, `c` subtitles,
`a` audio track, `,`/`.` frame step, `f` fullscreen. Move the mouse to show the controls.

1. Video plays smoothly; the stderr `[spike] NN fps` line matches the video frame rate.
2. The seek bar and gradient are drawn *over* the video and fade out after ~2.5 s.
3. Fullscreen (`f`) and window resizing keep the aspect ratio and the overlay.
4. CPU usage in Task Manager / Activity Monitor.

Set `SPIKE_MPV_LOG=/path/mpv.log` for an mpv log.
