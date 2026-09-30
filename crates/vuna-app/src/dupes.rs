//! Duplicate files in the app (D-069): which files are looked at, the low priority background
//! scan and its state, the lookup the cards use to show "in 2 places", the text for the
//! duplicates page, and the OS trash.
//!
//! One scan runs for the whole app, however many windows are open. It only looks at files vuna
//! already knows: paths in the library, the folders in the sidebar (all the way down) and the
//! folders videos were opened from (their own files). Everything it learns is cached in the
//! library, so a second scan of an unchanged tree only lists it.

use crate::VIDEO_EXTENSIONS;
use crate::app::has_extension;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use vuna_core::WindowId;
use vuna_library::{DuplicateGroup, FileCopy, FileInfo, Library, Phase, Progress};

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
    pub thumb: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub status: Status,
    /// Largest reclaimable size first. A new `Arc` whenever the groups or their pictures
    /// change, so a window can tell by the pointer whether to rebuild its lists.
    pub groups: Arc<Vec<GroupView>>,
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
        for g in groups {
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
        let dir = path.parent()?;
        let canonical = real
            .entry(dir.to_path_buf())
            .or_insert_with(|| dunce::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf()));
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
}

/// What the scan tells the windows: `finished` is false for progress and thumbnails. It may be
/// called on any thread.
pub type Notify = Arc<dyn Fn(bool) + Send + Sync>;

