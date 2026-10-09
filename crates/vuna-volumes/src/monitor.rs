//! The worker that watches a [`VolumeSource`] and reports changes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, PoisonError, TryLockError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::diff::{Debouncer, backoff, diff, normalize};
use crate::paths::{PathRules, find_volume};
use crate::source::lock;
use crate::{EjectError, VolumeEvent, VolumeId, VolumeInfo, VolumeSource, Waker};

/// Timings, injectable so the tests need not sleep for real seconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// A burst of changes is reported once nothing changed for this long.
    pub quiet: Duration,
    /// A burst is reported at the latest this long after its first change.
    pub max: Duration,
    /// An eject that takes longer than this is reported as failed.
    pub eject_timeout: Duration,
    /// The longest the idle back-off may stretch the safety-net poll.
    pub backoff_cap: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            quiet: Duration::from_millis(300),
            max: Duration::from_secs(1),
            eject_timeout: Duration::from_secs(20),
            backoff_cap: Duration::from_secs(60),
        }
    }
}

type SharedSource = Arc<Mutex<Box<dyn VolumeSource>>>;
type DoneFn = Box<dyn FnOnce(Result<(), EjectError>) + Send>;

struct Shared {
    volumes: Mutex<Arc<Vec<VolumeInfo>>>,
    generation: AtomicU64,
    stop: AtomicBool,
    /// The number of ejects that need the source. The worker stays away from it meanwhile.
    ejects: Mutex<usize>,
    cv: Condvar,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Sleeps without holding the source; returns early when the monitor is dropped.
    fn sleep(&self, dur: Duration) {
        let guard = lock(&self.ejects);
        let _ = self.cv.wait_timeout_while(guard, dur, |_| !self.stopped());
    }

    /// Blocks while an eject uses the source. Returns false when the monitor is being dropped.
    fn wait_for_ejects(&self) -> bool {
        let mut n = lock(&self.ejects);
        while *n > 0 && !self.stopped() {
            n = self.cv.wait(n).unwrap_or_else(PoisonError::into_inner);
        }
        !self.stopped()
    }

    fn eject_started(&self) {
        *lock(&self.ejects) += 1;
    }

    fn eject_finished(&self) {
        let mut n = lock(&self.ejects);
        *n = n.saturating_sub(1);
        self.cv.notify_all();
    }
}

/// Watches the removable volumes.
///
/// One worker thread named `vuna-volumes` sleeps in the source's blocking wait, so it costs
/// nothing while nothing happens. It wakes on the OS's change notification (or on
/// [`rescan`](Self::rescan)), takes a snapshot, and when the list changed waits until things settle
/// (300 ms without a further change, at most 1 s after the first) and then calls `on_events` once
/// for the whole burst. A slow safety-net poll, which stretches up to 60 s while nothing changes,
/// covers a lost notification.
///
/// `on_events` runs on the worker thread. The first call carries an `Added` for every volume that
/// was already present. Dropping the monitor stops the worker; it does not wait for an eject in
/// progress.
///
/// Every method is cheap and never blocks on the OS; only the worker and the eject thread talk to it.
pub struct Monitor {
    shared: Arc<Shared>,
    source: SharedSource,
    waker: Waker,
    rules: PathRules,
    timing: Timing,
    worker: Option<JoinHandle<()>>,
}

impl Monitor {
    /// Starts watching `source`. The first snapshot is taken on the worker, so [`volumes`](Self::volumes)
    /// is empty until the first `on_events` call (or, when nothing is plugged in, until
    /// [`generation`](Self::generation) becomes 1).
    pub fn start(
        source: Box<dyn VolumeSource>,
        on_events: impl Fn(Vec<VolumeEvent>) + Send + 'static,
    ) -> Monitor {
        Self::start_with(source, on_events, PathRules::native(), Timing::default())
    }

