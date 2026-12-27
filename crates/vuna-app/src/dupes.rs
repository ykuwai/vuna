//! Duplicate files in the app (D-069): which files are looked at, the low priority background
//! scan and its state, the lookup the cards use to show "in 2 places", the text for the
//! duplicates page, and the OS trash.
//!
//! One scan runs for the whole app, however many windows are open. It only looks at files vuna
//! already knows: paths in the library, the folders in the sidebar (all the way down) and the
//! folders videos were opened from (their own files). Everything it learns is cached in the
//! library, so a second scan of an unchanged tree only lists it.
//!
//! Photos (D-132) are looked at only when the duplicates page asks for them (`Want::photos`):
//! the start-up scan and the scan after a cleanup stay with videos, so a library of tens of
//! thousands of photos costs nothing until the page is opened with photos in view. The pictures
//! are compared by a perceptual hash, made one photo at a time at the lowest priority and cached.

pub(crate) mod text;

use crate::folder::{canonical, is_video_file, outermost};
use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use vuna_core::WindowId;
use vuna_library::{
    DuplicateGroup, DuplicateKind, FileInfo, Library, Phase, PhotoScan, PhotoSig, Progress,
    Similarity,
};

#[cfg(test)]
use text::{codec_name, format_bitrate};
pub use text::{describe, describe_photo, format_size, short_folder};

/// Folders videos were opened from that are listed for duplicates (their own files only).
const RECENT_FOLDERS: usize = 50;
/// The walk of a sidebar folder stops after this many entries, so a huge tree cannot run away.
const MAX_ENTRIES: usize = 300_000;
const MAX_DEPTH: usize = 16;
/// Reading takes at most this share of the time; the rest is sleep, so the disk and the CPU
/// stay free for playback.
const DUTY: f32 = 0.5;
/// Progress and thumbnails reach the screen at most this often.
const NOTIFY_EVERY: Duration = Duration::from_millis(350);
/// A visit to the duplicates page starts a new scan only if the last one ended this long ago.
const RESCAN_AFTER: Duration = Duration::from_secs(45);

/// What the next scan is asked to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Want {
    /// Photos too, not only videos.
    pub photos: bool,
    /// How alike two photos must look (see `vuna_library::Similarity`).
    pub similarity: Similarity,
}

impl Want {
    pub const VIDEOS: Want = Want {
        photos: false,
        similarity: Similarity::Normal,
    };
}

/// Where the scan stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    /// No scan has run yet.
    Idle,
    Scanning(Progress),
    /// The last scan ran to the end.
    Ready,
}

/// A group of identical files and the picture shown for it.
#[derive(Debug, Clone)]
pub struct GroupView {
    pub group: DuplicateGroup,
    /// The picture of a group of videos.
    pub thumb: Option<PathBuf>,
    /// The picture of each copy of a group of photos, in the photo thumbnail cache.
    pub copy_thumbs: HashMap<PathBuf, PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub status: Status,
    /// Largest reclaimable size first. A new `Arc` and a higher `generation` whenever the groups
    /// or their pictures change, so a window can tell whether to rebuild its lists.
    pub groups: Arc<Vec<GroupView>>,
    pub generation: u64,
    /// What the next scan will look at.
    pub want: Want,
}

/// Where a path sits in its group.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub hash: String,
    /// How many copies (places) the group has.
    pub copies: usize,
    /// 0 is the copy proposed to keep.
    pub rank: usize,
}

/// Every path in a group of duplicates (a copy's aliases included) to its place in the group.
#[derive(Debug, Default)]
pub struct Index {
    paths: HashMap<PathBuf, Slot>,
}

