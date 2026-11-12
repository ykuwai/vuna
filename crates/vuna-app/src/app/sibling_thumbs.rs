//! Thumbnails for the side panel's "same folder" list. The panel shows one folder at a time
//! (the visible tab's), so one worker serves it. It starts around the video playing, not at the
//! top of the list: a video deep in a long folder must find its neighbours' pictures ready, in
//! any tab. A newer request replaces the one still running (see `Requests`).

use super::notify;
use crate::home::VideoEntry;
use crate::sync::MutexExt;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// How many pictures one request makes at most (the neighbours of the playing video).
pub(super) const WINDOW: usize = 60;

pub(crate) type Thumbs = Mutex<HashMap<PathBuf, VideoEntry>>;

/// Which request the worker is serving. Starting a request makes the older one stop at its
/// next file, so a quick tab switch never leaves two workers reading the same folder.
#[derive(Default)]
pub(super) struct Requests(AtomicU64);

impl Requests {
    pub(super) fn begin(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel) + 1
    }
    fn is_current(&self, id: u64) -> bool {
        self.0.load(Ordering::Acquire) == id
    }
}

/// What the panel's pictures were last asked for: the folder and the video in it.
pub(super) type Asked = Option<(PathBuf, Option<PathBuf>)>;

/// Whether the pictures around `current` in `dir` must be requested now. A new folder or a new
/// video asks again, but while the panel is closed only a folder not yet asked for does (the
/// first pictures are made as soon as the folder is listed, so they are there when the panel
/// opens, and nothing more is read for a panel nobody looks at).
pub(super) fn should_request(
    asked: &Asked,
    dir: &Path,
    current: Option<&Path>,
    panel_open: bool,
) -> bool {
    match asked {
        Some((d, c)) if d == dir => panel_open && c.as_deref() != current,
        _ => true,
    }
}

/// The files to make pictures for, nearest to `current` first (the video itself, the next, the
/// one before, and so on outwards), at most `cap`. Without a known current video the top of
/// the list.
pub(super) fn window_order(files: &[PathBuf], current: Option<&Path>, cap: usize) -> Vec<PathBuf> {
    let centre = current
        .and_then(|c| files.iter().position(|f| f == c))
        .unwrap_or(0);
    let mut order = Vec::with_capacity(cap.min(files.len()));
    let mut step = 0usize;
    while order.len() < cap && (centre + step < files.len() || step <= centre) {
        if centre + step < files.len() {
            order.push(files[centre + step].clone());
        }
        if step > 0 && step <= centre && order.len() < cap {
            order.push(files[centre - step].clone());
        }
        step += 1;
    }
    order
}

/// Makes the pictures for `order`, one by one, until `keep_going` says the panel moved on.
/// `allowed` and `make` are the volume gate (D-084) and the work itself; `done` runs after
/// each file (it repaints the panel). Worker thread.
pub(super) fn run_window(
    order: &[PathBuf],
    thumbs: &Thumbs,
    keep_going: impl Fn() -> bool,
    allowed: impl Fn(&Path) -> bool,
    make: impl Fn(&Path) -> VideoEntry,
    done: impl Fn(),
) {
    for path in order {
        if !keep_going() {
            return;
        }
        if thumbs.locked().contains_key(path) || !allowed(path) {
            continue;
        }
        let entry = make(path);
        thumbs.locked().insert(path.clone(), entry);
        done();
    }
}

/// One request for the panel's pictures, taken on the UI thread (so a later request replaces
/// it) and carried out on a worker.
pub(super) struct Job {
    lib: Arc<vuna_library::Library>,
    dir: PathBuf,
    current: Option<PathBuf>,
    id: u64,
    requests: Arc<Requests>,
    folder: Arc<Mutex<Option<super::FolderListing>>>,
    thumbs: Arc<Thumbs>,
    ui: slint::Weak<crate::AppWindow>,
    opted: Vec<PathBuf>,
}

impl Job {
    /// Makes the pictures for `files` around the playing video (worker thread).
    pub(super) fn run(self, files: &[PathBuf]) {
        let order = window_order(files, self.current.as_deref(), WINDOW);
        crate::volumes::wait_ready(crate::volumes::READY_WAIT);
        run_window(
            &order,
            &self.thumbs,
            || {
                self.requests.is_current(self.id)
                    && self
                        .folder
                        .locked()
                        .as_ref()
                        .is_some_and(|(d, _)| *d == self.dir)
            },
            // Fingerprints and thumbnails would read every file: not on a removable volume
            // unless its folder is saved (D-084).
            |p| crate::volumes::auto_scan_allowed(p, &self.opted),
            |p| {
                let mut entry = VideoEntry::bare(p);
                crate::home::complete_entry(&self.lib, &mut entry);
                entry
            },
            || notify::tick(&self.ui),
        );
    }
}

impl super::App {
    /// A request for the pictures around `current` in `dir`; it replaces the one running.
    pub(super) fn thumb_job(&self, dir: &Path, current: Option<PathBuf>) -> Option<Job> {
        // Songs have no frames to take: their rows show no picture yet (D-083).
        if current.as_deref().is_some_and(|p| {
            crate::folder::MediaKind::of(p) == Some(crate::folder::MediaKind::Audio)
        }) {
            return None;
        }
        Some(Job {
            lib: self.library.clone()?,
            dir: dir.to_path_buf(),
            current,
            id: self.thumb_requests.begin(),
            requests: self.thumb_requests.clone(),
            folder: self.folder.clone(),
            thumbs: self.sibling_thumbs.clone(),
            ui: self.ui.clone(),
            opted: self.saved_dirs(),
        })
    }

