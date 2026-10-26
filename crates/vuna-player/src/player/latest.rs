//! A thread of its own that applies the latest of the values handed to it. Setting mpv's video
//! filters or a composite waits for mpv, so it is never done on the caller's thread; a value
//! handed over while another is being applied replaces any that waits.

use crate::lock;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;

struct Queue<T> {
    want: Option<T>,
    stop: bool,
    /// Bumped with every value, so a slow step can give up for a newer one.
    generation: u64,
}

type Shared<T> = Arc<(Mutex<Queue<T>>, Condvar)>;

pub(super) struct Latest<T> {
    queue: Shared<T>,
    worker: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Latest<T> {
    /// Starts the thread `name`, which hands each value to `apply` with a test of whether a
    /// newer one is waiting (or the worker stops). `apply` is dropped when the thread ends.
    pub(super) fn start(
        name: &str,
        mut apply: impl FnMut(T, &dyn Fn() -> bool) + Send + 'static,
    ) -> Option<Latest<T>> {
        let queue: Shared<T> = Arc::new((
            Mutex::new(Queue {
                want: None,
                stop: false,
                generation: 0,
            }),
            Condvar::new(),
        ));
        let q = queue.clone();
        let worker = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let (lock_, cv) = &*q;
                loop {
                    let (want, generation) = {
                        let mut g = lock(lock_);
                        while g.want.is_none() && !g.stop {
                            g = cv.wait(g).unwrap_or_else(PoisonError::into_inner);
                        }
                        if g.stop {
                            break;
                        }
                        (g.want.take(), g.generation)
                    };
                    let newer = || {
                        let g = lock(lock_);
                        g.stop || g.generation != generation
                    };
                    if let Some(value) = want {
                        apply(value, &newer);
                    }
                }
            })
            .map_err(|e| tracing::warn!("thread {name} not started: {e}"))
            .ok()?;
        Some(Latest {
            queue,
            worker: Some(worker),
        })
    }

    /// Hands `value` over, replacing one that waits.
    pub(super) fn send(&self, value: T) {
        let (lock_, cv) = &*self.queue;
        let mut g = lock(lock_);
        g.want = Some(value);
        g.generation += 1;
        cv.notify_all();
    }
}

impl<T> Drop for Latest<T> {
    fn drop(&mut self) {
        {
            let (lock_, cv) = &*self.queue;
            lock(lock_).stop = true;
            cv.notify_all();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn the_latest_value_wins_and_a_slow_step_can_see_a_newer_one() {
        let (seen_tx, seen_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let go = Mutex::new(go_rx);
        let latest = Latest::start("test-latest", move |v: u32, newer: &dyn Fn() -> bool| {
            // The first value waits until it is let go, so the others queue up meanwhile.
            if v == 1 {
                let _ = go.lock().unwrap().recv();
                seen_tx.send((v, newer())).unwrap();
            } else {
                seen_tx.send((v, false)).unwrap();
            }
        })
        .unwrap();
        latest.send(1);
        std::thread::sleep(Duration::from_millis(50));
        for v in 2..=5 {
            latest.send(v);
        }
        go_tx.send(()).unwrap();
        let wait = Duration::from_secs(5);
        assert_eq!(
            seen_rx.recv_timeout(wait).unwrap(),
            (1, true),
            "it saw the newer ones"
        );
        // Of 2 to 5 only the last is applied.
        assert_eq!(seen_rx.recv_timeout(wait).unwrap(), (5, false));
        assert!(seen_rx.recv_timeout(Duration::from_millis(100)).is_err());
        // Dropping it stops the thread.
        drop(latest);
    }
}
