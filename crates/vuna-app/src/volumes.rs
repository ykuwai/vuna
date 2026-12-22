//! The app's view of removable volumes (D-082): one `vuna_volumes::Monitor` for the process.
//!
//! Every query here is lexical or a pointer copy and safe to call from the UI thread. The worker
//! behind it tells the windows (a sync tick on each) and queues the events for `App` to act on.
//!
//! The rule this file exists for: anything that scans on its own (search, duplicate detection,
//! Home rows, hover previews, next up, thumbnails) must go through [`auto_scan_allowed`] (or
//! [`allowed_on_page`]) before it reads a path. A removable volume is read only when the user
//! asked for it, by registering a folder on it or by opening its page.

mod fake;

use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use vuna_volumes::{
    DeviceKind, EjectError, Monitor, PathRules, VolumeEvent, VolumeId, VolumeInfo, find_volume,
};

struct State {
    monitor: Monitor,
    /// Events the worker reported that no window has handled yet.
    events: Arc<Mutex<Vec<VolumeEvent>>>,
}

static STATE: OnceLock<Arc<State>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// A monitor installed by one test (tests run on threads of one process, so they cannot
    /// share `STATE`).
    static TEST_STATE: std::cell::RefCell<Option<Arc<State>>> = const { std::cell::RefCell::new(None) };
}

fn state() -> Option<Arc<State>> {
    #[cfg(test)]
    if let Some(s) = TEST_STATE.with(|t| t.borrow().clone()) {
        return Some(s);
    }
    STATE.get().cloned()
}

/// Starts watching. Call once, on the UI thread, before the first window shows. With
/// `VUNA_FAKE_VOLUMES` set, the volumes are directories made up for testing (see `fake`).
pub fn init() {
    STATE.get_or_init(|| {
        let events: Arc<Mutex<Vec<VolumeEvent>>> = Arc::default();
        let queue = Arc::clone(&events);
        let source = fake::from_env().unwrap_or_else(vuna_volumes::platform_source);
        let monitor = Monitor::start(source, move |batch| {
            queue.locked().extend(batch);
            let _ = slint::invoke_from_event_loop(|| {
                crate::windows::each_ui(|ui| ui.invoke_sync_tick());
            });
        });
        Arc::new(State { monitor, events })
    });
}

/// The volumes connected now, as of the last report.
pub fn list() -> Arc<Vec<VolumeInfo>> {
    state().map(|s| s.monitor.volumes()).unwrap_or_default()
}

/// Grows whenever the list was reported; compare with the value a view was built for.
pub fn generation() -> u64 {
    state().map_or(0, |s| s.monitor.generation())
}

/// The volume `path` is on (lexical, never touches the disk).
pub fn volume_of(path: &Path) -> Option<VolumeInfo> {
    state()?.monitor.volume_of(path)
}

/// Whether `path` is on a listed removable volume (lexical).
pub fn is_removable_path(path: &Path) -> bool {
    state().is_some_and(|s| s.monitor.is_removable_path(path))
}

/// `path` is `root` or inside it, by the OS's path rules (case, separators), lexically.
pub fn path_under(path: &Path, root: &Path) -> bool {
    let rules = PathRules::native();
    let probe = VolumeInfo {
        id: VolumeId::new(""),
        label: String::new(),
        capacity: None,
        mount_path: root.to_path_buf(),
        fs: None,
        kind: DeviceKind::Other,
        ejectable: false,
        read_only: false,
    };
    find_volume(std::slice::from_ref(&probe), path, rules).is_some()
}

/// The decision behind [`auto_scan_allowed`], on an explicit list so it can be tested: a path
/// that is on none of `volumes` is fine; one that is on a volume needs a saved root above it.
fn allowed_in(volumes: &[VolumeInfo], path: &Path, saved_roots: &[PathBuf]) -> bool {
    find_volume(volumes, path, PathRules::native()).is_none()
        || saved_roots.iter().any(|root| path_under(path, root))
}