    /// Asks again for the pictures around the playing video of the listed folder `dir`, when
    /// `should_request` says so (the video changed, or another tab came to the front).
    pub(super) fn refresh_sibling_thumbs(&mut self, dir: &Path, current: Option<&Path>) {
        let open = self.ui().get_panel_open();
        if !should_request(&self.thumbs_asked, dir, current, open) {
            return;
        }
        let files = match self.folder.locked().as_ref() {
            Some((d, files)) if d == dir && !files.is_empty() => files.clone(),
            _ => return,
        };
        self.thumbs_asked = Some((dir.to_path_buf(), current.map(Path::to_path_buf)));
        if let Some(job) = self.thumb_job(dir, current.map(Path::to_path_buf)) {
            crate::spawn::named("vuna-sibling-window", move || job.run(&files));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/v/f{i:03}.mp4")))
            .collect()
    }

    fn names(v: &[PathBuf]) -> Vec<usize> {
        v.iter()
            .map(|p| {
                p.file_stem().unwrap().to_str().unwrap()[1..]
                    .parse()
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn window_starts_at_the_playing_video_and_widens() {
        let f = files(20);
        let order = window_order(&f, Some(&f[10]), 5);
        assert_eq!(names(&order), vec![10, 11, 9, 12, 8]);
    }

    #[test]
    fn window_at_the_edges_keeps_going_on_the_other_side() {
        let f = files(10);
        assert_eq!(names(&window_order(&f, Some(&f[0]), 4)), vec![0, 1, 2, 3]);
        assert_eq!(names(&window_order(&f, Some(&f[9]), 4)), vec![9, 8, 7, 6]);
        assert_eq!(
            names(&window_order(&f, Some(&f[8]), 5)),
            vec![8, 9, 7, 6, 5]
        );
    }

    #[test]
    fn window_covers_a_short_list_once_and_without_a_current_video_starts_at_the_top() {
        let f = files(5);
        let mut all = names(&window_order(&f, Some(&f[2]), 60));
        all.sort();
        assert_eq!(all, vec![0, 1, 2, 3, 4]);
        assert_eq!(names(&window_order(&f, None, 3)), vec![0, 1, 2]);
        assert_eq!(
            names(&window_order(&f, Some(Path::new("/elsewhere.mp4")), 2)),
            vec![0, 1]
        );
        assert!(window_order(&[], None, 5).is_empty());
        assert!(window_order(&f, Some(&f[2]), 0).is_empty());
    }

    #[test]
    fn a_video_deep_in_a_long_folder_gets_the_pictures_around_it() {
        let f = files(500);
        let order = window_order(&f, Some(&f[400]), WINDOW);
        assert_eq!(order.len(), WINDOW);
        assert!(order.contains(&f[400]) && order.contains(&f[371]) && order.contains(&f[429]));
        assert!(!order.contains(&f[0]));
    }

    #[test]
    fn request_rules() {
        let dir = Path::new("/v");
        let a = Path::new("/v/a.mp4");
        let b = Path::new("/v/b.mp4");
        let asked: Asked = Some((dir.to_path_buf(), Some(a.to_path_buf())));
        // Nothing asked yet, or another folder: always, panel or not.
        assert!(should_request(&None, dir, Some(a), false));
        assert!(should_request(&asked, Path::new("/w"), Some(a), false));
        // The same video again: never.
        assert!(!should_request(&asked, dir, Some(a), true));
        // Another video of the same folder: only for an open panel.
        assert!(!should_request(&asked, dir, Some(b), false));
        assert!(should_request(&asked, dir, Some(b), true));
    }

    fn entry(p: &Path) -> VideoEntry {
        VideoEntry::bare(p)
    }

    #[test]
    fn worker_serves_two_folders_in_sequence_and_stops_when_replaced() {
        let thumbs = Thumbs::default();
        let requests = Requests::default();
        let (a, b) = (
            files(8),
            (0..6)
                .map(|i| PathBuf::from(format!("/w/g{i}.mp4")))
                .collect::<Vec<_>>(),
        );
        let made = std::cell::RefCell::new(Vec::new());
        // Folder A, playing f5: all 8 get an entry, nearest first.
        let id = requests.begin();
        run_window(
            &window_order(&a, Some(&a[5]), WINDOW),
            &thumbs,
            || requests.is_current(id),
            |_| true,
            |p| {
                made.borrow_mut().push(p.to_path_buf());
                entry(p)
            },
            || {},
        );
        assert_eq!(thumbs.locked().len(), 8);
        assert_eq!(made.borrow()[0], a[5]);
        // Folder B right after, in another "tab": its own files get entries too.
        let id = requests.begin();
        run_window(
            &window_order(&b, Some(&b[0]), WINDOW),
            &thumbs,
            || requests.is_current(id),
            |_| true,
            entry,
            || {},
        );
        assert_eq!(thumbs.locked().len(), 14);
        // A request replaced while it runs stops at its next file; the volume gate skips files.
        let first = requests.begin();
        let seen = std::cell::Cell::new(0);
        let c = files(30)
            .into_iter()
            .map(|p| PathBuf::from("/c").join(p.file_name().unwrap()))
            .collect::<Vec<_>>();
        run_window(
            &c,
            &thumbs,
            || requests.is_current(first),
            |p| p != c[1],
            |p| {
                seen.set(seen.get() + 1);
                if seen.get() == 3 {
                    requests.begin();
                }
                entry(p)
            },
            || {},
        );
        assert_eq!(seen.get(), 3);
        assert!(!thumbs.locked().contains_key(&c[1]));
        assert!(thumbs.locked().contains_key(&c[0]));
        // c[1] was skipped, so the third file made is c[3]; c[4] never was.
        assert!(thumbs.locked().contains_key(&c[3]));
        assert!(!thumbs.locked().contains_key(&c[4]));
    }
}
