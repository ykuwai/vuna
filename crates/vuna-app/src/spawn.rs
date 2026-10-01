//! Background threads that are always named, so they show up in debuggers and crash reports.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(test)]
thread_local! {
    /// Makes the next spawn on this thread fail, as if the system were out of threads.
    static FAIL_NEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test only: the next `try_named` on this thread fails.
#[cfg(test)]
pub fn fail_next_spawn() {
    FAIL_NEXT.with(|f| f.set(true));
}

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

/// Like `named`, for work whose caller marked something "in progress" first and relies on the
/// thread to clear it: when the thread cannot start, `undo` clears it instead.
pub fn named_or(name: &str, f: impl FnOnce() + Send + 'static, undo: impl FnOnce()) -> bool {
    let started = named(name, f);
    if !started {
        undo();
    }
    started
}

/// Like `named`, for a worker that holds `running` (set by the caller) until it is done. If the
/// thread cannot start, nothing would ever clear the flag, so it is cleared here.
pub fn named_guarded(running: &AtomicBool, name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    named_or(name, f, || running.store(false, Ordering::Release))
}

/// Like `named`, for callers that pass the failure on.
pub fn try_named(name: &str, f: impl FnOnce() + Send + 'static) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_NEXT.with(|fail| fail.replace(false)) {
        return Err(io::Error::other("injected failure"));
    }
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc;

    #[test]
    fn a_failed_spawn_clears_the_running_flag() {
        let running = AtomicBool::new(true);
        fail_next_spawn();
        assert!(!named_guarded(&running, "t", || panic!("must not run")));
        assert!(!running.load(Ordering::Acquire));
    }

    #[test]
    fn a_started_worker_keeps_the_flag_until_it_clears_it_itself() {
        let running = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        let worker = running.clone();
        assert!(named_guarded(&running, "t", move || {
            worker.store(false, Ordering::Release);
            let _ = tx.send(());
        }));
        rx.recv().unwrap();
        assert!(!running.load(Ordering::Acquire));
        // The next spawn is not affected by an earlier injection that was used up.
        let (tx, rx) = mpsc::channel();
        assert!(named("t", move || tx.send(()).unwrap()));
        rx.recv().unwrap();
    }

    #[test]
    fn named_or_runs_undo_only_on_failure() {
        let mut undone = false;
        fail_next_spawn();
        assert!(!named_or("t", || {}, || undone = true));
        assert!(undone);
        let (tx, rx) = mpsc::channel();
        assert!(named_or(
            "t",
            move || tx.send(()).unwrap(),
            || panic!("started")
        ));
        rx.recv().unwrap();
    }
}
