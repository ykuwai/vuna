//! One policy for locking a `Mutex` in this crate.

use std::sync::{Mutex, MutexGuard, PoisonError};

pub trait MutexExt<T> {
    /// Locks the mutex and recovers from poisoning instead of panicking.
    ///
    /// A poisoned lock only means another thread panicked while holding it. The data behind
    /// these mutexes (queues, caches, status boards) stays structurally valid after such a
    /// panic, and one dead worker must not take the UI thread down with it.
    fn locked(&self) -> MutexGuard<'_, T>;
}

impl<T> MutexExt<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
