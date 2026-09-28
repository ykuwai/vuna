# Spike: drag files out of a winit window (X11 / XDND source)

Question: can vuna start an OS drag of a file, so that a folder in the file manager or an upload
field in the browser receives the file, while Slint/winit own the event loop and winit 0.30 has
no drag-source API?

Answer on X11: yes. `src/xdnd.rs` is an XDND v5 source that needs nothing from winit except the
window id and the pointer events it already delivers. Findings and the plan for the other
platforms: [`docs/research/drag-out-2026-09.md`](../../docs/research/drag-out-2026-09.md).

## Run

```sh
cargo run -- /path/to/file.mp4 [more files...]
```

Press the left button in the window, move 8 px and the drag starts. Drop onto a Nautilus folder
or a browser drop zone (`test-page/drop.html` reports the name, size and an FNV-1a hash of what
arrived in its title). Escape cancels. The window has no renderer, so its content is garbage; its
title shows the drag state.

## How it works

- winit keeps its X connection. The spike opens a **second x11rb connection** with an unmapped
  InputOnly window. That window owns `XdndSelection` and is the source in every XDND message, so
  `XdndStatus`, `XdndFinished` and `SelectionRequest` reach our connection. A background thread
  serves them. winit would have dropped them.
- **No pointer grab of our own.** The button press gave winit's window an implicit grab, so
  winit keeps sending `CursorMoved` outside the window and the final `MouseInput::Released`. The
  UI thread forwards them to `motion()`/`drop()` and gets root coordinates with `QueryPointer`.
  Slint would therefore see the real release on X11.
- Target search: `TranslateCoordinates` down from the root; the first window with `XdndAware` is
  the target (on a reparenting WM that is the client inside the frame). `XdndProxy` is honoured
  and our own window is ignored.
- Offers only `text/uri-list` and only `XdndActionCopy`: a move would make the file manager delete
  the original.
- A 48 px override-redirect window follows the pointer at +14,+14 as the drag image (vuna would
  show the thumbnail), and the winit cursor switches between Copy and NoDrop per `XdndStatus`.
- A position is sent only after the previous one is answered. A release while one is pending waits
  for the answer. A watchdog gives up after 2 s without status or 10 s without `XdndFinished`.

## Test log (2026-09-29, Ubuntu 24.04, GNOME, run inside a private Xephyr display)

| Target | Result |
|---|---|
| Nautilus 46.4 (GTK4), folder view | Copy appeared, same sha256; source file still there |
| Chrome 152, drop zone and `<input type=file>` | `drop: zone/input 1 sample clip 動画.mp4 300000 fnv=c43571c3`, which matches the source |
| Firefox 154 (snap), file under `~` | Both drop zone and input matched, as above |
| Firefox 154 (snap), file under `/tmp` | 0 files, only `text/x-moz-url`. The sandbox can't see the path, yet it still sends `XdndFinished` accept=1 |
| Empty root window | `finished transferred=false` |

Scripted with `xdotool` (`mousedown`, 30 small `mousemove` steps, `mouseup`) against `DISPLAY=:2`.
Screenshots: `screenshot-nautilus.png`, `screenshot-firefox.png`.