pub struct Dupes {
    inner: Mutex<Inner>,
    cancel: AtomicBool,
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

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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
            }),
            cancel: AtomicBool::new(false),
            open: Mutex::default(),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let i = lock(&self.inner);
        Snapshot {
            status: i.status,
            groups: i.groups.clone(),
        }
    }

    pub fn index(&self) -> Arc<Index> {
        lock(&self.inner).index.clone()
    }

    /// The video files open in `window`'s tabs, playing or not, and whether one of them is
    /// playing (then the scan waits).
    pub fn set_open(&self, window: WindowId, paths: &[PathBuf], playing: bool) {
        let real: Vec<PathBuf> = paths
            .iter()
            .map(|p| dunce::canonicalize(p).unwrap_or_else(|_| p.clone()))
            .collect();
        let mut open = lock(&self.open);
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
        lock(&self.open).values().any(|w| w.playing)
    }

    pub fn forget_window(&self, window: WindowId) {
        lock(&self.open).remove(&window);
    }

    /// `path` (or the file it names) is open in a tab of some window. Trashing it is refused.
    pub fn is_open(&self, path: &Path) -> bool {
        let real = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        lock(&self.open)
            .values()
            .flat_map(|w| &w.paths)
            .any(|p| *p == real || vuna_library::same_file(p, &real))
    }

    /// Stops a running scan at the next chunk (the app is closing).
    pub fn shutdown(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Whether a visit to the duplicates page should start a scan.
    pub fn stale(&self) -> bool {
        let i = lock(&self.inner);
        !i.running && i.finished_at.is_none_or(|t| t.elapsed() > RESCAN_AFTER)
    }

    /// Starts a scan, or, if one is running, asks it to go round once more when it ends (the
    /// files changed under it). Returns at once.
    pub fn request(&'static self, lib: Arc<Library>, notify: Notify) {
        {
            let mut i = lock(&self.inner);
            i.dirty = true;
            if i.running {
                return;
            }
            i.running = true;
        }
        let spawned = std::thread::Builder::new()
            .name("vuna-duplicates".into())
            .spawn(move || self.run(&lib, &notify));
        if let Err(e) = spawned {
            tracing::warn!("duplicate scan not started: {e}");
            lock(&self.inner).running = false;
        }
    }

    /// Forgets trashed files at once, so the page and the cards do not wait for a new scan.
    /// A group left with one copy is not a group any more.
    pub fn remove(&self, gone: &[PathBuf]) {
        let mut i = lock(&self.inner);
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
        i.groups = Arc::new(groups);
    }

    fn run(&'static self, lib: &Library, notify: &Notify) {
        lower_priority();
        loop {
            {
                let mut i = lock(&self.inner);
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
                let mut i = lock(&self.inner);
                if i.dirty && !self.cancel.load(Ordering::Relaxed) {
                    true
                } else {
                    i.running = false;
                    false
                }
            };
            if !again {
                break;
            }
        }
    }

    fn scan_once(&self, lib: &Library, notify: &Notify) {
        let (candidates, roots) = candidates(lib, &self.cancel);
        let last = std::cell::Cell::new(Instant::now());
        let progress = |p: Progress| {
            {
                let mut i = lock(&self.inner);
                i.status = Status::Scanning(p);
            }
            if last.get().elapsed() >= NOTIFY_EVERY {
                last.set(Instant::now());
                notify(false);
            }
        };
        let probe = |path: &Path| {
            vuna_player::probe(path).map(|p| FileInfo {
                width: p.width,
                height: p.height,
                codec: p.codec,
                duration: p.duration,
            })
        };
        let paused = || self.is_paused();
        let result = lib.find_duplicates(
            &candidates,
            &vuna_library::ScanContext {
                cancel: &self.cancel,
                paused: &paused,
                progress: &progress,
                probe: &probe,
                roots: &roots,
                throttle: vuna_library::Throttle { duty: DUTY },
            },
        );
        match result {
            Ok(scan) if !scan.cancelled => {
                let mut i = lock(&self.inner);
                let old = i.groups.clone();
                let groups: Vec<GroupView> = scan
                    .groups
                    .into_iter()
                    .map(|group| GroupView {
                        thumb: old
                            .iter()
                            .find(|o| o.group.hash == group.hash)
                            .and_then(|o| o.thumb.clone()),
                        group,
                    })
                    .collect();
                i.index = Arc::new(Index::build(&groups));
                i.groups = Arc::new(groups);
                i.status = Status::Ready;
                i.finished_at = Some(Instant::now());
            }
            Ok(_) => return,
            Err(e) => {
                tracing::warn!("duplicate scan: {e}");
                let mut i = lock(&self.inner);
                i.status = Status::Ready;
                i.finished_at = Some(Instant::now());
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

    /// One picture per group, made with the thumbnail mpv (cached for good).
    fn make_thumbnails(&self, lib: &Library, notify: &Notify) {
        let mut last = Instant::now();
        let todo: Vec<String> = lock(&self.inner)
            .groups
            .iter()
            .filter(|g| g.thumb.is_none())
            .map(|g| g.group.hash.clone())
            .collect();
        for hash in todo {
            if self.cancel.load(Ordering::Relaxed) {
                return;
            }
            while self.is_paused() {
                if self.cancel.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            let Some(view) = lock(&self.inner)
                .groups
                .iter()
                .find(|g| g.group.hash == hash)
                .cloned()
            else {
                continue;
            };
            let (Some(media), Some(best)) = (view.group.media.clone(), view.group.copies.first())
            else {
                continue;
            };
            let time = crate::thumbs::pick_time(
                lib.thumbnail_time(&media).ok().flatten(),
                best.info.duration,
            );
            let thumb = crate::thumbs::path_for(&media, time)
                .filter(|p| p.is_file())
                .or_else(|| crate::thumbs::ensure(&media, &best.path, time));
            let Some(thumb) = thumb else { continue };
            {
                let mut i = lock(&self.inner);
                let mut groups = (*i.groups).clone();
                if let Some(g) = groups.iter_mut().find(|g| g.group.hash == hash) {
                    g.thumb = Some(thumb);
                }
                i.groups = Arc::new(groups);
            }
            if last.elapsed() >= NOTIFY_EVERY {
                last = Instant::now();
                notify(false);
            }
        }
        notify(false);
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

fn is_video(path: &Path) -> bool {
    has_extension(path, VIDEO_EXTENSIONS)
}

/// The files to compare and the registered folders they may sit in (canonical). Only what vuna
/// already knows: the library's paths, the sidebar folders and the folders videos were opened
/// from. Blocking: stats and lists directories.
fn candidates(lib: &Library, cancel: &AtomicBool) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf, out: &mut Vec<PathBuf>| {
        if is_video(&p) && seen.insert(p.clone()) {
            out.push(p);
        }
    };
    for p in lib.known_paths().unwrap_or_default() {
        add(p, &mut out);
    }
    let mut roots: Vec<PathBuf> = lib
        .saved_folders()
        .unwrap_or_default()
        .into_iter()
        .map(|f| dunce::canonicalize(&f.path).unwrap_or(f.path))
        .collect();
    // A sidebar folder inside another one is walked once.
    roots.sort_by_key(|r| r.components().count());
    let mut kept: Vec<PathBuf> = Vec::new();
    for r in roots {
        if !kept.iter().any(|k| r.starts_with(k)) {
            kept.push(r);
        }
    }
    for root in &kept {
        for p in walk(root, cancel) {
            add(p, &mut out);
        }
    }
    for f in lib.recent_folders(RECENT_FOLDERS).unwrap_or_default() {
        let dir = dunce::canonicalize(&f.path).unwrap_or(f.path);
        for p in crate::folder::videos_in(&dir) {
            add(p, &mut out);
        }
    }
    (out, kept)
}

/// Video files under `root`, breadth first. Hidden folders and symlinked folders are not
/// entered; folders that cannot be read are skipped silently (requirement L8). A symlink to a
/// file is listed, so the finder can tell that it names a file it already has.
fn walk(root: &Path, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut looked = 0usize;
    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    while let Some((dir, depth)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            break;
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
            } else if (kind.is_file() || kind.is_symlink()) && is_video(&entry.path()) {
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
    for e in entries {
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
        .map(|e| index.slot(&e.path, &mut real).cloned())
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
        recyclable(path)?;
        #[allow(unused_mut)]
        let mut context = trash::TrashContext::default();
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

// ---------------------------------------------------------------------------------------------
// Text for the page.

/// "1.2 GB", "340 MB", "12 KB", "10 B" (powers of 1000, as macOS and most Linux file managers
/// count).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// "8.5 Mbps" from bits per second.
pub fn format_bitrate(bits: u64) -> String {
    let mbps = bits as f64 / 1_000_000.0;
    if mbps >= 10.0 {
        format!("{mbps:.0} Mbps")
    } else if mbps >= 1.0 {
        format!("{mbps:.1} Mbps")
    } else {
        format!("{:.0} kbps", bits as f64 / 1000.0)
    }
}

/// mpv's codec names as people write them.
pub fn codec_name(codec: &str) -> String {
    match codec {
        "h264" => "H.264".into(),
        "hevc" => "HEVC".into(),
        "av1" => "AV1".into(),
        "vp9" => "VP9".into(),
        "vp8" => "VP8".into(),
        "mpeg4" => "MPEG-4".into(),
        "mpeg2video" => "MPEG-2".into(),
        "wmv3" | "vc1" => "VC-1".into(),
        other => other.to_uppercase(),
    }
}

/// The facts of a copy on one line, joined by middle dots: size, picture, bitrate, codec, date.
/// What is unknown is left out.
pub fn describe(copy: &FileCopy) -> String {
    let mut parts = vec![format_size(copy.size)];
    if let (Some(w), Some(h)) = (copy.info.width, copy.info.height) {
        parts.push(format!("{w}×{h}"));
    }
    if let Some(b) = copy.bitrate() {
        parts.push(format_bitrate(b));
    }
    if let Some(c) = &copy.info.codec {
        parts.push(codec_name(c));
    }
    if let Some(day) = modified_day(copy.mtime_ns) {
        parts.push(day);
    }
    parts.join(" · ")
}

/// The modification day in the local time zone, `2026-09-28`.
pub fn modified_day(mtime_ns: i64) -> Option<String> {
    let secs = mtime_ns.div_euclid(1_000_000_000);
    let t = chrono::DateTime::from_timestamp(secs, 0)?;
    Some(
        t.with_timezone(&chrono::Local)
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// The folder of `path` for a list, shortened to about `max` characters. Inside a folder of the
/// sidebar (`roots`) it starts at that folder's name, as the sidebar names it; the home folder is
/// `~`; a long path keeps its first folder and its last two with an ellipsis between.
pub fn short_folder(path: &Path, roots: &[PathBuf], home: Option<&Path>, max: usize) -> String {
    let dir = path.parent().unwrap_or(path);
    let in_root = roots
        .iter()
        .filter(|r| dir.starts_with(r))
        .max_by_key(|r| r.components().count())
        .and_then(|root| {
            let name = root.file_name()?.to_string_lossy().into_owned();
            let rest = dir.strip_prefix(root).ok()?;
            Some(if rest.as_os_str().is_empty() {
                name
            } else {
                format!("{name}{}{}", std::path::MAIN_SEPARATOR, rest.display())
            })
        });
    let shown = in_root.unwrap_or_else(|| match home.and_then(|h| dir.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => dir.display().to_string(),
    });
    if shown.chars().count() <= max {
        return shown;
    }
    let sep = std::path::MAIN_SEPARATOR;
    let lead = if shown.starts_with(['/', '\\']) {
        sep.to_string()
    } else {
        String::new()
    };
    let parts: Vec<&str> = shown.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if parts.len() <= 3 {
        return shown;
    }
    let tail = &parts[parts.len() - 2..];
    let mut out = format!(
        "{lead}{}{sep}…{sep}{}",
        parts[0],
        tail.join(&sep.to_string())
    );
    if out.chars().count() > max && parts.len() > 3 {
        out = format!("…{sep}{}", tail.join(&sep.to_string()));
    }
    out
}

#[cfg(test)]
mod tests;
