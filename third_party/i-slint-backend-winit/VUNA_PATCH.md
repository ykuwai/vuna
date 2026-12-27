# vuna patch

This is `i-slint-backend-winit` 1.18.1 from crates.io, unchanged except for `is_x11_window` and
the lines marked "vuna patch" in `winitwindowadapter.rs` (`input_method_request`), and the
removal of its integration tests and lock file. On X11 the IME spot sent to XIM is moved from
the top of the caret to its bottom so ibus candidate windows open below the text being typed.
Drop this directory and the `[patch.crates-io]` entry in the root `Cargo.toml` when winit or
Slint do this themselves. See D-099.

A second change, in `drag_resize_window.rs` (marked "vuna patch", exported from `lib.rs` as
`set_resize_edges_suspended`): a process-wide switch that turns off the resize cursors and the
resize start of a frameless window's edges. While a button is held the window keeps getting the
pointer outside itself, and every position there counts as an edge, so a tab dragged out of a
window showed resize arrows. vuna switches it on for the length of a tab drag (D-113). Drop it
when Slint has a way to turn the edges off.

A third change, in `lib.rs` and one condition in `winitwindowadapter.rs` (marked "vuna patch",
exported as `set_default_menu_bar_suppressed`): on macOS the backend gives every window that has
no Slint `MenuBar` its own default application menu and installs it as the app's menu each time
the window is activated. vuna builds its menu bar directly with `muda` (it has to outlive the
last window), so it switches that default off. Nothing changes on other systems. Drop it when the
backend lets an application opt out of the default menu bar at run time through
`BackendSelector`.

A fourth change, in the new `ime.rs` (exported from `lib.rs` as `dispatch_ime_preedit` and
`dispatch_ime_commit`, called from the `Ime::Preedit` and `Ime::Commit` arms of
`winitwindowadapter.rs`): an input method composition that starts while the focused `TextInput`
has a selection replaces that selection at once, as native text fields do on macOS, Windows and
Linux. The core shows the pre-edit at the cursor and deleted the selection only on commit, so text
selected and then typed over in Japanese stayed on screen beside the pre-edit until Enter. The
first non-empty pre-edit now carries a `replacement_range` covering the selection, which the core
deletes before showing the pre-edit; later updates, an empty pre-edit and a cancel delete nothing.
The commit is delivered as before. Drop it when Slint replaces the selection itself.

Another change, in the new `pinch.rs` (exported from `lib.rs` as `dispatch_pinch`): hands the window
a pinch that winit does not report. Windows sends a touchpad's pinch as Ctrl and the wheel; vuna
recognizes it (`crates/vuna-app/src/pinch.rs`) and the same `ScaleRotateGestureHandler`s as on macOS
get it. Drop it when winit reports `PinchGesture` for Windows touchpads.

Another change, in the new `frame_throttle/windows_dwm.rs` and two places in `frame_throttle.rs` (marked
"vuna patch"): on Windows redraws keep step with the desktop compositor (`DwmFlush` on a thread per
window) instead of a timer. The timer went by the refresh rate the system reports, which is 60 Hz on a
display with a dynamic refresh rate that shows 120, and drifted against it: 50 to 58 uneven frames a
second. Drop it when Slint paces its frames by the display on Windows.
