# vuna patch

This is `winit` 0.30.13 from crates.io, unchanged except for the lines marked "vuna patch" in
`src/platform_impl/macos/ffi.rs` and `src/platform_impl/macos/window_delegate.rs`, and the
removal of its examples, tests, docs and lock file (and their entries in `Cargo.toml`).

winit makes the blur behind a window (`Window::set_blur`) with two private macOS functions,
`CGSMainConnectionID` and `CGSSetWindowBackgroundBlurRadius`. The App Store's review refuses an
app that links functions Apple does not publish (guideline 2.5.1), and vuna never asks for a
blur, so `set_blur` does nothing here and the two declarations are gone: the binary links no
private symbol. `cargo xtask dist` checks this (`nm -u` on the bundle).

Drop this directory and its `[patch.crates-io]` entry in the root `Cargo.toml` when winit stops
linking them (or vuna moves to a winit that does not).