/// Whether something that runs without the user asking (search, duplicate detection, Home rows,
/// hover previews, next-up, thumbnails) may read `path`. A removable volume is read only when
/// the user added a folder on it to the sidebar (`saved_roots`); opening a page on it does not
/// count. Never while the volume is being ejected. Before the monitor has made its first report
/// the answer for an unsaved path is no, since nothing is known yet (workers call
/// [`wait_ready`] first, so this only happens in the first moments).
pub fn auto_scan_allowed(path: &Path, saved_roots: &[PathBuf]) -> bool {
    let Some(s) = state() else {
        return true;
    };
    if is_released(path) {
        return false;
    }
    if s.monitor.generation() == 0 {
        return saved_roots.iter().any(|root| path_under(path, root));
    }
    allowed_in(&s.monitor.volumes(), path, saved_roots)
}

/// [`auto_scan_allowed`], and also fine when `path` is inside `page_dir`, the folder page the
/// user is looking at: opening a device's page is asking to see what is on it (its cards get
/// thumbnails and previews). `None` for pages that are not a folder.
pub fn allowed_on_page(path: &Path, saved_roots: &[PathBuf], page_dir: Option<&Path>) -> bool {
    auto_scan_allowed(path, saved_roots)
        || (page_dir.is_some_and(|dir| path_under(path, dir)) && !is_released(path))
}

static GAVE_UP: AtomicBool = AtomicBool::new(false);

/// Blocks a worker thread until the monitor has made its first report, at most `max`. Call it at
/// the top of background work that will ask [`auto_scan_allowed`]. Never call it on the UI
/// thread. If the first report is slower than `max` (a slow drive being probed), the wait is given
/// up once and later calls return at once; [`auto_scan_allowed`] keeps answering "saved folders
/// only" until the report is in, and every window refreshes its pages when it arrives
/// (`App::handle_volume_events` watches [`generation`]).
pub fn wait_ready(max: Duration) {
    if state().is_none() || GAVE_UP.load(Ordering::Relaxed) {
        return;
    }
    let until = Instant::now() + max;
    while generation() == 0 {
        if Instant::now() >= until {
            tracing::warn!("the volume monitor has not reported; removable volumes are unknown");
            GAVE_UP.store(true, Ordering::Relaxed);
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// How long background work waits for the first report at start-up (longer than the 3 seconds
/// the Windows probe of a new drive may take).
pub const READY_WAIT: Duration = Duration::from_secs(4);

// ---------------------------------------------------------------------------------------------
// Volumes being ejected: nothing may read them meanwhile, not even a saved folder's scan.

static RELEASED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// From now on `path` and everything under it counts as let go of (see [`is_released`]).
pub fn hold_released(mount: &Path) {
    let mut held = RELEASED.locked();
    if !held.iter().any(|m| m == mount) {
        held.push(mount.to_path_buf());
    }
}

/// The volume may be read again (the eject failed, or the volume came back).
pub fn unhold_released(mount: &Path) {
    RELEASED.locked().retain(|m| m != mount);
}

/// `path` is under a volume that is being ejected (or was ejected and is not back).
pub fn is_released(path: &Path) -> bool {
    let held = RELEASED.locked();
    !held.is_empty() && held.iter().any(|m| path_under(path, m))
}

// ---------------------------------------------------------------------------------------------
// Work that still holds files on a volume, for an eject to wait for.

static NEXT_READ: AtomicU64 = AtomicU64::new(1);
static READING: Mutex<Vec<(u64, PathBuf)>> = Mutex::new(Vec::new());
static CLOSING: AtomicUsize = AtomicUsize::new(0);

/// Marks that a file on a removable volume is being read, until dropped. A path on an ordinary
/// disk costs nothing.
pub struct ReadGuard(Option<u64>);

/// See [`ReadGuard`].
pub fn read_guard(path: &Path) -> ReadGuard {
    if !is_removable_path(path) {
        return ReadGuard(None);
    }
    let id = NEXT_READ.fetch_add(1, Ordering::Relaxed);
    READING.locked().push((id, path.to_path_buf()));
    ReadGuard(Some(id))
}

impl Drop for ReadGuard {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            READING.locked().retain(|(i, _)| *i != id);
        }
    }
}

/// Reads of files under `mount` that have not ended, plus players and thumbnailers still being
/// closed on their threads (the latter are not told apart by volume: they end in moments).
pub fn pending_work(mount: &Path) -> usize {
    reads_under(mount) + CLOSING.load(Ordering::Acquire)
}

fn reads_under(mount: &Path) -> usize {
    READING
        .locked()
        .iter()
        .filter(|(_, p)| path_under(p, mount))
        .count()
}

/// Runs `f` on a new thread called `name`, counted in [`pending_work`] until it returns. For
/// dropping players and thumbnailers, which joins their threads and closes their files.
pub fn spawn_tracked(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            CLOSING.fetch_sub(1, Ordering::AcqRel);
        }
    }
    CLOSING.fetch_add(1, Ordering::AcqRel);
    let done = Done;
    crate::spawn::named(name, move || {
        let _done = done;
        f();
    })
}

