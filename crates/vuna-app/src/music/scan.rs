//! The scan that fills the library's `audio_scan` table from the sidebar folders (D-083).
//!
//! It runs on its own thread at the lowest priority, a little after start-up and again when a
//! folder is added to the sidebar. It walks the saved folders (hidden and system folders left
//! out, as the folder pages do), and reads the tags of each audio file the library has no
//! valid row for: one whose size or modification time changed, or a new one. Each file is also
//! fingerprinted (`v1`, at most 3 MiB read), so a song keeps its cover and position when it
//! moves, and its embedded cover is copied to the cache ([`super::covers`]). Rows are written
//! in batches; the library lock is never held while a file is read. Removable volumes are read
//! only under a saved folder (D-084), and a playing video has the machine to itself.
//!
//! A file whose tags cannot be read still gets a row (its name stands for its title), so it is
//! not read again on every pass; it is read again when it changes. So does a file whose reading
//! panicked (a damaged file can make the tag reader give up that way).
//!
//! A pass first drops the rows of songs under no saved folder (a folder taken out of the
//! sidebar), then walks, then drops the rows of files that are gone ([`Library::prune_audio_scans`]
//! says when a missing file counts as gone), and last deletes the cached covers no row names.
//! The walk pauses a little after each folder and each file it reads, and waits while a video
//! plays. Files and folders whose names are not UTF-8 are left out (the library keeps paths as
//! text).
//!
//! Between passes, the same thread reads what the file watcher saw change in the sidebar
//! folders ([`super::live`]), with the same reading code; a pass that is asked for goes first.

use crate::folder::{MediaKind, canonical, file_name, media_tree::is_system_folder, outermost};
use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use vuna_audio::AudioTags;
use vuna_library::{AudioEntry, AudioMeta, Library};

/// Rows written in one transaction.
const BATCH: usize = 100;
/// How deep below a saved folder the walk goes.
const MAX_DEPTH: usize = 24;
/// Directory entries looked at below one saved folder in one pass, at most: a pass over a whole
/// disk ends, and a huge folder does not keep the walk from the next one.
const MAX_ENTRIES: usize = 500_000;
/// The wait after each folder listed, and after each file read (`VUNA_MUSIC_PAUSE_MS` sets
/// both).
const DIR_PAUSE: Duration = Duration::from_millis(2);
const FILE_PAUSE: Duration = Duration::from_millis(5);
/// The prune waits [`DIR_PAUSE`] after this many files looked at.
const PRUNE_STATS_PER_PAUSE: usize = 32;
/// The longest sleep while the watcher's paths are not due yet: a pass asked for meanwhile
/// starts after this at most.
const LIVE_NAP: Duration = Duration::from_millis(500);

static RUNNING: AtomicBool = AtomicBool::new(false);
static AGAIN: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Grows each time a pass wrote rows: a page that lists songs reads it to know when to ask the
/// library again.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Rows changed what a page lists (listening moved songs between music and spoken audio).
pub fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Clears its flag if the thread that holds it unwinds; a thread that ends normally hands the
/// flag over itself (it may belong to the next thread by then).
struct ClearOnPanic(&'static AtomicBool);

impl Drop for ClearOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(false, Ordering::SeqCst);
        }
    }
}

/// Starts a pass over the saved folders, or asks the running one to go round once more when it
/// is done. Returns at once.
pub fn request(lib: Arc<Library>) {
    AGAIN.store(true, Ordering::SeqCst);
    wake(lib);
}