    pub(crate) fn start_with(
        source: Box<dyn VolumeSource>,
        on_events: impl Fn(Vec<VolumeEvent>) + Send + 'static,
        rules: PathRules,
        timing: Timing,
    ) -> Monitor {
        let waker = source.waker();
        let source: SharedSource = Arc::new(Mutex::new(source));
        let shared = Arc::new(Shared {
            volumes: Mutex::new(Arc::new(Vec::new())),
            generation: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            ejects: Mutex::new(0),
            cv: Condvar::new(),
        });
        let worker = {
            let (source, shared) = (Arc::clone(&source), Arc::clone(&shared));
            thread::Builder::new()
                .name("vuna-volumes".into())
                .spawn(move || run(&source, &shared, &on_events, timing))
                .map_err(|e| tracing::error!("cannot start the volume worker: {e}"))
                .ok()
        };
        Monitor {
            shared,
            source,
            waker,
            rules,
            timing,
            worker,
        }
    }

    /// The volumes as of the last report. The list is shared, so calling this is a pointer copy.
    pub fn volumes(&self) -> Arc<Vec<VolumeInfo>> {
        Arc::clone(&lock(&self.shared.volumes))
    }

    /// A number that grows every time the list was reported (and once for the first snapshot, even
    /// when it is empty). The app can drop a result computed for an older generation.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// The volume `path` lives on, by the longest mount-path prefix. Purely lexical: it never
    /// touches the file system, so a stalled volume cannot block it and paths that do not exist
    /// work. Case rules follow the OS (see [`PathRules::native`]).
    pub fn volume_of(&self, path: &Path) -> Option<VolumeInfo> {
        find_volume(&self.volumes(), path, self.rules).cloned()
    }

    /// Whether `path` is on a listed removable volume. Lexical, like [`volume_of`](Self::volume_of).
    pub fn is_removable_path(&self, path: &Path) -> bool {
        find_volume(&self.volumes(), path, self.rules).is_some()
    }

    /// Nudges the worker to look now, for example when a window gains focus.
    pub fn rescan(&self) {
        self.waker.wake();
    }