impl Index {
    fn build(groups: &[GroupView]) -> Self {
        let mut paths = HashMap::new();
        // Only videos: a card of the library says "in 2 places" for the same bytes, and a photo
        // that merely looks like another is not that.
        for g in groups
            .iter()
            .filter(|g| g.group.kind == DuplicateKind::Video)
        {
            for (rank, c) in g.group.copies.iter().enumerate() {
                let slot = Slot {
                    hash: g.group.hash.clone(),
                    copies: g.group.copies.len(),
                    rank,
                };
                for p in std::iter::once(&c.path).chain(&c.aliases) {
                    paths.insert(p.clone(), slot.clone());
                }
            }
        }
        Index { paths }
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// The place of `path`. Paths are recorded canonical (the real case, no symlinked folder in
    /// between), so a file listed under its folder's other spelling is looked up in its
    /// canonical folder too. `real` caches folders already canonicalized.
    pub fn slot(&self, path: &Path, real: &mut HashMap<PathBuf, PathBuf>) -> Option<&Slot> {
        if let Some(s) = self.paths.get(path) {
            return Some(s);
        }
        // No folder is looked up on disk for an index that holds nothing.
        if self.paths.is_empty() {
            return None;
        }
        let dir = path.parent()?;
        let canonical = real
            .entry(dir.to_path_buf())
            .or_insert_with(|| canonical(dir));
        self.paths.get(&canonical.join(path.file_name()?))
    }
}

struct Inner {
    status: Status,
    groups: Arc<Vec<GroupView>>,
    index: Arc<Index>,
    running: bool,
    dirty: bool,
    finished_at: Option<Instant>,
    /// What the next scan looks at, and what the groups held now were found with.
    want: Want,
    scanned: Option<Want>,
    /// Counts every replacement of `groups`.
    generation: u64,
    /// What the scan that is running now looks at.
    running_want: Option<Want>,
}

impl Inner {
    /// Replaces the groups. A window tells that they changed by `generation`, not by the
    /// pointer: a new `Arc` can be given the address of the one just dropped.
    fn set_groups(&mut self, groups: Vec<GroupView>) {
        self.groups = Arc::new(groups);
        self.generation += 1;
    }
}

/// What the scan tells the windows: `finished` is false for progress and thumbnails. It may be
/// called on any thread.
pub type Notify = Arc<dyn Fn(bool) + Send + Sync>;

pub struct Dupes {
    inner: Mutex<Inner>,
    /// The running scan stops at its next chunk (the app is closing, or a volume is let go of:
    /// see `closing`).
    cancel: AtomicBool,
    /// `cancel` was set for good (the app is closing), not just to let go of a volume.
    closing: AtomicBool,
    /// What each window has open.
    open: Mutex<HashMap<WindowId, OpenTabs>>,
}

/// One window's video tabs.
#[derive(Default)]
struct OpenTabs {
    /// The files open in them, canonical.
    paths: Vec<PathBuf>,
    /// One of them is playing (not paused).
    playing: bool,
}

static GLOBAL: OnceLock<Dupes> = OnceLock::new();

pub fn get() -> &'static Dupes {
    GLOBAL.get_or_init(Dupes::new)
}

