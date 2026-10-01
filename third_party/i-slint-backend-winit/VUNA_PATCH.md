# vuna patch

This is `i-slint-backend-winit` 1.18.1 from crates.io, unchanged except for `is_x11_window` and
the lines marked "vuna patch" in `winitwindowadapter.rs` (`input_method_request`), and the
removal of its integration tests and lock file. On X11 the IME spot sent to XIM is moved from
the top of the caret to its bottom so ibus candidate windows open below the text being typed.
Drop this directory and the `[patch.crates-io]` entry in the root `Cargo.toml` when winit or
Slint do this themselves. See D-099.
