# Research: dragging files out of vuna into other apps (2026-09-29)

Goal: grab a video, photo or music card or list row in vuna and drop it onto a browser upload
field, a file manager folder or a chat app. The target should receive the file just as it does
when the drag comes from Explorer, Finder or Nautilus.

Tags: **[V]** verified (at the linked source, in winit's source on disk, or by our own test),
**[I]** inference.

## Summary

- **The constraint.** Slint 1.18 and winit 0.30 can only *receive* OS drops. Starting an OS drag
  needs a platform drag source next to winit, and we don't own the event loop.
- **Upstream is moving.** winit PR #4571 "New drag and drop API" was merged on 2026-07-16 and
  shipped in winit **0.31.0-beta.3** [V]. It adds `ActiveEventLoop::start_drag(window, data,
  actions, icon)` for **Windows, macOS and Wayland. X11 is receive-only, and the PR calls it "not
  planned as part of this PR"** [V].
  <https://github.com/rust-windowing/winit/pull/4571>
  - Slint's `feature/winit-0.31` branch already routes `DragArea` drags with
    `DataTransfer::set_file_paths` to `start_drag` as URIs [V]. Slint master and 1.18 are still on
    winit 0.30, and Slint issue #1967 says drag-out "needs winit 0.31 to be released" [V].
    <https://github.com/slint-ui/slint/issues/1967>
- **Feasibility today:**

| OS | Feasible now? | Route |
|---|---|---|
| Linux X11 | **Yes, prototyped and tested** | Own XDND source on a second x11rb connection (`spikes/drag-out`) |
| Windows | Yes | OLE: `SHDoDragDrop`/`DoDragDrop` with a shell data object (CF_HDROP), or the `drag` crate |
| macOS | Yes | `NSView beginDraggingSessionWithItems:event:source:` with file URLs, or the `drag` crate |
| Wayland | Probably; the hardest | `wl_data_source` on winit's own `wl_display` (foreign backend) plus a pointer-button serial we capture ourselves. Alternatively wait for Slint on winit 0.31 |

- **Recommendation.** Put a small `dragout` module in `vuna-app` with one entry point,
  `start(window, paths, thumbnail)`, and one backend per OS: X11 from the spike, Windows and macOS
  hand-written or via `drag`, Wayland last. When Slint ships on winit 0.31, move Windows, macOS
  and Wayland to Slint's `DragArea`/`start_drag` and keep the X11 backend. X11 support could also
  be proposed upstream to winit.
- **Offer Copy only, on every OS.** That means `XdndActionCopy`, `DROPEFFECT_COPY`,
  `NSDragOperationCopy` and wl `copy`. With Move, a file manager deletes the original, and vuna
  never deletes user files.

## 1. Existing crates and prior art

| Crate / project | Version, date | License | Drag-source platforms | With a foreign winit 0.30 window? | Notes |
|---|---|---|---|---|---|
| `drag` (crabnebula-dev/drag-rs, used by Tauri) | 2.1.1, 2026-05-01 | Apache-2.0 OR MIT | Win, mac; Linux via GTK3 only | Win and mac yes (`HasWindowHandle`). Linux no: it needs `&gtk::ApplicationWindow`, and the docs say "winit currently cannot leverage this crate on Linux" [V] | Low activity (deps only since the objc2 port, 2026-03). Open bugs: #94 `DoDragDrop` never returns, #76 paths over 260 chars crash, #84 GTK/X11 "Dropped" but no file [V]. GTK is pulled in on Linux unconditionally, so make it a non-Linux target dependency |
| winit 0.31 `start_drag` | 0.31.0-beta.3, 2026-09-04 | Apache-2.0 | Win, mac, Wayland (no X11) | No: needs its own `ActiveEventLoop`, which Slint owns | Win32 queues it as `pending_drag` after the handler; Wayland uses the seat's latest button serial [V]. Issue #3229 closed as done; meta-issue #720 open |
| Slint | 1.18 (winit 0.30) | GPL/royalty-free/commercial | none to the OS on 1.18 | n/a | `DragArea`/`DropArea` are in-app since 1.17. Drag-out exists only on the winit-0.31 branch [V] |
| egui, iced (upstream) | n/a | n/a | none | n/a | No drag-to-OS support found. cosmic's iced fork has `start_dnd` on Wayland only [V] |
| gpui (Zed) | PR #58161, merged 2026-07-29 | Apache-2.0 [I] | macOS only | n/a | Other platforms are a no-op [V] |
| schist `app-platform/drag_out` (Infrawrench/schist) | active 2026-09 | MIT | mac, Win, X11, Wayland (gpui fork) | X11 part is loop-independent | Reference code, not a crate. Its X11 source uses its own x11rb connection plus a hidden window, like our spike, but polls `QueryPointer` every 8 ms [V] |
| smithay-clipboard | 0.7.3, 2025-11 | MIT | none (DnD PR #57 open) | foreign display yes | pop-os fork (`dnd` branch) implements a DnD source on a foreign display [V] |
| smithay-client-toolkit | 0.21.1 (winit 0.30 uses 0.19) | MIT | Wayland building blocks | yes, with a foreign backend | `DragSource::start_drag(device, origin, icon, serial)` [V] |
| wl-clipboard-rs, clipboard-rs, rfd | — | — | none | — | Clipboard or dialogs only [I] |
| tao, `tauri-plugin-drag` | 0.37.1, 2.1.1 | Apache-2.0 (plugin: Apache-2.0 OR MIT) | tao none; the plugin wraps `drag` | — | Tauri issue #2593 open [V] |
| XDND in Rust | — | — | — | — | winit and baseview implement only the *target* side [V]. No maintained XDND-source crate exists; we write our own (~650 lines with comments) |

## 2. Linux X11: prototype, `spikes/drag-out/`

**Design** (`src/xdnd.rs`, about 650 lines with comments, x11rb 0.13 plus winit 0.30):

- **Our own X connection.** winit silently drops ClientMessages and SelectionRequests it doesn't
  know. So a second x11rb connection creates an unmapped InputOnly window, which owns
  `XdndSelection` and is named as the source in every XDND message. Targets therefore send
  `XdndStatus`/`XdndFinished` and selection requests to *our* connection, and a background
  thread serves them.
- **No pointer grab of our own.** The press gave winit's window an implicit grab. winit keeps
  reporting `CursorMoved` outside the window and the final `MouseInput::Released` [V: winit
  `xinput2_mouse_motion` has no bounds check, and the tests show it]. The UI thread forwards them
  to the source, reading root coordinates with `QueryPointer`.
  - Consequence: Slint should see the real release too, so **X11 likely needs no synthetic
    `PointerReleased`** [I]. The spike has no Slint, and winit may report `CursorLeft` during the
    grab, which Slint turns into `PointerExited`. Verify this in vuna. It does need a "drag
    started" guard so the release doesn't count as a click (see §6).
  - During the implicit grab our window's cursor is shown everywhere, so `set_cursor(Copy/NoDrop)`
    serves as drop feedback.
- **Protocol.**
  - Target search walks `TranslateCoordinates` down from the root; the first `XdndAware` window
    (the client inside the WM frame) is the target. `XdndProxy` is honoured, and vuna's own
    window is ignored.
  - Enter, Position, Status, Leave, Drop and Finished as in the spec, with at most one
    unanswered `XdndPosition` at a time. A release while a status is pending waits for it.
  - A watchdog gives up after 2 s without status, or 10 s without `XdndFinished`.
  - Timestamps: the server time is read once through a PropertyNotify and then advanced with a
    monotonic clock.
- **Data.** `text/uri-list` with percent-encoded `file://` URIs, CRLF-terminated, plus
  `TARGETS`. Action `XdndActionCopy` only.
- **Drag image.** A 48 px override-redirect window (`_NET_WM_WINDOW_TYPE_DND`) follows the
  pointer at +14,+14. At that offset it is never the window under the hotspot. vuna would use an
  ARGB window with the card thumbnail.

**Tests** (2026-09-29, Ubuntu 24.04 GNOME X11). The tests ran inside a private Xephyr display
(`:2`), with an isolated Nautilus under `dbus-run-session` and throwaway browser profiles. Input
was scripted with `xdotool mousedown` / 30 × `mousemove` / `mouseup`. The source file was 300 000
random bytes named `sample clip 動画.mp4`, which exercises the space and non-ASCII URI encoding.

| Target | Evidence | Result |
|---|---|---|
| Nautilus 46.4 (GTK4) folder | The copy's sha256 `fefa642d…` equals the source; the source still exists; log `finished … accepted=true action=XdndActionCopy` | **Works, copy** [V] |
| Chrome 152, drop zone | Page title `drop: zone 1 sample clip 動画.mp4 300000 fnv=c43571c3`; FNV-1a computed in Python over the source is also `c43571c3` | **Works** [V] |
| Chrome 152, `<input type=file>` | `drop: input 1 … fnv=c43571c3` | **Works** [V] |
| Firefox 154 (snap), drop zone and input, file under `~` | `drop: zone 1 … fnv=c43571c3`, `drop: input 1 … fnv=c43571c3` | **Works** [V] |
| Firefox 154 (snap), file under `/tmp` | `drop: zone 0`, types only `text/x-moz-url` | **No file.** The snap's private `/tmp` hides the path [V] |
| Empty root window | Leave, `finished transferred=false` | Clean cancel [V] |

Xephyr has no window manager. **The frame descent was also exercised under mutter**, on the real
`:1` desktop in a first run that another process's pointer moves disturbed [V]:
- the client windows inside GNOME frames answered `XdndStatus` accept=1 (Nautilus, and a
  running vuna), and
- the drop landed on VS Code, which read the URI list and sent `XdndFinished` accept=1.

What the tests taught us:

- **Sandboxed targets.**
  - A plain `text/uri-list` only works when the target can read the path. Snap Firefox cannot see
    `/tmp`, and it *still* replies `XdndFinished` with accepted=1, so "finished" is not proof of
    transfer [V].
  - The owner's Flatpak Vivaldi has `filesystems=xdg-download;xdg-desktop;…` and no
    `xdg-videos`/home access. A video from `~/ビデオ` would likely arrive as nothing [I, by analogy
    with the snap test].
  - The fix is the **XDG FileTransfer portal**:
    1. Call `org.freedesktop.portal.FileTransfer.StartTransfer`.
    2. Call `AddFiles` with file descriptors.
    3. Offer the returned key as `application/vnd.portal.filetransfer`, alongside `text/uri-list`.
  - Nautilus (GTK4) asked for exactly `application/vnd.portal.filetransfer` and
    `application/vnd.portal.files` before falling back to `text/uri-list` [V, spike log]. GTK
    apps and Firefox (GTK DnD) should accept the portal type [I]. Chromium's own X11/Wayland DnD
    code may not [I, unverified].
  - The `ashpd` crate wraps the FileTransfer portal [I]. This is the same mechanism vuna needs if
    it ever ships as a Flatpak itself.
- **Status churn.** GTK4 sometimes answers a position with "reject" and then "accept" [V, log]. A
  release right after a move may see the transient reject and leave. If users hit this, add a
  short grace period (~100 ms) before deciding.
- **Rendering.** The spike has no renderer. In vuna, Slint keeps rendering during the X11 drag,
  because the event loop is not blocked.
- **Testing hazard.** On a shared desktop another process moved the pointer mid-drag, and the
  drop landed in a terminal. Always run GUI drag tests in Xephyr or Xvfb.

**Remaining X11 work for vuna:**
- ARGB thumbnail icon.
- Multiple files, i.e. the whole selection.
- Escape through the winit keyboard hook.
- A `_NET_WM_WINDOW_TYPE_DND` icon over full-screen windows.
- The FileTransfer portal type.
- Dropping onto vuna itself: ignored today. It could be allowed, since winit's own XDND target
  would receive it as `DroppedFile`.

## 3. Windows: plan

- **API** (`windows` crate: `Win32_System_Ole`, `Win32_System_Com`, `Win32_UI_Shell`):
  1. Build the data object the way Explorer does: `SHParseDisplayName` for each path, then
     `SHCreateShellItemArrayFromIDLists`, then `IShellItemArray::BindToHandler(BHID_DataObject)`.
     That gives CF_HDROP, Shell IDList Array and FileNameW for free [I].
     `SHCreateDataObject`/`CIDLData_CreateFromIDArray` are alternatives.
  2. Call `SHDoDragDrop(hwnd, dataobj, None, DROPEFFECT_COPY, &mut effect)`. It supplies a
     default `IDropSource` (Escape cancels, button-up drops) and the drag-image plumbing [I].
     `DoDragDrop` with our own `IDropSource` also works.
  3. Thumbnail: `IDragSourceHelper::InitializeFromBitmap` (`SHDRAGIMAGE`) on the same data object.
- **FileGroupDescriptor/FileContents** are only for *virtual* files. vuna's files exist on disk,
  so CF_HDROP is enough; browsers turn CF_HDROP into `File` objects.
- **Or the `drag` crate** (`start_drag(&hwnd_handle, DragItem::Files(paths), Image, callback,
  Options)`). It is quicker, but carries its open bugs (#94 hang, #76 long paths) and a
  hand-rolled `IDataObject`.

Pitfalls:
- **It blocks and runs a modal loop.** Call it on the UI thread while the button is down,
  directly from the Slint callback.
  - winit 0.30 handles re-entrancy: while its handler is borrowed, `send_event` *buffers* events
    and replays them after we return [V `runner.rs`].
  - `WM_PAINT` during that time does not produce `RedrawRequested`, and a redraw is re-requested
    later [V `event_loop.rs` WM_PAINT]. So the window, including mpv video, **freezes** for the
    length of the drag, and Slint timers pause. That is acceptable for a drag gesture.
  - Don't hold `RefCell` borrows of `App` across the call.
- **The modal loop eats `WM_LBUTTONUP`**, so neither winit nor Slint sees the release. Reuse
  `release_pointer_after_wm_grab` after the call returns. winit's capture bookkeeping resets
  itself: `WM_CAPTURECHANGED` sets `capture_count = 0` [V].
- **OLE must be initialized STA.** winit calls `OleInitialize` when `drag_and_drop` is enabled,
  which is the default, and Slint does not disable it [V]. If that ever changes, call
  `OleInitialize` ourselves before the first drag.
- **UIPI.** An elevated vuna cannot drag to non-elevated Explorer or browsers. Never run elevated.
- **Long paths.** Use `\\?\`-aware shell APIs. `drag` #76 crashes above MAX_PATH.

## 4. macOS: plan

- **API** (`objc2`, `objc2-app-kit`, `objc2-foundation`):
  1. Get the `NSView` from winit's `AppKitWindowHandle`.
  2. For each path, create
     `NSDraggingItem::initWithPasteboardWriter(NSURL::fileURLWithPath(path))`, and give it
     `setDraggingFrame_contents(frame, thumbnail NSImage)`.
  3. Call `view.beginDraggingSessionWithItems_event_source(items, event, source)`.
- **Source object.** Declare a small class with `define_class!` implementing `NSDraggingSource`.
  - `draggingSession:sourceOperationMaskForDraggingContext:` returns `NSDragOperationCopy`.
  - `draggingSession:endedAtPoint:operation:` reports completion.
  - winit's view does not implement the protocol, so we can't pass it.
- **The event.** It must be the current mouse event.
  - Start the drag **synchronously** inside the winit/Slint callback of the `mouseDragged` that
    crossed the threshold; `NSApp.currentEvent` is then that event [I]. Slint dispatches pointer
    events synchronously from winit's handler, so a `TouchArea.moved` callback runs inside it [I].
  - Deferring through `slint::Timer` can leave `currentEvent` nil or stale.
  - `drag` avoids this by synthesizing a `LeftMouseDragged` event at
    `mouseLocationOutsideOfEventStream` and taking only the timestamp from `currentEvent` [V].
    Copy that trick.
- **Non-modal.** The session runs on the main run loop and returns at once, so vuna keeps
  rendering. The session consumes the mouse-up, so winit never sees it [I]. Dispatch the
  synthetic `PointerReleased` right after starting the session.
- **Must run on the main thread.** Browsers accept `public.file-url` from Finder-style drags.
  vuna is not App-Store-sandboxed, so there are no security-scoped URL issues.

## 5. Wayland: plan and risk

- **The problem.** `wl_data_device.start_drag(source, origin_surface, icon, serial)` needs:
  - the same `wl_display` connection as the surface (a second connection can't name winit's
    surface), and
  - the serial of the implicit-grab pointer press. winit 0.30 exposes neither the serial nor a
    data device [V].
- **The most plausible route.** pop-os/smithay-clipboard's `dnd` branch does exactly this [V]:
  1. Take `wl_display` and `wl_surface` from `raw-window-handle`.
  2. Wrap the display with `wayland_backend::client::Backend::from_foreign_display`. winit 0.30
     uses `wayland-backend` with `client_system`, which this requires [V].
  3. On our own event queue, bind our **own** `wl_seat`, `wl_pointer` and
     `wl_data_device_manager`, and record the serial of each button press on our surface.
  4. Create `wl_data_source` with `offer("text/uri-list")`, `set_actions(copy)` and an icon
     surface with the thumbnail. Call `start_drag` with that serial and serve `send(mime, fd)`
     by writing the URI list.
  - Pitfall seen in pop's code: keyboard events overwrite its "latest serial" [V]. Keep the
    pointer-press serial separately.
  - Whether the compositor accepts a serial observed through a second `wl_pointer` on the same
    client is **untested** [I]. It should, because serials are per-client, not per-object.
- **During the drag** the compositor sends `wl_pointer.leave` to our surface. There is no button
  release, so dispatch the synthetic release.
- **Sandboxed targets** need the FileTransfer portal, as on X11.
- **Alternative.** Wait for Slint on winit 0.31, where `start_drag` on Wayland is built in [V].
  Given the risk, schedule Wayland last and re-check Slint's release notes first.

## 6. Integration design for vuna (Slint 1.18)

Slint side: cards and list rows get the gesture.

```slint
callback start-drag-out(/* item id */ int);
property <bool> drag-started;
TouchArea {
    pointer-event(e) => {
        if (e.kind == PointerEventKind.down) { drag-started = false; }
    }
    moved => {
        if (self.pressed && !drag-started
            && (abs(self.mouse-x - self.pressed-x) > 6px
                || abs(self.mouse-y - self.pressed-y) > 6px)) {
            drag-started = true;
            root.start-drag-out(item-id);
        }
    }
    // The release after a drag (real on X11, synthetic elsewhere) must not open the item.
    clicked => { if (!drag-started) { root.open(item-id); } }
}
```

Rust side, in `vuna-app`:

1. `on_start_drag_out(id)`: resolve the paths. Use the whole selection if the item is selected,
   otherwise only this item. Get the thumbnail from `thumbs`. Release every `App` borrow.
2. `ui.window().with_winit_window(|w| dragout::start(w, &paths, thumb))`. The window handle
   selects the backend: `RawWindowHandle::Xlib/Xcb`, `Wayland`, `Win32` or `AppKit`.
3. Pointer bookkeeping per OS:
   - **X11**: an `XdndSource` created lazily and kept in `App`. The existing
     `on_winit_window_event` hook forwards `CursorMoved`, `MouseInput(Left, Released)` and
     Escape to it while a drag is active, and returns `Propagate`. Slint receives the real
     release; the `drag-started` guard suppresses the click.
   - **Windows**: `SHDoDragDrop` returns after the drop, then call
     `release_pointer_after_wm_grab(&weak)`.
   - **macOS and Wayland**: start the session, then call `release_pointer_after_wm_grab` at once,
     because the platform owns the pointer from then on.
4. Never offer Move. Log the result; the target handles failures such as a full disk. No UI
   strings are involved except a possible "drag to copy" tooltip, which goes through the
   translation files.

Pointer grab summary. `release_pointer_after_wm_grab` is the same fix as for window moves:

| OS | Who owns the pointer during the drag | Does Slint see a release? | Action |
|---|---|---|---|
| X11 (spike design) | winit (implicit grab) | yes, real [I] | guard click only; verify with Slint |
| Windows | OLE modal loop | no | synthetic release after the call returns |
| macOS | NSDraggingSession | no [I] | synthetic release after starting |
| Wayland | compositor | no (pointer leave) | synthetic release after starting |

## 7. Effort estimate

| Piece | Estimate |
|---|---|
| X11 backend from the spike: ARGB thumbnail, multi-file, hook wiring, Xvfb test | 2–3 days |
| Slint gesture, selection handling, click guard, synthetic release | 1–2 days |
| Windows (`windows` crate, shell data object, `SHDoDragDrop`, drag image) | 2–3 days (1 day with `drag`) |
| macOS (objc2 `NSDraggingSource`, thumbnail) plus testing on a Mac | 2–3 days (1 day with `drag`) |
| Wayland (foreign display, own seat/pointer serial, data source, icon) | 3–5 days, high risk |
| FileTransfer portal for sandboxed targets (Linux) | 1–2 days |

X11, Windows and macOS: about 1.5 weeks. Everything: about 2.5–3 weeks. Dropping the Wayland
item and waiting for Slint on winit 0.31 saves the riskiest part.

## Sources

- winit PR #4571: <https://github.com/rust-windowing/winit/pull/4571>
- winit 0.31.0-beta.3 `ActiveEventLoop`: <https://docs.rs/winit/0.31.0-beta.3/winit/event_loop/trait.ActiveEventLoop.html>
- winit issues #3229, #720
- Slint issue #1967: <https://github.com/slint-ui/slint/issues/1967>
- Slint `feature/winit-0.31`: `internal/backends/winit/drag_and_drop.rs`
- drag-rs: <https://github.com/crabnebula-dev/drag-rs>
- Zed PR #58161: <https://github.com/zed-industries/zed/pull/58161>
- schist: <https://github.com/Infrawrench/schist>
- XDND spec: <https://www.freedesktop.org/wiki/Specifications/XDND/>
- FileTransfer portal: <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.FileTransfer.html>
- winit 0.30.13 source on disk:
  - `platform_impl/windows/event_loop/runner.rs` (`send_event` buffering)
  - `platform_impl/windows/event_loop.rs` (`WM_PAINT`, `WM_CAPTURECHANGED`)
  - `platform_impl/linux/x11/event_processor.rs` (`xinput2_mouse_motion`)
