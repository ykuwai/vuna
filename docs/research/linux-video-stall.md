# Linux video stall with hidden controls

## Confirmed by code inspection

- `VideoRenderer` registers an mpv update callback. The callback previously posted exactly one
  `Window::request_redraw()` to Slint, with no acknowledgement from the GL rendering notifier.
- Slint's patched winit backend coalesces requests with `pending_redraw`. X11 uses a timer-based
  throttle; Wayland uses native winit redraws and compositor frame callbacks. A second Slint
  request can be a no-op while the previous request is still considered pending.
- `ControlFlow::Wait` is normal: `invoke_from_event_loop` posts a winit user event, and
  `about_to_wait` accounts for Slint timers. Polling continuously is unnecessary.
- The OpenGL player does not enable `MPV_RENDER_PARAM_ADVANCED_CONTROL`. Its missing explicit
  `mpv_render_context_update()` is therefore permitted by libmpv's `render.h`; it is not, by
  itself, evidence of a bug. Rendering redraws the current frame even without a new frame, so
  UI repaint/resize must not be gated on `MPV_RENDER_UPDATE_FRAME`.
- The backend re-arms skipped draw outcomes. The app's X11 resize pacer already schedules a
  catch-up after a skipped repeat and only applies during an active resize with XSync.

## Failure hypothesis and fix

A redraw that never reaches the app's video rendering hook has no recovery path when controls
and animations are idle. GPU/driver load exposing such a lost/delayed draw is consistent with
mouse motion restoring playback, but the precise Linux failure point has **not** been reproduced
on this macOS host. In particular, neither winit nor Slint has been proven to lose an event.

`notify::VideoRedraw` now keeps a window's video update pending until `BeforeRendering` acquires
the app and can draw. It coalesces mpv wake-ups and retries an outstanding request every 100 ms,
directly through winit so Slint's pending gate cannot suppress recovery. The retry timer stops
when rendering consumes the notification, or the window is destroyed. It does not poll mpv or
force a continuous render loop. Clearing before rendering preserves notifications arriving
while mpv/Slint/GPU work is in flight. Tabs, overlay video and hover previews share this path.

## Verification

The headless Slint regression test simulates a delivered video update followed by several
unhandled redraws, with no further mpv callbacks or mouse input. It checks repeated recovery
requests, one timer despite repeated arming, stopping after rendering, retaining an update that
arrives during a frame, and stopping when the window dies. This tests recovery scheduling,
not an actual OpenGL surface or the Linux compositor.

On Linux, still required:

1. Use a fresh temporary `VUNA_PROFILE_DIR` and an ffmpeg-generated test clip only. Test both
   normal FBO rendering and `VUNA_DIRECT=1`, on X11 and Wayland where available.
2. Let the controls disappear, leave the pointer still, and reproduce the original GPU load.
   Confirm motion continues; inspect `RUST_LOG=vuna::app::notify::video=debug` for recovery
   requests (or use `RUST_LOG=debug` if the module target differs in the built binary).
3. Check pause/seek, hide/show, resize, tab switching, overlay video and window close. Recovery
   should stop after rendering resumes; no retry loop should remain on an idle visible window.
4. Compare GPU/frame pacing before and after the change. Recovery is bounded to one request per
   100 ms while stalled; normal playback remains driven by mpv callbacks and native pacing.

No dependency or UI string changed. No GitHub Actions were triggered.

### macOS results (2026-11-14)

- `CARGO_INCREMENTAL=0 cargo test -j 2 -p vuna-app --bin vuna video_redraw_retries -- --nocapture`:
  1 passed, including the request-count assertions in the final regression test.
- The resulting test executable, filtered to
  `--exact lane_drag_tests::drags_on_the_boxes_and_bars`: 1 passed. This existing headless suite
  includes player controls, popups, play-page feedback, focus and drag behavior.
- Both runs used fresh temporary `VUNA_PROFILE_DIR` directories. No media files or live app
  instances were used. `rustfmt --check` and `git diff --check` passed.
- Build warnings included the unavailable Apple speech helper, a large linker unwind section,
  and the existing `block` crate's future compatibility notice. An unused parent-module import
  exposed by the refactor was removed after compilation; it has no runtime effect.
- Creating `fix/linux-video-stall` was denied because the shared Git refs directory is outside
  the writable sandbox. Changes remain uncommitted in the original worktree branch; no push.
