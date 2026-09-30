//! The trait every OS implements, the wake handle, and the choice of the implementation.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::{EjectError, VolumeId, VolumeInfo};

/// A cloneable handle that wakes a source out of [`VolumeSource::wait`] from any thread. The wake
/// is latched: if the source is not waiting right now, its next `wait` returns at once.
#[derive(Clone)]
pub struct Waker(Arc<dyn Fn() + Send + Sync>);

impl Waker {
    /// Wraps a function that wakes the source.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(wake))
    }

    /// Wakes the source.
    pub fn wake(&self) {
        (self.0)();
    }
}

impl std::fmt::Debug for Waker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waker")
    }
}

/// One OS's way of listing removable volumes, waiting for changes and ejecting.
///
/// The [`Monitor`](crate::Monitor) owns a source and calls it from one worker thread, and calls
/// `eject` from a short-lived thread (never at the same time as the other two).
pub trait VolumeSource: Send {
    /// The volumes that are mounted right now, made unique with [`normalize`](crate::normalize).
    /// It never reads volume contents and should not touch a volume at all where the OS allows it.
    /// It may take a while when a device is slow.
    fn snapshot(&mut self) -> Vec<VolumeInfo>;

    /// Blocks until something may have changed, [`Waker::wake`] was called, or `timeout` passes.
    /// It must sleep in the OS (no busy loop) and may return early for no reason.
    fn wait(&mut self, timeout: Duration);

    /// Asks the OS to unmount and eject the volume. Never forces, never deletes anything. It can
    /// block for many seconds.
    fn eject(&self, id: &VolumeId) -> Result<(), EjectError>;

    /// A handle that interrupts [`wait`](Self::wait). The monitor takes it once, at start.
    fn waker(&self) -> Waker;

    /// How long the monitor may sleep when no event arrives. This is only the safety net behind
    /// the OS's change notifications; the monitor stretches it while nothing changes.
    fn poll_interval(&self) -> Duration {
        Duration::from_secs(30)
    }
}

/// Locks a mutex and carries on with the data after another thread panicked while holding it.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A latched flag with a blocking, timed wait. The building block of a portable `wait`.
#[derive(Default)]
pub(crate) struct Latch {
    flag: Mutex<bool>,
    cv: Condvar,
}

impl Latch {
    /// Sets the flag and wakes one waiter.
    pub(crate) fn set(&self) {
        *lock(&self.flag) = true;
        self.cv.notify_all();
    }

    /// Blocks until the flag is set or `timeout` passes, then clears it. Returns whether it was set.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        let mut flag = lock(&self.flag);
        while !*flag {
            let left = match deadline {
                Some(d) => d.saturating_duration_since(Instant::now()),
                None => Duration::from_secs(3600),
            };
            if left.is_zero() {
                return false;
            }
            flag = self
                .cv
                .wait_timeout(flag, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *flag = false;
        true
    }
}

/// A source for targets this crate has no support for. It lists nothing and never wakes.
#[derive(Default)]
pub struct NoSource {
    latch: Arc<Latch>,
}

impl NoSource {
    /// Creates the empty source.
    pub fn new() -> Self {
        Self::default()
    }
}

impl VolumeSource for NoSource {
    fn snapshot(&mut self) -> Vec<VolumeInfo> {
        Vec::new()
    }

    fn wait(&mut self, timeout: Duration) {
        self.latch.wait(timeout);
    }

    fn eject(&self, _id: &VolumeId) -> Result<(), EjectError> {
        Err(EjectError::Unsupported(
            "this platform has no volume support".into(),
        ))
    }

    fn waker(&self) -> Waker {
        let latch = Arc::clone(&self.latch);
        Waker::new(move || latch.set())
    }

    fn poll_interval(&self) -> Duration {
        Duration::from_secs(60)
    }
}

/// The real source for the OS this build targets: mountinfo, sysfs and UDisks2 on Linux, the
/// drive letters and Plug and Play on Windows, `getfsstat` and DiskArbitration on macOS, and an
/// empty [`NoSource`] elsewhere.
///
/// ```no_run
/// let monitor = vuna_volumes::Monitor::start(vuna_volumes::platform_source(), |events| {
///     println!("{events:?}");
/// });
/// # drop(monitor);
/// ```
pub fn platform_source() -> Box<dyn VolumeSource> {
    #[cfg(target_os = "linux")]
    return Box::new(crate::linux::LinuxSource::new());
    #[cfg(windows)]
    return Box::new(crate::windows::WindowsSource::new());
    #[cfg(target_os = "macos")]
    return Box::new(crate::macos::MacSource::new());
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    return Box::new(NoSource::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latch_times_out_and_latches() {
        let l = Latch::default();
        let t = Instant::now();
        assert!(!l.wait(Duration::from_millis(30)));
        assert!(t.elapsed() >= Duration::from_millis(25));
        l.set();
        assert!(l.wait(Duration::from_secs(5)));
        assert!(!l.wait(Duration::from_millis(1)));
    }

    #[test]
    fn latch_wakes_from_another_thread() {
        let l = Arc::new(Latch::default());
        let l2 = Arc::clone(&l);
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            l2.set();
        });
        assert!(l.wait(Duration::from_secs(5)));
        h.join().unwrap();
    }

    #[test]
    fn no_source_is_empty_and_wakes() {
        let mut s = NoSource::new();
        assert!(s.snapshot().is_empty());
        let w = s.waker();
        w.wake();
        let t = Instant::now();
        s.wait(Duration::from_secs(30));
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(matches!(
            s.eject(&VolumeId::new("x")),
            Err(EjectError::Unsupported(_))
        ));
    }
}
