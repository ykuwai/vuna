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