    /// Asks the OS to eject the volume and calls `on_done` with the outcome, exactly once, from a
    /// short-lived thread named `vuna-eject` (or, when the OS takes longer than 20 seconds, from a
    /// timer thread with [`EjectError::Other`]). The caller's thread never blocks. It never forces
    /// and never deletes anything. If the OS threads cannot be started, `on_done` runs on the
    /// caller's thread with an error.
    pub fn eject(
        &self,
        id: VolumeId,
        on_done: impl FnOnce(Result<(), EjectError>) + Send + 'static,
    ) {
        let done: Arc<Mutex<Option<DoneFn>>> = Arc::new(Mutex::new(Some(Box::new(on_done))));
        let released = Arc::new(AtomicBool::new(false));
        self.shared.eject_started();
        self.waker.wake();

        let finish = {
            let (done, released, shared, waker) = (
                Arc::clone(&done),
                Arc::clone(&released),
                Arc::clone(&self.shared),
                self.waker.clone(),
            );
            Arc::new(move |result: Result<(), EjectError>| {
                if !released.swap(true, Ordering::SeqCst) {
                    shared.eject_finished();
                }
                waker.wake();
                let cb = lock(&done).take();
                if let Some(cb) = cb {
                    cb(result);
                }
            })
        };

        let (tx, rx) = mpsc::channel::<()>();
        let call = {
            let (source, finish) = (Arc::clone(&self.source), Arc::clone(&finish));
            thread::Builder::new()
                .name("vuna-eject".into())
                .spawn(move || {
                    let result = lock(&source).eject(&id);
                    finish(result);
                    drop(tx);
                })
        };
        if let Err(e) = call {
            finish(Err(EjectError::Other(format!(
                "cannot start the eject thread: {e}"
            ))));
            return;
        }
        let timeout = self.timing.eject_timeout;
        let timer = thread::Builder::new()
            .name("vuna-eject-timer".into())
            .spawn(move || {
                if let Err(RecvTimeoutError::Timeout) = rx.recv_timeout(timeout) {
                    finish(Err(EjectError::Other(format!(
                        "the eject did not finish within {} s",
                        timeout.as_secs()
                    ))));
                }
            });
        if let Err(e) = timer {
            tracing::warn!("cannot start the eject timer: {e}");
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.cv.notify_all();
        self.waker.wake();
        if let Some(worker) = self.worker.take() {
            // The monitor can be dropped from inside `on_events`, on the worker itself.
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

fn publish(
    shared: &Shared,
    latest: &[VolumeInfo],
    events: Vec<VolumeEvent>,
    on_events: &dyn Fn(Vec<VolumeEvent>),
) {
    *lock(&shared.volumes) = Arc::new(latest.to_vec());
    shared.generation.fetch_add(1, Ordering::SeqCst);
    if !events.is_empty() && catch_unwind(AssertUnwindSafe(|| on_events(events))).is_err() {
        tracing::error!("the volume event handler panicked");
    }
}

fn run(
    source: &SharedSource,
    shared: &Shared,
    on_events: &dyn Fn(Vec<VolumeEvent>),
    timing: Timing,
) {
    let mut published: Vec<VolumeInfo> = Vec::new();
    let mut latest: Vec<VolumeInfo> = Vec::new();
    let mut debounce = Debouncer::new(timing.quiet, timing.max);
    let mut stable_polls = 0u32;
    let mut first = true;

    while shared.wait_for_ejects() {
        let mut src = match source.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                // A stuck eject still holds the source; look again later.
                shared.sleep(Duration::from_millis(500));
                continue;
            }
        };

        if !first {
            let timeout = if debounce.pending() {
                debounce.deadline().map_or(Duration::ZERO, |d| {
                    d.saturating_duration_since(Instant::now())
                })
            } else {
                backoff(src.poll_interval(), stable_polls, timing.backoff_cap)
            };
            let started = Instant::now();
            src.wait(timeout);
            if shared.stopped() {
                break;
            }
            if *lock(&shared.ejects) > 0 {
                continue;
            }
            if timeout > Duration::from_millis(50) && started.elapsed() < Duration::from_millis(1) {
                // A source that returns at once would spin the loop; slow it down.
                drop(src);
                shared.sleep(Duration::from_millis(20));
                src = match source.try_lock() {
                    Ok(g) => g,
                    Err(TryLockError::Poisoned(p)) => p.into_inner(),
                    Err(TryLockError::WouldBlock) => continue,
                };
            }
        }

        let snapshot = normalize(src.snapshot());
        drop(src);
        let now = Instant::now();

        if first {
            first = false;
            let events = diff(&[], &snapshot);
            published = snapshot.clone();
            latest = snapshot;
            publish(shared, &latest, events, on_events);
            continue;
        }

        if snapshot != latest {
            latest = snapshot;
            debounce.note_change(now);
            stable_polls = 0;
        } else if !debounce.pending() {
            stable_polls = stable_polls.saturating_add(1);
        }
        if debounce.due(now) {
            debounce.reset();
            let events = diff(&published, &latest);
            if !events.is_empty() {
                published = latest.clone();
                publish(shared, &latest, events, on_events);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeSource;
    use crate::paths::{PathStyle, case_insensitive, exact};
    use crate::{DeviceKind, EjectError};
    use std::sync::mpsc::{Receiver, Sender, channel};

    fn vol(id: &str, mount: &str) -> VolumeInfo {
        VolumeInfo {
            id: VolumeId::new(id),
            label: id.to_owned(),
            capacity: Some(1 << 30),
            mount_path: mount.into(),
            fs: Some("exfat".into()),
            kind: DeviceKind::Usb,
            ejectable: true,
            read_only: false,
        }
    }

    fn fast() -> Timing {
        Timing {
            quiet: Duration::from_millis(60),
            max: Duration::from_millis(200),
            eject_timeout: Duration::from_millis(300),
            backoff_cap: Duration::from_secs(60),
        }
    }

    fn start(src: &FakeSource) -> (Monitor, Receiver<Vec<VolumeEvent>>) {
        start_timed(src, fast())
    }

    fn start_timed(src: &FakeSource, timing: Timing) -> (Monitor, Receiver<Vec<VolumeEvent>>) {
        let (tx, rx): (Sender<_>, _) = channel();
        let tx = Mutex::new(tx);
        let m = Monitor::start_with(
            Box::new(src.clone()),
            move |ev| {
                let _ = lock(&tx).send(ev);
            },
            PathRules {
                style: PathStyle::Unix,
                cmp: exact,
            },
            timing,
        );
        (m, rx)
    }

    const LONG: Duration = Duration::from_secs(5);

    #[test]
    fn reports_present_volumes_then_changes() {
        let src = FakeSource::with_volumes(vec![vol("a", "/m/a")]);
        let (m, rx) = start(&src);
        let first = rx.recv_timeout(LONG).unwrap();
        assert_eq!(first, vec![VolumeEvent::Added(vol("a", "/m/a"))]);
        assert_eq!(m.generation(), 1);
        assert_eq!(m.volumes().len(), 1);

        src.add(vol("b", "/m/b"));
        m.rescan();
        let ev = rx.recv_timeout(LONG).unwrap();
        assert_eq!(ev, vec![VolumeEvent::Added(vol("b", "/m/b"))]);
        assert_eq!(m.volumes().len(), 2);

        src.remove(&VolumeId::new("a"));
        src.wake();
        assert_eq!(
            rx.recv_timeout(LONG).unwrap(),
            vec![VolumeEvent::Removed(VolumeId::new("a"))]
        );
        assert_eq!(m.generation(), 3);
    }

    #[test]
    fn a_burst_is_one_report() {
        let src = FakeSource::new();
        // A quiet time well over what a slow machine takes between two of the three adds.
        let (m, rx) = start_timed(
            &src,
            Timing {
                quiet: Duration::from_millis(400),
                max: Duration::from_millis(2000),
                ..fast()
            },
        );
        // Wait for the empty first snapshot.
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        for (i, name) in ["a", "b", "c"].iter().enumerate() {
            src.add(vol(name, &format!("/m/{name}")));
            m.rescan();
            thread::sleep(Duration::from_millis(10 + i as u64));
        }
        let ev = rx.recv_timeout(LONG).unwrap();
        assert_eq!(ev.len(), 3, "one batch for the whole burst: {ev:?}");
        assert!(
            rx.recv_timeout(Duration::from_millis(800)).is_err(),
            "no second batch"
        );
    }

    #[test]
    fn a_flap_that_settles_back_reports_nothing() {
        let src = FakeSource::with_volumes(vec![vol("a", "/m/a")]);
        let (m, rx) = start(&src);
        rx.recv_timeout(LONG).unwrap();
        src.remove(&VolumeId::new("a"));
        m.rescan();
        thread::sleep(Duration::from_millis(15));
        src.add(vol("a", "/m/a"));
        m.rescan();
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
        assert_eq!(m.generation(), 1);
    }

    #[test]
    fn a_steady_flap_is_capped() {
        let src = FakeSource::new();
        let (m, rx) = start(&src);
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        // Change the list every 30 ms, faster than the 60 ms quiet time, for far longer than max.
        let stop = Arc::new(AtomicBool::new(false));
        let flapper = {
            let (src, stop, waker) = (src.clone(), Arc::clone(&stop), m.waker.clone());
            thread::spawn(move || {
                let mut n = 0;
                while !stop.load(Ordering::SeqCst) {
                    n += 1;
                    src.add(vol("f", &format!("/m/f{n}")));
                    waker.wake();
                    thread::sleep(Duration::from_millis(30));
                }
            })
        };
        let got = rx.recv_timeout(Duration::from_secs(2));
        stop.store(true, Ordering::SeqCst);
        flapper.join().unwrap();
        assert!(
            got.is_ok(),
            "the cap must force a report while the device keeps flapping"
        );
        drop(m);
    }

    #[test]
    fn drop_stops_the_worker_thread() {
        let src = FakeSource::new();
        let (m, _rx) = start(&src);
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        let shared = Arc::downgrade(&m.shared);
        let t = Instant::now();
        drop(m);
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "drop must not wait for the poll interval"
        );
        // The worker held the only other strong reference; it is gone once the thread has ended.
        assert!(shared.upgrade().is_none());
    }

    #[test]
    fn rescan_wakes_a_sleeping_worker() {
        let src = FakeSource::new();
        src.set_poll_interval(Duration::from_secs(3600));
        let (m, rx) = start(&src);
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        let before = src.snapshot_count();
        src.add(vol("a", "/m/a"));
        m.rescan();
        assert_eq!(rx.recv_timeout(LONG).unwrap().len(), 1);
        assert!(src.snapshot_count() > before);
    }

    #[test]
    fn idle_worker_does_not_snapshot() {
        let src = FakeSource::new();
        src.set_poll_interval(Duration::from_secs(3600));
        let (m, _rx) = start(&src);
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        let n = src.snapshot_count();
        thread::sleep(Duration::from_millis(300));
        assert_eq!(src.snapshot_count(), n, "no polling without an event");
        drop(m);
    }

    #[test]
    fn fallback_poll_sees_a_missed_event() {
        let src = FakeSource::new();
        src.set_poll_interval(Duration::from_millis(50));
        let (m, rx) = start(&src);
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        src.add(vol("a", "/m/a"));
        assert_eq!(rx.recv_timeout(LONG).unwrap().len(), 1);
        drop(m);
    }

    fn eject_outcome(m: &Monitor, id: &str) -> (Result<(), EjectError>, String) {
        let (tx, rx) = channel();
        let caller = thread::current().id();
        m.eject(VolumeId::new(id), move |r| {
            let name = thread::current().name().unwrap_or("").to_owned();
            assert_ne!(thread::current().id(), caller);
            let _ = tx.send((r, name));
        });
        rx.recv_timeout(LONG).unwrap()
    }

    #[test]
    fn eject_success_busy_gone_and_thread_name() {
        let src = FakeSource::with_volumes(vec![vol("ok", "/m/ok"), vol("busy", "/m/busy")]);
        src.set_eject_result(&VolumeId::new("busy"), Err(EjectError::Busy));
        let (m, rx) = start(&src);
        rx.recv_timeout(LONG).unwrap();

        let (r, name) = eject_outcome(&m, "ok");
        assert_eq!(r, Ok(()));
        assert_eq!(name, "vuna-eject");
        // The successful eject wakes the worker, which reports the removal.
        assert_eq!(
            rx.recv_timeout(LONG).unwrap(),
            vec![VolumeEvent::Removed(VolumeId::new("ok"))]
        );

        assert_eq!(eject_outcome(&m, "busy").0, Err(EjectError::Busy));
        assert_eq!(
            m.volumes().len(),
            1,
            "a refused eject leaves the volume listed"
        );
        assert_eq!(eject_outcome(&m, "nope").0, Err(EjectError::Gone));
        assert_eq!(src.ejected().len(), 3);
    }

    #[test]
    fn eject_does_not_stall_the_worker_while_running() {
        let src = FakeSource::with_volumes(vec![vol("a", "/m/a"), vol("slow", "/m/slow")]);
        src.set_eject_result(&VolumeId::new("slow"), Ok(()));
        src.set_eject_delay(Duration::from_millis(150));
        src.set_remove_on_eject(false);
        let (m, rx) = start(&src);
        rx.recv_timeout(LONG).unwrap();
        let (tx, done) = channel();
        let t = Instant::now();
        m.eject(VolumeId::new("slow"), move |r| {
            let _ = tx.send(r);
        });
        assert!(
            t.elapsed() < Duration::from_millis(100),
            "eject must return at once"
        );
        assert_eq!(done.recv_timeout(LONG).unwrap(), Ok(()));
        // The worker resumes afterwards.
        src.add(vol("b", "/m/b"));
        m.rescan();
        assert_eq!(rx.recv_timeout(LONG).unwrap().len(), 1);
    }

    #[test]
    fn eject_times_out_once_and_the_worker_recovers() {
        let src = FakeSource::with_volumes(vec![vol("hang", "/m/hang")]);
        src.set_eject_delay(Duration::from_millis(1200));
        src.set_default_eject_result(Ok(()));
        src.set_remove_on_eject(false);
        let (m, rx) = start(&src);
        rx.recv_timeout(LONG).unwrap();

        let (tx, done) = channel();
        let calls = Arc::new(AtomicU64::new(0));
        let c = Arc::clone(&calls);
        let t = Instant::now();
        m.eject(VolumeId::new("hang"), move |r| {
            c.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(r);
        });
        let r = done.recv_timeout(LONG).unwrap();
        assert!(matches!(r, Err(EjectError::Other(_))), "{r:?}");
        assert!(
            t.elapsed() < Duration::from_millis(1000),
            "reported at the timeout, not when the call ends"
        );
        // The late completion of the stuck call must not call back a second time.
        thread::sleep(Duration::from_millis(1400));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // The stuck call has finished; the monitor works again.
        src.add(vol("b", "/m/b"));
        m.rescan();
        assert_eq!(rx.recv_timeout(LONG).unwrap().len(), 1);
    }

    #[test]
    fn worker_survives_a_stuck_eject_and_drop_does_not_hang() {
        let src = FakeSource::with_volumes(vec![vol("hang", "/m/hang")]);
        src.set_eject_delay(Duration::from_millis(1500));
        src.set_default_eject_result(Ok(()));
        let (m, rx) = start(&src);
        rx.recv_timeout(LONG).unwrap();
        let (tx, done) = channel();
        m.eject(VolumeId::new("hang"), move |r| {
            let _ = tx.send(r);
        });
        assert!(done.recv_timeout(LONG).unwrap().is_err());
        let t = Instant::now();
        drop(m);
        assert!(
            t.elapsed() < Duration::from_millis(1000),
            "drop must not wait for a stuck eject"
        );
    }

    #[test]
    fn panicking_handler_does_not_kill_the_worker() {
        let src = FakeSource::new();
        let seen = Arc::new(AtomicU64::new(0));
        let s = Arc::clone(&seen);
        let m = Monitor::start_with(
            Box::new(src.clone()),
            move |_| {
                s.fetch_add(1, Ordering::SeqCst);
                panic!("boom");
            },
            PathRules::native(),
            fast(),
        );
        while m.generation() == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        src.add(vol("a", "/m/a"));
        m.rescan();
        let t = Instant::now();
        while seen.load(Ordering::SeqCst) == 0 && t.elapsed() < LONG {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        src.add(vol("b", "/m/b"));
        m.rescan();
        while seen.load(Ordering::SeqCst) < 2 && t.elapsed() < LONG {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(seen.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn volume_of_and_is_removable_path() {
        let src = FakeSource::with_volumes(vec![
            vol("outer", "/Media/USB"),
            vol("inner", "/Media/USB/inner"),
        ]);
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let m = Monitor::start_with(
            Box::new(src),
            move |ev| {
                let _ = lock(&tx).send(ev);
            },
            PathRules {
                style: PathStyle::Unix,
                cmp: case_insensitive,
            },
            fast(),
        );
        rx.recv_timeout(LONG).unwrap();
        assert_eq!(
            m.volume_of(Path::new("/media/usb/INNER/a.mp4"))
                .unwrap()
                .id
                .as_str(),
            "inner"
        );
        assert_eq!(
            m.volume_of(Path::new("/media/usb/x/")).unwrap().id.as_str(),
            "outer"
        );
        assert!(m.volume_of(Path::new("/home/a")).is_none());
        assert!(m.is_removable_path(Path::new("/Media/USB/never/existed.mp4")));
        assert!(!m.is_removable_path(Path::new("/Media")));
    }
}
