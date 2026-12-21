//! vuna's interface: every window, page and global of `ui/app.slint`, compiled to Rust by the
//! build script. It is a crate of its own so that the generated code (tens of megabytes of Rust)
//! is compiled once and reused: a change to vuna-app's Rust no longer compiles it again, and
//! neither does building vuna-app's tests. Only a change under `ui/` (or to the catalogues in
//! `locales/`) does.

slint::include_modules!();
