//! Background threads that are always named, so they show up in debuggers and crash reports.

use std::io;

/// Runs `f` on a new thread called `name`. A thread that cannot be started is logged as a
/// warning and reported as `false`; the app carries on without that work.
pub fn named(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    match try_named(name, f) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("thread {name} not started: {e}");
            false
        }
    }
}

/// Like `named`, for callers that pass the failure on.
pub fn try_named(name: &str, f: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map(drop)
}