impl Dupes {
    fn new() -> Self {
        Dupes {
            inner: Mutex::new(Inner {
                status: Status::Idle,
                groups: Arc::default(),
                index: Arc::default(),
                running: false,
                dirty: false,
                finished_at: None,
                want: Want::VIDEOS,
                scanned: None,
                generation: 0,
                running_want: None,
            }),
            cancel: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            open: Mutex::default(),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let i = self.inner.locked();
        Snapshot {
            status: i.status,
            groups: i.groups.clone(),
            generation: i.generation,
            want: i.want,
        }
    }

    /// Asks for photos to be looked at too, from the next scan on (it stays asked for: what was
    /// learned is cached, so looking again costs little). True when that is new.
    pub fn want_photos(&self) -> bool {
        let mut i = self.inner.locked();
        let new = !i.want.photos;
        i.want.photos = true;
        new
    }

    /// Photos are not wanted any more (the page went back to videos, or "Stop" was pressed): the
    /// next scans leave them out, and a scan that is looking at them stops at its next file.
    /// What it learned stays cached. The wish is cleared first, so the scan that ends by this
    /// does not start again for photos.
    pub fn drop_photos(&self) {
        let mut i = self.inner.locked();
        i.want.photos = false;
        if i.running_want.is_some_and(|w| w.photos) {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Sets how alike two photos must look. True when it changed.
    pub fn set_similarity(&self, similarity: Similarity) -> bool {
        let mut i = self.inner.locked();
        let changed = i.want.similarity != similarity;
        i.want.similarity = similarity;
        changed
    }

    pub fn index(&self) -> Arc<Index> {
        self.inner.locked().index.clone()
    }

    /// The video files open in `window`'s tabs, playing or not, and whether one of them is
    /// playing (then the scan waits).
    pub fn set_open(&self, window: WindowId, paths: &[PathBuf], playing: bool) {
        let real: Vec<PathBuf> = paths.iter().map(|p| canonical(p)).collect();
        let mut open = self.open.locked();
        if real.is_empty() {
            open.remove(&window);
        } else {
            open.insert(
                window,
                OpenTabs {
                    paths: real,
                    playing,
                },
            );
        }
    }

    /// A video is playing in some window: the scan waits.
    pub fn is_paused(&self) -> bool {
        self.open.locked().values().any(|w| w.playing)
    }

    pub fn forget_window(&self, window: WindowId) {
        self.open.locked().remove(&window);
    }

    /// `path` (or the file it names) is open in a tab of some window. Trashing it is refused.
    pub fn is_open(&self, path: &Path) -> bool {
        let real = canonical(path);
        self.open
            .locked()
            .values()
            .flat_map(|w| &w.paths)
            .any(|p| *p == real || vuna_library::same_file(p, &real))
    }

    /// Stops a running scan at the next chunk (the app is closing).
    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::Relaxed);
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// A volume is being ejected: a running scan stops at its next chunk, and goes round again
    /// without the files on it (they are not allowed while the volume is let go of, see
    /// `volumes::auto_scan_allowed`).
    pub fn let_go(&self) {
        let mut i = self.inner.locked();
        if i.running {
            i.dirty = true;
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Whether a visit to the duplicates page should start a scan: the last look is old, or it
    /// was made without what the page now shows (photos, another similarity).
    pub fn stale(&self) -> bool {
        let i = self.inner.locked();
        !i.running
            && (i.finished_at.is_none_or(|t| t.elapsed() > RESCAN_AFTER)
                || i.scanned != Some(i.want))
    }

    /// Starts a scan, or, if one is running, asks it to go round once more when it ends (the
    /// files changed under it). Returns at once.
    pub fn request(&'static self, lib: Arc<Library>, notify: Notify) {
        {
            let mut i = self.inner.locked();
            i.dirty = true;
            if i.running {
                return;
            }
            i.running = true;
        }
        if !crate::spawn::named("vuna-duplicates", move || self.run(&lib, &notify)) {
            self.inner.locked().running = false;
        }
    }

    /// Forgets trashed files at once, so the page and the cards do not wait for a new scan.
    /// A group left with one copy is not a group any more.
    pub fn remove(&self, gone: &[PathBuf]) {
        let mut i = self.inner.locked();
        let mut groups: Vec<GroupView> = Vec::new();
        for g in i.groups.iter() {
            let mut g = g.clone();
            g.group.copies.retain(|c| !gone.contains(&c.path));
            if g.group.copies.len() > 1 {
                groups.push(g);
            }
        }
        groups.sort_by(|a, b| {
            b.group
                .reclaimable()
                .cmp(&a.group.reclaimable())
                .then_with(|| a.group.copies[0].path.cmp(&b.group.copies[0].path))
        });
        i.index = Arc::new(Index::build(&groups));
        i.set_groups(groups);
    }

    /// A file was renamed: the copies that were it follow, so the page does not offer a path
    /// that is gone.
    pub fn renamed(&self, old: &Path, new: &Path) {
        let mut i = self.inner.locked();
        let holds = |g: &GroupView| {
            g.group
                .copies
                .iter()
                .any(|c| c.path == old || c.aliases.iter().any(|a| a == old))
        };
        if !i.groups.iter().any(holds) {
            return;
        }
        let mut groups: Vec<GroupView> = i.groups.iter().cloned().collect();
        for g in &mut groups {
            // The picture made for the old name stays the picture of the file.
            if let Some(thumb) = g.copy_thumbs.remove(old) {
                g.copy_thumbs.insert(new.to_path_buf(), thumb);
            }
            for c in &mut g.group.copies {
                if c.path == old {
                    c.path = new.to_path_buf();
                }
                for a in c.aliases.iter_mut().filter(|a| *a == old) {
                    *a = new.to_path_buf();
                }
            }
        }
        i.index = Arc::new(Index::build(&groups));
        i.set_groups(groups);
    }

    fn run(&'static self, lib: &Library, notify: &Notify) {
        lower_priority();
        loop {
            {
                let mut i = self.inner.locked();
                i.dirty = false;
                i.status = Status::Scanning(Progress {
                    phase: Phase::Listing,
                    done: 0,
                    total: 0,
                });
            }
            notify(false);
            self.scan_once(lib, notify);
            let again = {
                let mut i = self.inner.locked();
                // Stopped to let go of a volume: the flag is lowered, and `dirty` (set by
                // `let_go`) goes round again without it.
                if !self.closing.load(Ordering::Relaxed) {
                    self.cancel.store(false, Ordering::Relaxed);
                }
                // Photos or another similarity were asked for while the scan ran: go round again
                // with them.
                let outdated = i.scanned.is_some_and(|s| s != i.want);
                i.running_want = None;
                if (i.dirty || outdated) && !self.closing.load(Ordering::Relaxed) {
                    true
                } else {
                    i.running = false;
                    // A scan stopped by the user leaves no result to wait for.
                    if matches!(i.status, Status::Scanning(_)) {
                        i.status = Status::Ready;
                    }
                    false
                }
            };
            if !again {
                notify(false);
                break;
            }
        }
    }

    fn scan_once(&self, lib: &Library, notify: &Notify) {
        let want = {
            let mut i = self.inner.locked();
            i.running_want = Some(i.want);
            i.want
        };
        let (candidates, roots) = candidates(lib, &self.cancel, want.photos);
        let gate = NotifyGate::new();
        let progress = |p: Progress| {
            {
                let mut i = self.inner.locked();
                i.status = Status::Scanning(p);
            }
            if gate.due() {
                notify(false);
            }
        };
        let probe = |path: &Path| {
            if crate::folder::is_photo_file(path) {
                return photo_info(path);
            }
            vuna_player::probe(path).map(|p| FileInfo {
                width: p.width,
                height: p.height,
                codec: p.codec,
                duration: p.duration,
            })
        };
        let paused = || self.is_paused();
        let photo_hash = |path: &Path| photo_sig(path);
        let photos = want.photos.then_some(PhotoScan {
            is_photo: &crate::folder::is_photo_file,
            algo: vuna_image::PERCEPTUAL_ALGO,
            hash: &photo_hash,
            similarity: want.similarity,
        });
        let result = lib.find_duplicates(
            &candidates,
            &vuna_library::ScanContext {
                cancel: &self.cancel,
                paused: &paused,
                progress: &progress,
                probe: &probe,
                roots: &roots,
                throttle: vuna_library::Throttle { duty: DUTY },
                photos,
            },
        );
        match result {
            Ok(scan) if !scan.cancelled => {
                let mut i = self.inner.locked();
                let old = i.groups.clone();
                let groups: Vec<GroupView> = scan
                    .groups
                    .into_iter()
                    .map(|group| {
                        let before = old.iter().find(|o| o.group.hash == group.hash);
                        GroupView {
                            thumb: before.and_then(|o| o.thumb.clone()),
                            copy_thumbs: before.map(|o| o.copy_thumbs.clone()).unwrap_or_default(),
                            group,
                        }
                    })
                    .collect();
                i.index = Arc::new(Index::build(&groups));
                i.set_groups(groups);
                i.status = Status::Ready;
                i.finished_at = Some(Instant::now());
                i.scanned = Some(want);
            }
            Ok(_) => return,
            Err(e) => {
                tracing::warn!("duplicate scan: {e}");
                let mut i = self.inner.locked();
                i.status = Status::Ready;
                i.finished_at = Some(Instant::now());
                i.scanned = Some(want);
            }
        }
        // The page and the cards show now; the pictures follow one by one.
        notify(true);
        // Rows of files that are gone (renamed, moved, trashed elsewhere) are not kept.
        if let Err(e) = lib.prune_scan_cache() {
            tracing::debug!("prune_scan_cache: {e}");
        }
        self.make_thumbnails(lib, notify);
    }

    /// One picture per group of videos, made with the thumbnail mpv, and one per copy for groups
    /// of photos, from the photo thumbnail cache (both cached for good). Photos come first: they
    /// are quick, and a page of photos is what the user is waiting for.
    fn make_thumbnails(&self, lib: &Library, notify: &Notify) {
        let gate = NotifyGate::new();
        let mut todo: Vec<String> = Vec::new();
        {
            let i = self.inner.locked();
            let wants = |g: &&GroupView| match g.group.kind {
                DuplicateKind::Photo => g
                    .group
                    .copies
                    .iter()
                    .any(|c| !g.copy_thumbs.contains_key(&c.path)),
                DuplicateKind::Video => g.thumb.is_none(),
            };
            let mut photos: Vec<String> = Vec::new();
            for g in i.groups.iter().filter(wants) {
                match g.group.kind {
                    DuplicateKind::Photo => photos.push(g.group.hash.clone()),
                    DuplicateKind::Video => todo.push(g.group.hash.clone()),
                }
            }
            todo.splice(0..0, photos);
        }
        for hash in todo {
            // Another scan was asked for (other photos, a click on the page): it comes first.
            if self.cancel.load(Ordering::Relaxed) || self.inner.locked().dirty {
                return;
            }
            while self.is_paused() {
                if self.cancel.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            let Some(view) = self
                .inner
                .locked()
                .groups
                .iter()
                .find(|g| g.group.hash == hash)
                .cloned()
            else {
                continue;
            };
            if view.group.kind == DuplicateKind::Photo {
                self.make_photo_thumbnails(&view, notify, &gate);
                continue;
            }
            let (Some(media), Some(best)) = (view.group.media.clone(), view.group.copies.first())
            else {
                continue;
            };
            if crate::volumes::is_released(&best.path) {
                continue;
            }
            let time = crate::thumbs::pick_time(
                lib.thumbnail_time(&media).ok().flatten(),
                best.info.duration,
            );
            let thumb = crate::thumbs::path_for(&media, time)
                .filter(|p| p.is_file())
                .or_else(|| crate::thumbs::ensure(&media, &best.path, time));
            let Some(thumb) = thumb else { continue };
            {
                let mut i = self.inner.locked();
                let mut groups = (*i.groups).clone();
                if let Some(g) = groups.iter_mut().find(|g| g.group.hash == hash) {
                    g.thumb = Some(thumb);
                }
                i.set_groups(groups);
            }
            if gate.due() {
                notify(false);
            }
        }
        notify(false);
    }

    /// The thumbnail of every copy of a group of photos, in the cache the folder pages share.
    fn make_photo_thumbnails(&self, view: &GroupView, notify: &Notify, gate: &NotifyGate) {
        let Some(dir) = crate::photo::thumbs::cache_dir() else {
            return;
        };
        let mut made: Vec<(PathBuf, PathBuf)> = Vec::new();
        for c in &view.group.copies {
            if self.cancel.load(Ordering::Relaxed) {
                return;
            }
            if view.copy_thumbs.contains_key(&c.path) || crate::volumes::is_released(&c.path) {
                continue;
            }
            let mtime = std::time::UNIX_EPOCH + Duration::from_nanos(c.mtime_ns.max(0) as u64);
            let req = crate::photo::thumbs::Request {
                path: c.path.clone(),
                size: c.size,
                mtime,
                edge: crate::photo::thumbs::LONG_EDGE,
                show: false,
            };
            if let Err(e) = crate::photo::thumbs::render(&req, &dir, None) {
                tracing::debug!("duplicate photo thumbnail: {e:?}");
                continue;
            }
            let file = dir.join(crate::photo::thumbs::cache_name_at(
                &c.path,
                c.size,
                mtime,
                crate::photo::thumbs::LONG_EDGE,
            ));
            if !file.is_file() {
                continue;
            }
            made.push((c.path.clone(), file));
        }
        if made.is_empty() {
            return;
        }
        {
            let mut i = self.inner.locked();
            let mut groups = (*i.groups).clone();
            if let Some(g) = groups.iter_mut().find(|g| g.group.hash == view.group.hash) {
                g.copy_thumbs.extend(made);
            }
            i.set_groups(groups);
        }
        if gate.due() {
            notify(false);
        }
    }
}

/// Lets progress reach the screen at most every [`NOTIFY_EVERY`].
struct NotifyGate(std::cell::Cell<Instant>);

impl NotifyGate {
    fn new() -> Self {
        NotifyGate(std::cell::Cell::new(Instant::now()))
    }

    /// True (and the clock restarts) when a notification may go out now.
    fn due(&self) -> bool {
        let ready = self.0.get().elapsed() >= NOTIFY_EVERY;
        if ready {
            self.0.set(Instant::now());
        }
        ready
    }
}

/// The scan is background work: the lowest priority the OS has for a thread.
fn lower_priority() {
    use thread_priority::{ThreadPriority, set_current_thread_priority};
    if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
        tracing::debug!("duplicate scan keeps normal priority: {e:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Which files to look at.

/// The perceptual hash of a photo, or `None` when it cannot be decoded.
fn photo_sig(path: &Path) -> Option<PhotoSig> {
    let h = vuna_image::perceptual_hash(path, None).ok()?;
    Some(PhotoSig {
        bits: h.bits,
        aspect: h.aspect,
        contrast: h.contrast,
    })
}

/// What the page shows of a photo: its size once upright, and its format in the codec's place.
fn photo_info(path: &Path) -> Option<FileInfo> {
    let info = vuna_image::read_info(path).ok()?;
    let (w, h) = info.display_size();
    Some(FileInfo {
        width: (w > 0).then_some(w),
        height: (h > 0).then_some(h),
        codec: Some(text::format_label(info.format).to_owned()),
        duration: None,
    })
}

/// The photos directly inside `dir`.
fn photos_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| crate::folder::is_photo_file(p))
        .collect()
}

/// The files to compare and the registered folders they may sit in (canonical). Only what vuna
/// already knows: the library's paths, the sidebar folders and the folders videos were opened
/// from. Blocking: stats and lists directories.
fn candidates(lib: &Library, cancel: &AtomicBool, photos: bool) -> (Vec<PathBuf>, Vec<PathBuf>) {
    // Which volumes are removable must be known before anything is read (D-084).
    crate::volumes::wait_ready(crate::volumes::READY_WAIT);
    let saved: Vec<PathBuf> = lib
        .saved_folders()
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.path)
        .collect();
    let roots: Vec<PathBuf> = saved.iter().map(|p| canonical(p)).collect();
    // Only folders the user registered may be read on a removable volume, however a path is
    // spelled (as saved or canonical).
    let opted: Vec<PathBuf> = saved.iter().chain(&roots).cloned().collect();
    let allowed = |p: &Path| crate::volumes::auto_scan_allowed(p, &opted);
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf, out: &mut Vec<PathBuf>| {
        if allowed(&p)
            && (is_video_file(&p) || (photos && crate::folder::is_photo_file(&p)))
            && !vuna_core::cloud::is_placeholder(&p)
            && seen.insert(p.clone())
        {
            out.push(p);
        }
    };
    for p in lib.known_paths().unwrap_or_default() {
        add(p, &mut out);
    }
    // A sidebar folder inside another one is walked once.
    let kept = outermost(roots, |r| r);
    for root in &kept {
        for p in walk(root, cancel, photos) {
            add(p, &mut out);
        }
    }
    for f in lib.recent_folders(RECENT_FOLDERS).unwrap_or_default() {
        // Judged before canonicalizing, which would already touch the volume.
        if !allowed(&f.path) {
            continue;
        }
        let dir = canonical(&f.path);
        if !allowed(&dir) {
            continue;
        }
        for p in crate::folder::videos_in(&dir) {
            add(p, &mut out);
        }
        if photos {
            for p in photos_in(&dir) {
                add(p, &mut out);
            }
        }
    }
    (out, kept)
}

/// Video files (and photos, when asked) under `root`, breadth first. Hidden folders and symlinked folders are not
/// entered; folders that cannot be read are skipped silently (requirement L8). A symlink to a
/// file is listed, so the finder can tell that it names a file it already has.
fn walk(root: &Path, cancel: &AtomicBool, photos: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut looked = 0usize;
    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // A volume being ejected is let alone, saved folder or not.
        if crate::volumes::is_released(&dir) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            looked += 1;
            if looked > MAX_ENTRIES {
                tracing::info!("duplicate scan stopped listing early after {looked} entries");
                return out;
            }
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    queue.push_back((entry.path(), depth + 1));
                }
            } else if (kind.is_file() || kind.is_symlink())
                && (is_video_file(&entry.path())
                    || (photos && crate::folder::is_photo_file(&entry.path())))
            {
                out.push(entry.path());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// What the lists show.

/// Fills in how many places hold each file, from what the scan found (D-069). A file the scan
/// knows nothing about keeps 0.
pub fn annotate<'a>(entries: impl Iterator<Item = &'a mut crate::home::VideoEntry>) {
    let index = get().index();
    if index.is_empty() {
        return;
    }
    let mut real = HashMap::new();
    for e in entries.filter(|e| e.kind == crate::photo::EntryKind::Video) {
        e.copies = index.slot(&e.path, &mut real).map_or(0, |s| s.copies);
    }
}

/// A folder page lists identical files once: among the entries that are copies of one file, only
/// the best placed (the one proposed to keep, or the highest ranked in this folder) stays, at its
/// own place in the order. Its card says how many places there are.
pub fn collapse(entries: Vec<crate::home::VideoEntry>) -> Vec<crate::home::VideoEntry> {
    let index = get().index();
    if index.is_empty() {
        return entries;
    }
    let mut real = HashMap::new();
    // For each group, the position of its best entry in this list.
    let mut best: HashMap<String, (usize, usize)> = HashMap::new();
    let slots: Vec<Option<Slot>> = entries
        .iter()
        .map(|e| {
            // Photos are not part of the scan (D-112): they are never collapsed.
            (e.kind == crate::photo::EntryKind::Video)
                .then(|| index.slot(&e.path, &mut real).cloned())
                .flatten()
        })
        .collect();
    for (pos, slot) in slots.iter().enumerate() {
        if let Some(s) = slot {
            let entry = best.entry(s.hash.clone()).or_insert((s.rank, pos));
            if s.rank < entry.0 {
                *entry = (s.rank, pos);
            }
        }
    }
    entries
        .into_iter()
        .zip(slots)
        .enumerate()
        .filter(|(pos, (_, slot))| slot.as_ref().is_none_or(|s| best[&s.hash].1 == *pos))
        .map(|(_, (e, _))| e)
        .collect()
}

/// How many places hold `path`'s file, 0 when the scan knows of no duplicate.
pub fn copies_of(path: &Path) -> usize {
    get()
        .index()
        .slot(path, &mut HashMap::new())
        .map_or(0, |s| s.copies)
}

/// The paths of every copy of the file at `path`, best first (its own aliases are not listed).
pub fn locations(path: &Path) -> Vec<PathBuf> {
    let index = get().index();
    let Some(slot) = index.slot(path, &mut HashMap::new()) else {
        return Vec::new();
    };
    let hash = slot.hash.clone();
    get()
        .snapshot()
        .groups
        .iter()
        .find(|g| g.group.hash == hash)
        .map(|g| g.group.copies.iter().map(|c| c.path.clone()).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// The OS trash.

/// Sends a file to the OS trash, from where the user can put it back. It never deletes for good:
/// if the trash cannot take the file, that is an error and the file stays where it is.
pub struct TrashCan;

impl vuna_library::Trasher for TrashCan {
    fn send_to_trash(&self, path: &Path) -> Result<(), String> {
        // Taking the volume out takes the trash with it, or the OS has none there (D-082).
        if crate::volumes::is_removable_path(path) {
            return Err("files on a removable volume are not moved to the trash".to_owned());
        }
        recyclable(path)?;
        #[cfg(target_os = "macos")]
        let mut context = trash::TrashContext::default();
        #[cfg(not(target_os = "macos"))]
        let context = trash::TrashContext::default();
        // The Finder route asks for permission to control Finder and plays its sound;
        // NSFileManager does neither. (The file cannot then be put back from the Finder, but
        // it is in the Trash and can be dragged out.)
        #[cfg(target_os = "macos")]
        {
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            context.set_delete_method(DeleteMethod::NsFileManager);
        }
        context.delete(path).map_err(|e| e.to_string())
    }
}

/// Whether the OS trash can give a file back to the program that put it there (not the Finder's
/// Trash: there the file can only be dragged out by hand).
pub const CAN_PUT_BACK: bool = cfg!(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
));

/// Puts the files that were moved to the trash since `since` (seconds since the epoch) back where
/// they were. Returns the files that are back and how many could not be: not in the trash any
/// more, or something new has taken the old name. A file that is not back is left in the trash.
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
pub fn put_back(paths: &[PathBuf], since: i64) -> (Vec<PathBuf>, usize) {
    let items = match trash::os_limited::list() {
        Ok(items) => items,
        Err(e) => {
            tracing::warn!("trash list: {e}");
            return (Vec::new(), paths.len());
        }
    };
    let mut chosen: Vec<(PathBuf, trash::TrashItem)> = Vec::new();
    for path in paths {
        // The newest copy of that name from that folder (older ones are other files).
        let best = items
            .iter()
            .filter(|item| item.time_deleted >= since && same_file(&item.original_path(), path))
            .max_by_key(|item| item.time_deleted);
        if let Some(item) = best {
            chosen.push((path.clone(), item.clone()));
        }
    }
    let mut back = Vec::new();
    let mut failed = paths.len() - chosen.len();
    for (path, item) in chosen {
        // One at a time: a name that is taken again must not stop the others.
        if path.exists() {
            failed += 1;
            continue;
        }
        match trash::os_limited::restore_all([item]) {
            Ok(()) => back.push(path),
            Err(e) => {
                tracing::warn!("restore {}: {e}", path.display());
                failed += 1;
            }
        }
    }
    (back, failed)
}

#[cfg(not(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
)))]
pub fn put_back(paths: &[PathBuf], _since: i64) -> (Vec<PathBuf>, usize) {
    (Vec::new(), paths.len())
}