// ---------------------------------------------------------------------------------------------

/// Takes the events reported since the last call.
pub fn take_events() -> Vec<VolumeEvent> {
    state()
        .map(|s| std::mem::take(&mut *s.events.locked()))
        .unwrap_or_default()
}

/// Nudges the worker to look now (a window gained focus).
pub fn rescan() {
    if let Some(s) = state() {
        s.monitor.rescan();
    }
}

/// Asks the OS to eject `id`; `on_done` runs once, on another thread. Release every file the
/// app holds on the volume first (`App::release_volume`).
pub fn eject(id: VolumeId, on_done: impl FnOnce(Result<(), EjectError>) + Send + 'static) {
    match state() {
        Some(s) => s.monitor.eject(id, on_done),
        None => on_done(Err(EjectError::Unsupported("volumes not started".into()))),
    }
}

/// A monitor over `source` for the current test only (see `TEST_STATE`). Returns once the first
/// report is in.
#[cfg(test)]
pub(crate) fn install_for_test(source: &vuna_volumes::FakeSource) {
    let events: Arc<Mutex<Vec<VolumeEvent>>> = Arc::default();
    let queue = Arc::clone(&events);
    let monitor = Monitor::start(Box::new(source.clone()), move |batch| {
        queue.locked().extend(batch);
    });
    let s = Arc::new(State { monitor, events });
    TEST_STATE.with(|t| *t.borrow_mut() = Some(s));
    wait_generation(1);
}