/// Starts the scan's thread if it is not running, for the paths the file watcher noted
/// ([`super::live`]); a running one takes them when it is done. Returns at once.
pub fn wake(lib: Arc<Library>) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = crate::spawn::named("vuna-music-scan", move || {
        let _running = ClearOnPanic(&RUNNING);
        use thread_priority::{ThreadPriority, set_current_thread_priority};
        if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
            tracing::debug!("the music scan keeps its priority: {e:?}");
        }
        loop {
            loop {
                if AGAIN.swap(false, Ordering::SeqCst) {
                    if crate::crashlog::caught(AssertUnwindSafe(|| run_pass(&lib))).is_err() {
                        tracing::warn!("a music scan pass panicked; the next request starts again");
                    }
                    continue;
                }
                match super::live::next(std::time::Instant::now()) {
                    super::live::Next::Idle => break,
                    // Until the watcher's paths are due (a pass asked for meanwhile goes first).
                    super::live::Next::Wait(wait) => std::thread::sleep(wait.min(LIVE_NAP)),
                    super::live::Next::Run(super::live::Taken::Everything) => {
                        AGAIN.store(true, Ordering::SeqCst);
                    }
                    super::live::Next::Run(super::live::Taken::Paths(paths)) => {
                        let ran = crate::crashlog::caught(AssertUnwindSafe(|| {
                            super::live::run(&lib, paths)
                        }));
                        if ran.is_err() {
                            tracing::warn!("reading the watched changes into the music panicked");
                        }
                    }
                }
            }
            RUNNING.store(false, Ordering::SeqCst);
            // A request (or a path) that came between the last check and the store above found
            // the flag still set and left: take it here.
            let more = AGAIN.load(Ordering::SeqCst) || super::live::has_pending();
            if !more || RUNNING.swap(true, Ordering::SeqCst) {
                break;
            }
        }
    });
    if !started {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// One pass over the saved folders, with the rows of songs no longer in them dropped before and
/// those of files that are gone after.
fn run_pass(lib: &Library) {
    // Which volumes are removable must be known before anything is read (D-084).
    crate::volumes::wait_ready(crate::volumes::READY_WAIT);
    // Unknown is not "none": every row would go.
    let saved: Vec<PathBuf> = match lib.saved_folders() {
        Ok(folders) => folders.into_iter().map(|f| f.path).collect(),
        Err(e) => {
            tracing::warn!("music scan: saved folders: {e}");
            return;
        }
    };
    let roots: Vec<PathBuf> = saved.iter().map(|p| canonical(p)).collect();
    let opted: Vec<PathBuf> = saved.iter().chain(&roots).cloned().collect();
    let roots = outermost(roots, |r| r);
    let started = std::time::Instant::now();
    let opts = Options::app();
    // The songs of a folder taken out of the sidebar go, its drive plugged in or not.
    let dropped = match outside_roots(&saved) {
        Some(keep) => lib.drop_audio_scans_outside(&keep).unwrap_or_else(|e| {
            tracing::warn!("drop_audio_scans_outside: {e}");
            0
        }),
        None => {
            tracing::debug!("a saved folder is not there: no rows dropped as outside them");
            0
        }
    };
    let stats = scan_roots(
        lib,
        &roots,
        |p| crate::volumes::auto_scan_allowed(p, &opted),
        super::covers::dir().as_deref(),
        &opts,
    );
    // Then the files whose tags leave open whether they are music or speech are listened to.
    let heard = super::listen::listen_pass(
        lib,
        |p| crate::volumes::auto_scan_allowed(p, &opted),
        super::listen::scratch_dir().as_deref(),
        &opts,
    );
    // Rows go only for folders that are there now: an unplugged drive's songs are kept.
    let mut looked = 0usize;
    let pruned = lib
        .prune_audio_scans(
            &roots,
            || {
                looked += 1;
                if looked.is_multiple_of(PRUNE_STATS_PER_PAUSE) {
                    opts.pause(opts.dir_pause);
                } else {
                    wait_while_playing();
                }
            },
            |r| !crate::volumes::is_released(r) && r.is_dir(),
        )
        .unwrap_or_else(|e| {
            tracing::warn!("prune_audio_scans: {e}");
            0
        });
    if dropped + pruned > 0 {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    // Last, the covers no row names (a file that changed, or went).
    let covers = match (super::covers::dir(), lib.audio_scan_media()) {
        (Some(dir), Ok(keep)) => super::covers::prune_in(&dir, &keep, super::covers::PRUNE_GRACE),
        (_, Err(e)) => {
            tracing::warn!("audio_scan_media: {e}");
            0
        }
        (None, _) => 0,
    };
    // And the small pictures of the folder pages' song cards that no cover shown now needs.
    let cards = match crate::png_cache::dir("audio-cards") {
        Some(dir) if dir.is_dir() => {
            let shown = super::cards::shown_covers(lib, super::covers::dir().as_deref(), || {
                wait_while_playing();
            });
            super::cards::prune_in(&dir, &shown, super::covers::PRUNE_GRACE)
        }
        _ => 0,
    };
    // The play page's chapter frames of media the library no longer knows a path for.
    let chapter_frames = match (
        crate::png_cache::dir(crate::chapter_thumbs::PLAY_PAGE_CACHE_DIR),
        lib.media_with_paths(),
    ) {
        (Some(dir), Ok(keep)) if dir.is_dir() => {
            crate::chapter_thumbs::prune_in(&dir, &keep, crate::chapter_thumbs::PRUNE_GRACE)
        }
        (_, Err(e)) => {
            tracing::warn!("media_with_paths: {e}");
            0
        }
        _ => 0,
    };
    tracing::info!(
        files = stats.files,
        read = stats.read,
        dropped,
        pruned,
        covers,
        cards,
        chapter_frames,
        by_tags = heard.by_tags,
        music = heard.music,
        speech = heard.speech,
        unknown = heard.unknown,
        flipped = heard.flipped,
        ms = started.elapsed().as_millis() as u64,
        "music scan"
    );
}

/// The folders whose songs stay, as saved and as resolved, for
/// [`Library::drop_audio_scans_outside`]; `None` when one of them is not there now. A saved
/// folder that is a link to an unplugged drive cannot be resolved, and its songs (stored under
/// the resolved path) would look as if they lay outside every saved folder. A folder removed
/// from the sidebar meanwhile has its songs dropped on the first pass with every folder there.
fn outside_roots(saved: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let mut keep = Vec::with_capacity(saved.len() * 2);
    for p in saved {
        if !p.is_dir() {
            return None;
        }
        keep.push(p.clone());
        keep.push(canonical(p));
    }
    Some(keep)
}

/// While a video plays, it has the machine to itself (the duplicate scan waits the same way).
fn wait_while_playing() {
    while crate::dupes::get().is_paused() {
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// How a pass goes about it.
pub struct Options {
    /// The wait after each folder listed.
    pub dir_pause: Duration,
    /// The wait after each file read.
    pub file_pause: Duration,
    /// Directory entries looked at below one root, at most.
    pub max_entries: usize,
    /// What reads the tags of a file.
    pub read_tags: fn(&Path) -> vuna_audio::Result<AudioTags>,
}

impl Options {
    /// The app's: polite pauses, the full budget, `vuna_audio`'s tag reader.
    pub fn app() -> Options {
        let set = std::env::var("VUNA_MUSIC_PAUSE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(Duration::from_millis);
        Options {
            dir_pause: set.unwrap_or(DIR_PAUSE),
            file_pause: set.unwrap_or(FILE_PAUSE),
            max_entries: MAX_ENTRIES,
            read_tags: vuna_audio::tags::read,
        }
    }

    /// Waits while a video plays, then `wait`.
    pub(super) fn pause(&self, wait: Duration) {
        wait_while_playing();
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}

/// What a pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Audio files found.
    pub files: usize,
    /// Of those, read (they had no valid row).
    pub read: usize,
}

/// An audio file as the walk saw it.
struct Found {
    path: PathBuf,
    size: u64,
    mtime_ns: i64,
}

/// The rows not written yet. They are written every [`BATCH`] rows, and when it is dropped,
/// even by a panic.
struct Batch<'a> {
    lib: &'a Library,
    rows: Vec<AudioEntry>,
}

impl Batch<'_> {
    fn push(&mut self, entry: AudioEntry) {
        self.rows.push(entry);
        if self.rows.len() >= BATCH {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        match self.lib.upsert_audio_scans(&self.rows) {
            Ok(()) => {
                GENERATION.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => tracing::warn!("upsert_audio_scans: {e}"),
        }
        self.rows.clear();
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Walks `roots` and writes a row for every audio file that has none valid. `allowed` says
/// whether a path may be read; `covers` is the cover cache (none: covers are not kept).
/// Blocking: a worker thread.
pub fn scan_roots(
    lib: &Library,
    roots: &[PathBuf],
    allowed: impl Fn(&Path) -> bool,
    covers: Option<&Path>,
    opts: &Options,
) -> Stats {
    let mut stats = Stats::default();
    let mut batch = Batch {
        lib,
        rows: Vec::with_capacity(BATCH),
    };
    'roots: for root in roots {
        // Each saved folder has a budget of its own.
        let mut looked = 0usize;
        let mut queue = VecDeque::from([(root.clone(), 0usize)]);
        while let Some((dir, depth)) = queue.pop_front() {
            // A volume being ejected is let alone, saved folder or not.
            if crate::volumes::is_released(&dir) || !allowed(&dir) {
                continue;
            }
            let entries = {
                // An eject waits for this listing to end.
                let _reading = crate::volumes::read_guard(&dir);
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                entries.filter_map(|e| e.ok()).collect::<Vec<_>>()
            };
            opts.pause(opts.dir_pause);
            let mut found: Vec<Found> = Vec::new();
            for entry in entries {
                looked += 1;
                if looked > opts.max_entries {
                    tracing::info!(
                        "music scan stopped listing {} early after {looked} entries",
                        root.display()
                    );
                    continue 'roots;
                }
                let os_name = entry.file_name();
                let Some(name) = os_name.to_str() else {
                    // The library keeps paths as text: such a name would come back as another
                    // file, and be dropped and read again on every pass.
                    tracing::debug!("music scan skips {:?}: not UTF-8", entry.path());
                    continue;
                };
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if left_out(name, kind.is_dir()) {
                    continue;
                }
                let path = entry.path();
                if kind.is_dir() {
                    if depth < MAX_DEPTH {
                        queue.push_back((path, depth + 1));
                    }
                } else if kind.is_file() && MediaKind::of(&path) == Some(MediaKind::Audio) {
                    let Ok(meta) = entry.metadata() else { continue };
                    found.push(Found {
                        path,
                        size: meta.len(),
                        mtime_ns: vuna_library::mtime_ns(&meta),
                    });
                }
            }
            if found.is_empty() {
                continue;
            }
            stats.files += found.len();
            // The library answers for the whole folder in one query.
            let known: HashMap<String, (u64, i64)> = lib
                .audio_in_folder(&dir)
                .unwrap_or_default()
                .into_iter()
                .map(|r| (file_name(&r.path), (r.size, r.mtime_ns)))
                .collect();
            for file in found {
                if known.get(&file_name(&file.path)) == Some(&(file.size, file.mtime_ns)) {
                    continue;
                }
                wait_while_playing();
                // A song still in the cloud is read by the pass after it was downloaded.
                if !allowed(&file.path) || vuna_core::cloud::is_placeholder(&file.path) {
                    continue;
                }
                if let Some(entry) = read_file(&file, covers, opts.read_tags) {
                    stats.read += 1;
                    batch.push(entry);
                }
                opts.pause(opts.file_pause);
            }
        }
    }
    batch.flush();
    stats
}

/// Whether the walk leaves out an entry of this name: hidden, or a system folder.
fn left_out(name: &str, is_dir: bool) -> bool {
    name.starts_with('.') || (is_dir && is_system_folder(name))
}

/// Whether the walk from `root` reaches `path` (a folder when `is_dir`): every name below the
/// root UTF-8 and not left out, and no deeper than the walk goes.
pub fn walked(path: &Path, root: &Path, is_dir: bool) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let names: Vec<&std::ffi::OsStr> = rel.iter().collect();
    // The walk lists folders down to MAX_DEPTH below the root, and the files in them.
    let deepest = if is_dir { MAX_DEPTH } else { MAX_DEPTH + 1 };
    if names.len() > deepest {
        return false;
    }
    names.iter().enumerate().all(|(i, name)| {
        let last = i + 1 == names.len();
        name.to_str()
            .is_some_and(|name| !left_out(name, !last || is_dir))
    })
}

/// Reads the audio files `files` that have no valid row (each with how many times it was read
/// again before, see [`super::live`]), as [`scan_roots`] reads the files it finds. A file whose
/// size or modification time changed while it was read (a copy still going on) gets no row:
/// it is handed back, with its count. Returns what was done, the files written, and those.
/// Blocking: a worker thread.
pub fn scan_files(
    lib: &Library,
    files: &[(PathBuf, u32)],
    allowed: impl Fn(&Path) -> bool,
    covers: Option<&Path>,
    opts: &Options,
) -> (Stats, Vec<PathBuf>, Vec<(PathBuf, u32)>) {
    let mut stats = Stats::default();
    let mut written = Vec::new();
    let mut changing = Vec::new();
    let mut batch = Batch {
        lib,
        rows: Vec::with_capacity(BATCH),
    };
    let look = |path: &Path| {
        std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| (m.len(), vuna_library::mtime_ns(&m)))
    };
    for (path, rereads) in files {
        wait_while_playing();
        if crate::volumes::is_released(path)
            || !allowed(path)
            || vuna_core::cloud::is_placeholder(path)
        {
            continue;
        }
        let Some((size, mtime_ns)) = look(path) else {
            continue;
        };
        stats.files += 1;
        if lib
            .audio_scan(path, size, mtime_ns)
            .ok()
            .flatten()
            .is_some()
        {
            continue;
        }
        let file = Found {
            path: path.clone(),
            size,
            mtime_ns,
        };
        let Some(entry) = read_file(&file, covers, opts.read_tags) else {
            continue;
        };
        if look(path) != Some((size, mtime_ns)) {
            changing.push((path.clone(), *rereads));
        } else {
            stats.read += 1;
            batch.push(entry);
            written.push(path.clone());
        }
        opts.pause(opts.file_pause);
    }
    batch.flush();
    (stats, written, changing)
}

/// Reads the song at `path` again at once, whatever its row says and while music plays: vuna
/// has just written its tags (`app::song_tags`). What listening to it found (music or speech)
/// stays with it, as the sound did not change: `heard`, as the library had it before the write. Returns the new row, or `None` when the file
/// cannot be read or the row not written. Blocking: a worker thread.
pub fn rescan_file(
    lib: &Library,
    path: &Path,
    heard: Option<(Option<u8>, bool)>,
) -> Option<AudioEntry> {
    let meta = std::fs::metadata(path)
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    let file = Found {
        path: path.to_path_buf(),
        size: meta.len(),
        mtime_ns: vuna_library::mtime_ns(&meta),
    };
    let mut entry = read_file(
        &file,
        super::covers::dir().as_deref(),
        vuna_audio::tags::read,
    )?;
    // `heard` was taken before the file changed: a rescan by the watcher in between wrote a
    // row that was not listened to yet.
    let heard = heard.or_else(|| {
        lib.audio_of(&entry.meta.media)
            .ok()
            .flatten()
            .filter(|before| matches!(before.meta.content, Some(1 | 2)))
            .map(|before| (before.meta.content, before.meta.spoken))
    });
    if let Some((content, spoken)) = heard {
        entry.meta.content = content;
        entry.meta.spoken = spoken;
    }
    if let Err(e) = lib.upsert_audio_scans(std::slice::from_ref(&entry)) {
        tracing::warn!("the scan of {} was not written: {e}", path.display());
        return None;
    }
    bump_generation();
    Some(entry)
}

/// The row for one file, its cover saved to `covers` on the way. `None` when the file cannot
/// be read at all (it has no fingerprint). A tag reader that panics gives a row without tags.
fn read_file(
    file: &Found,
    covers: Option<&Path>,
    read_tags: fn(&Path) -> vuna_audio::Result<AudioTags>,
) -> Option<AudioEntry> {
    // An eject waits for this read to end.
    let _reading = crate::volumes::read_guard(&file.path);
    let media = vuna_library::fingerprint(&file.path).ok()?;
    let meta = crate::crashlog::caught(AssertUnwindSafe(|| {
        meta_of(&file.path, media.clone(), covers, read_tags)
    }))
    .unwrap_or_else(|_| {
        tracing::warn!(
            "reading the tags of {} panicked; it is listed by its name",
            file.path.display()
        );
        AudioMeta::new(media)
    });
    Some(AudioEntry {
        path: file.path.clone(),
        size: file.size,
        mtime_ns: file.mtime_ns,
        meta,
    })
}

fn meta_of(
    path: &Path,
    media: vuna_core::MediaId,
    covers: Option<&Path>,
    read_tags: fn(&Path) -> vuna_audio::Result<AudioTags>,
) -> AudioMeta {
    let tags = match read_tags(path) {
        Ok(tags) => tags,
        Err(e) => {
            tracing::debug!("tags of {}: {e}", path.display());
            AudioTags::default()
        }
    };
    let has_cover = match (&tags.cover, covers) {
        (Some(picture), Some(dir)) => super::covers::save_in(dir, &media, picture).is_some(),
        (Some(_), None) => true,
        (None, _) => false,
    };
    // Until it is listened to (see `listen`), the tags alone say whether it is spoken audio.
    let spoken = vuna_audio::spoken::is_spoken(&tags, path, None);
    let content = super::listen::content_of_new(&tags, path);
    AudioMeta {
        title: tags.title,
        artist: tags.artist,
        album: tags.album,
        album_artist: tags.album_artist,
        track_no: tags.track_no,
        track_total: tags.track_total,
        disc_no: tags.disc_no,
        disc_total: tags.disc_total,
        year: tags.year,
        genre: tags.genre,
        duration: tags.duration,
        has_embedded_cover: has_cover,
        embedded_lyrics: tags.lyrics,
        spoken,
        content,
        ..AudioMeta::new(media)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_library::AudioScope;

    fn testdata(name: &str) -> Option<PathBuf> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/audio")
            .join(name);
        p.is_file().then_some(p)
    }

    fn open_lib(dir: &Path) -> Library {
        Library::open(&dir.join("library.sqlite3")).unwrap()
    }

    /// No pauses, the app's budget and tag reader.
    fn quick() -> Options {
        Options {
            dir_pause: Duration::ZERO,
            file_pause: Duration::ZERO,
            ..Options::app()
        }
    }

    fn panicking_reader(_: &Path) -> vuna_audio::Result<AudioTags> {
        panic!("a damaged file");
    }

    #[test]
    fn a_tag_reader_that_panics_still_gives_a_row_and_the_batch_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        std::fs::create_dir_all(&music).unwrap();
        for name in ["a.mp3", "b.flac", "c.ogg"] {
            std::fs::write(music.join(name), name.as_bytes()).unwrap();
        }
        let lib = open_lib(tmp.path());
        let opts = Options {
            read_tags: panicking_reader,
            ..quick()
        };
        let stats = scan_roots(&lib, std::slice::from_ref(&music), |_| true, None, &opts);
        assert_eq!(stats, Stats { files: 3, read: 3 });
        let songs = lib.songs(vuna_library::AudioScope::Both).unwrap();
        let mut titles: Vec<String> = songs.iter().map(|s| s.title()).collect();
        titles.sort();
        assert_eq!(titles, ["a", "b", "c"]);
        assert!(
            songs
                .iter()
                .all(|s| s.meta == AudioMeta::new(s.meta.media.clone()))
        );
        // Until it changes, the file is not read again.
        let again = scan_roots(&lib, std::slice::from_ref(&music), |_| true, None, &opts);
        assert_eq!(again, Stats { files: 3, read: 0 });
    }

    #[test]
    fn rows_outside_the_saved_folders_are_dropped_only_with_every_folder_there() {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        std::fs::create_dir_all(&music).unwrap();
        let keep = outside_roots(std::slice::from_ref(&music)).unwrap();
        assert!(keep.contains(&music));
        assert!(keep.contains(&canonical(&music)));
        assert_eq!(outside_roots(&[]), Some(Vec::new()));
        // A drive that is not plugged in (or a link to one): nothing is dropped.
        let unplugged = tmp.path().join("Unplugged");
        assert_eq!(outside_roots(&[music, unplugged]), None);
    }

    #[test]
    fn a_pass_that_panics_lets_the_next_one_run() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        FLAG.store(true, Ordering::SeqCst);
        let out = std::panic::catch_unwind(|| {
            let _running = ClearOnPanic(&FLAG);
            panic!("a pass gave up");
        });
        assert!(out.is_err());
        assert!(!FLAG.load(Ordering::SeqCst));
        // An ordinary end leaves the flag to whoever holds it now.
        FLAG.store(true, Ordering::SeqCst);
        drop(ClearOnPanic(&FLAG));
        assert!(FLAG.load(Ordering::SeqCst));
    }

    #[test]
    fn a_path_is_walked_when_the_walk_from_its_root_would_reach_it() {
        let root = Path::new("/m");
        assert!(walked(Path::new("/m/a.mp3"), root, false));
        assert!(walked(Path::new("/m/Album/CD1/a.mp3"), root, false));
        assert!(walked(Path::new("/m/Album"), root, true));
        // Hidden names and system folders are left out; a file may be named like one.
        assert!(!walked(Path::new("/m/._a.mp3"), root, false));
        assert!(!walked(Path::new("/m/.trash/a.mp3"), root, false));
        assert!(!walked(Path::new("/m/@eaDir/a.mp3"), root, false));
        assert!(!walked(Path::new("/m/@eaDir"), root, true));
        assert!(walked(Path::new("/m/Album/@eaDir"), root, false));
        // Outside the root.
        assert!(!walked(Path::new("/other/a.mp3"), root, false));
        // As deep as the walk goes, and no deeper.
        let deep = |n: usize| {
            let mut p = root.to_path_buf();
            for _ in 0..n {
                p.push("d");
            }
            p
        };
        assert!(walked(&deep(MAX_DEPTH), root, true));
        assert!(!walked(&deep(MAX_DEPTH + 1), root, true));
        assert!(walked(&deep(MAX_DEPTH).join("a.mp3"), root, false));
        assert!(!walked(&deep(MAX_DEPTH + 1).join("a.mp3"), root, false));
    }

    #[test]
    fn each_root_has_its_own_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let big = tmp.path().join("Big");
        let small = tmp.path().join("Small");
        std::fs::create_dir_all(&big).unwrap();
        std::fs::create_dir_all(&small).unwrap();
        for i in 0..10 {
            std::fs::write(big.join(format!("{i}.txt")), b"x").unwrap();
        }
        std::fs::write(small.join("song.mp3"), b"x").unwrap();
        let lib = open_lib(tmp.path());
        let opts = Options {
            max_entries: 5,
            ..quick()
        };
        let stats = scan_roots(&lib, &[big, small], |_| true, None, &opts);
        assert_eq!(stats, Stats { files: 1, read: 1 });
    }

    /// Linux lets a file name be any bytes; the library keeps paths as text.
    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_utf8_are_left_out() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        let odd_dir = music.join(std::ffi::OsStr::from_bytes(b"dir\xff"));
        std::fs::create_dir_all(&odd_dir).unwrap();
        std::fs::write(odd_dir.join("in.mp3"), b"x").unwrap();
        std::fs::write(music.join(std::ffi::OsStr::from_bytes(b"s\xfe.mp3")), b"x").unwrap();
        std::fs::write(music.join("ok.mp3"), b"x").unwrap();
        let lib = open_lib(tmp.path());
        let stats = scan_roots(&lib, std::slice::from_ref(&music), |_| true, None, &quick());
        assert_eq!(stats, Stats { files: 1, read: 1 });
    }

    #[test]
    fn a_pass_writes_a_row_per_song_and_the_next_one_reads_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        std::fs::create_dir_all(music.join("Album/.hidden")).unwrap();
        std::fs::create_dir_all(music.join("Album/@eaDir")).unwrap();
        // Not audio, or in a folder that is left out.
        std::fs::write(music.join("Album/notes.txt"), b"x").unwrap();
        std::fs::write(music.join("Album/clip.mp4"), b"x").unwrap();
        std::fs::write(music.join("Album/.hidden/x.mp3"), b"x").unwrap();
        std::fs::write(music.join("Album/@eaDir/x.mp3"), b"x").unwrap();
        std::fs::write(music.join("Album/._a.mp3"), b"x").unwrap();
        // Audio by name that no tag reader takes: a row still, titled by its name.
        std::fs::write(music.join("Album/broken.mp3"), b"not audio").unwrap();
        let lib = open_lib(tmp.path());
        let covers = tmp.path().join("covers");

        let first = scan_roots(
            &lib,
            std::slice::from_ref(&music),
            |_| true,
            Some(&covers),
            &quick(),
        );
        assert_eq!(first, Stats { files: 1, read: 1 });
        let songs = lib.songs(AudioScope::Both).unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].title(), "broken");
        assert_eq!(songs[0].meta.title, None);
        assert_eq!(
            songs[0].meta.media,
            vuna_library::fingerprint(&music.join("Album/broken.mp3")).unwrap()
        );
        // Nothing changed: nothing is read again.
        let again = scan_roots(
            &lib,
            std::slice::from_ref(&music),
            |_| true,
            Some(&covers),
            &quick(),
        );
        assert_eq!(again, Stats { files: 1, read: 0 });
        // A changed file is read again.
        std::fs::write(music.join("Album/broken.mp3"), b"not audio, longer").unwrap();
        let changed = scan_roots(
            &lib,
            std::slice::from_ref(&music),
            |_| true,
            Some(&covers),
            &quick(),
        );
        assert_eq!(changed, Stats { files: 1, read: 1 });
        assert_eq!(lib.songs(AudioScope::Both).unwrap().len(), 1);
        // What may not be read is not.
        std::fs::write(music.join("Album/new.flac"), b"x").unwrap();
        let refused = scan_roots(
            &lib,
            std::slice::from_ref(&music),
            |_| false,
            None,
            &quick(),
        );
        assert_eq!(refused, Stats::default());
        assert_eq!(lib.songs(AudioScope::Both).unwrap().len(), 1);
    }

    #[test]
    fn tags_covers_and_spoken_audio_reach_the_library() {
        let (Some(mp3), Some(flac), Some(podcast)) = (
            testdata("tagged.mp3"),
            testdata("tagged.flac"),
            testdata("podcast.mp3"),
        ) else {
            eprintln!("skipping: testdata/audio missing (run `cargo xtask testdata-audio`)");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let music = tmp.path().join("Music");
        std::fs::create_dir_all(music.join("A")).unwrap();
        std::fs::create_dir_all(music.join("B")).unwrap();
        std::fs::create_dir_all(music.join("Talk")).unwrap();
        std::fs::copy(&mp3, music.join("A/song.mp3")).unwrap();
        std::fs::copy(&flac, music.join("B/song.flac")).unwrap();
        std::fs::write(music.join("B/Cover.JPG"), b"jpeg").unwrap();
        std::fs::copy(&podcast, music.join("Talk/ep.mp3")).unwrap();
        let lib = open_lib(tmp.path());
        let covers = tmp.path().join("covers");

        let stats = scan_roots(
            &lib,
            std::slice::from_ref(&music),
            |_| true,
            Some(&covers),
            &quick(),
        );
        assert_eq!(stats, Stats { files: 3, read: 3 });

        let songs = lib.songs(AudioScope::Music).unwrap();
        assert_eq!(songs.len(), 2);
        let tagged = songs.iter().find(|s| s.path.ends_with("song.mp3")).unwrap();
        assert_eq!(tagged.meta.album.as_deref(), Some("Test Album"));
        assert_eq!(tagged.group_artist(), "Test Album Artist");
        assert_eq!(tagged.meta.track_no, Some(3));
        assert!(tagged.meta.has_embedded_cover);
        assert!(tagged.meta.embedded_lyrics.is_some());
        // The embedded cover is in the cache under the song's id, as the file held it.
        let cached = super::super::covers::cached_in(&covers, &tagged.meta.media).unwrap();
        assert_eq!(cached.extension().unwrap(), "jpg");
        assert!(std::fs::read(&cached).unwrap().starts_with(&[0xFF, 0xD8]));
        // Without a picture of its own, a song takes its folder's.
        let plain = songs
            .iter()
            .find(|s| s.path.ends_with("song.flac"))
            .unwrap();
        assert!(!plain.meta.has_embedded_cover);
        assert_eq!(
            super::super::covers::cached_in(&covers, &plain.meta.media),
            None
        );
        assert_eq!(
            vuna_audio::cover::find_folder_cover(plain.path.parent().unwrap()),
            Some(music.join("B/Cover.JPG"))
        );
        // The podcast is spoken audio, apart from the music.
        let spoken = lib.songs(AudioScope::Spoken).unwrap();
        assert_eq!(spoken.len(), 1);
        assert_eq!(spoken[0].title(), "Episode 1");
        let albums: Vec<String> = lib.albums().unwrap().into_iter().map(|a| a.title).collect();
        assert_eq!(albums, ["FLAC Album", "Test Album"]);
    }
}