/// The same path, as the OS spells it (Windows ignores case in file names).
#[cfg(any(
    target_os = "windows",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
fn same_file(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// Refuses a file the OS trash could not hold. On Windows the recycle bin only exists on fixed
/// local disks: for a network share or a removable drive the shell would delete the file for good
/// (`FOF_NO_UI` keeps it from asking, and `FOF_WANTNUKEWARNING` only partly brings the prompt
/// back), which this app never does. Elsewhere the trash crate moves the file into a trash folder
/// (or copies it there first, and only then removes the original) or fails.
#[cfg(windows)]
fn recyclable(path: &Path) -> Result<(), String> {
    use std::path::{Component, Prefix};
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    const DRIVE_FIXED: u32 = 3;
    let refuse = || "only files on a local disk can go to the recycle bin".to_owned();
    let real = dunce::canonicalize(path).map_err(|e| e.to_string())?;
    let Some(Component::Prefix(prefix)) = real.components().next() else {
        return Err(refuse());
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(refuse());
    };
    let root: Vec<u16> = format!("{}:\\", char::from(letter))
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `root` is a NUL-terminated wide string that outlives the call.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    if kind == DRIVE_FIXED {
        Ok(())
    } else {
        Err(refuse())
    }
}

#[cfg(not(windows))]
fn recyclable(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests;