/// Waits (in a test) until the monitor's generation reaches `at_least`.
#[cfg(test)]
pub(crate) fn wait_generation(at_least: u64) {
    let until = Instant::now() + Duration::from_secs(10);
    while generation() < at_least {
        assert!(Instant::now() < until, "the monitor did not report");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A test path written Unix style, made absolute for the OS the tests run on: on Windows
/// `/run/media/u/CAM` becomes `C:\run\media\u\CAM`, since a path without a drive is not
/// absolute there and would sit on no volume. A path that is already the OS's own (a temporary
/// folder) is kept as it is.
#[cfg(test)]
pub(crate) fn tp(unix: &str) -> &'static Path {
    let path = if cfg!(windows) && unix.starts_with('/') {
        PathBuf::from(format!("C:{}", unix.replace('/', "\\")))
    } else {
        PathBuf::from(unix)
    };
    Box::leak(path.into_boxed_path())
}

#[cfg(test)]
pub(crate) fn test_volume(id: &str, label: &str, mount: &str) -> VolumeInfo {
    VolumeInfo {
        id: VolumeId::new(id),
        label: label.to_owned(),
        capacity: Some(8 << 30),
        mount_path: tp(mount).to_path_buf(),
        fs: Some("exfat".into()),
        kind: DeviceKind::Usb,
        ejectable: true,
        read_only: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_volumes::FakeSource;

    fn usb() -> Vec<VolumeInfo> {
        vec![test_volume("uuid:A", "CAM", "/run/media/u/CAM")]
    }

    #[test]
    fn a_path_off_every_volume_is_always_fine() {
        assert!(allowed_in(&usb(), tp("/home/u/videos/a.mp4"), &[]));
        // A sibling that only shares a name prefix is not on the volume.
        assert!(allowed_in(&usb(), tp("/run/media/u/CAM2/a.mp4"), &[]));
    }

    #[test]
    fn a_removable_path_needs_a_saved_folder_above_it() {
        let file = tp("/run/media/u/CAM/DCIM/a.mp4");
        assert!(!allowed_in(&usb(), file, &[]));
        // Opening a page on it is not registering it: unrelated roots change nothing.
        assert!(!allowed_in(
            &usb(),
            file,
            &[tp("/home/u/videos").to_path_buf()]
        ));
        assert!(allowed_in(
            &usb(),
            file,
            &[tp("/run/media/u/CAM/DCIM").to_path_buf()]
        ));
        assert!(allowed_in(
            &usb(),
            file,
            &[tp("/run/media/u/CAM").to_path_buf()]
        ));
        // The folder beside the saved one is still refused.
        assert!(!allowed_in(
            &usb(),
            tp("/run/media/u/CAM/PRIVATE/b.mp4"),
            &[tp("/run/media/u/CAM/DCIM").to_path_buf()]
        ));
    }

    #[test]
    fn dot_dot_cannot_climb_out_of_a_saved_folder() {
        let roots = [tp("/run/media/u/CAM/DCIM").to_path_buf()];
        assert!(!allowed_in(
            &usb(),
            tp("/run/media/u/CAM/DCIM/../PRIVATE/b.mp4"),
            &roots
        ));
    }

    #[test]
    fn the_installed_monitor_decides_for_the_global_gate() {
        let src = FakeSource::with_volumes(usb());
        install_for_test(&src);
        let file = tp("/run/media/u/CAM/a.mp4");
        assert!(is_removable_path(file));
        assert!(!auto_scan_allowed(file, &[]));
        assert!(auto_scan_allowed(
            file,
            &[tp("/run/media/u/CAM").to_path_buf()]
        ));
        assert!(auto_scan_allowed(tp("/home/u/a.mp4"), &[]));
        // The page a user opened lets its own cards be read, and nothing else on the volume.
        let page = tp("/run/media/u/CAM/DCIM");
        assert!(allowed_on_page(
            tp("/run/media/u/CAM/DCIM/a.mp4"),
            &[],
            Some(page)
        ));
        assert!(!allowed_on_page(file, &[], Some(page)));
        assert!(!allowed_on_page(file, &[], None));
    }

    #[test]
    fn nothing_is_read_while_the_volume_is_being_ejected() {
        let src = FakeSource::with_volumes(vec![test_volume("uuid:E", "EJ", "/run/media/u/EJ")]);
        install_for_test(&src);
        let mount = tp("/run/media/u/EJ");
        let file = tp("/run/media/u/EJ/a.mp4");
        let saved = [mount.to_path_buf()];
        assert!(auto_scan_allowed(file, &saved));
        hold_released(mount);
        assert!(!auto_scan_allowed(file, &saved));
        assert!(!allowed_on_page(file, &[], Some(mount)));
        unhold_released(mount);
        assert!(auto_scan_allowed(file, &saved));
    }

    #[test]
    fn before_the_first_report_only_saved_folders_are_read() {
        // A monitor that has not reported: nothing is known about what is removable.
        let src = FakeSource::with_volumes(usb());
        src.set_poll_interval(Duration::from_secs(60));
        let events: Arc<Mutex<Vec<VolumeEvent>>> = Arc::default();
        let monitor = Monitor::start(Box::new(src.clone()), |_| {});
        let s = Arc::new(State { monitor, events });
        // Look before the worker has had a chance: generation may already be 1 on a fast
        // machine, so only assert the safe direction when it is still 0.
        if s.monitor.generation() == 0 {
            TEST_STATE.with(|t| *t.borrow_mut() = Some(s.clone()));
            let file = tp("/run/media/u/CAM/a.mp4");
            assert!(!auto_scan_allowed(file, &[]));
            assert!(!auto_scan_allowed(tp("/home/u/a.mp4"), &[]));
            assert!(auto_scan_allowed(
                file,
                &[tp("/run/media/u/CAM").to_path_buf()]
            ));
        }
    }

    #[test]
    fn reads_are_counted_until_they_end() {
        let src = FakeSource::with_volumes(vec![test_volume("uuid:R", "RD", "/run/media/u/RD")]);
        install_for_test(&src);
        let mount = tp("/run/media/u/RD");
        let other = tp("/home/u/a.mp4");
        assert_eq!(reads_under(mount), 0);
        let guard = read_guard(tp("/run/media/u/RD/a.mp4"));
        let _ordinary = read_guard(other);
        assert_eq!(reads_under(mount), 1);
        drop(guard);
        assert_eq!(reads_under(mount), 0);
    }
}
