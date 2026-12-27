# vuna patch

This is `winit` 0.30.13 from crates.io, unchanged except for the lines marked "vuna patch" in
`src/platform_impl/macos/ffi.rs` and `src/platform_impl/macos/window_delegate.rs`, the
Linux addition below, and the
removal of its examples, tests, docs and lock file (and their entries in `Cargo.toml`).

winit makes the blur behind a window (`Window::set_blur`) with two private macOS functions,
`CGSMainConnectionID` and `CGSSetWindowBackgroundBlurRadius`. The App Store's review refuses an
app that links functions Apple does not publish (guideline 2.5.1), and vuna never asks for a
blur, so `set_blur` does nothing here and the two declarations are gone: the binary links no
private symbol. `cargo xtask dist` checks this (`nm -u` on the bundle).

On Linux, `WindowExtStartupNotify::activate_with_token` is added (also marked "vuna patch"):
winit can use an activation token only while it makes a window, and a second launch of vuna
hands its token to a window that is open already.

Drop this directory and its `[patch.crates-io]` entry in the root `Cargo.toml` when winit stops
linking them (or vuna moves to a winit that does not) and can use a token on an open window.
