//! Songs that come, change and go while vuna runs (D-083): the file watcher's changes in the
//! sidebar folders, read into the library's `audio_scan` table without waiting for the next
//! start-up.
//!
//! The watcher ([`crate::watch`]) already turns the OS's events into settled batches, waits for
//! a file to stop growing and leaves partial names alone. Its batches come here on its own
//! thread, and only the paths are noted ([`changed`]): a song added or changed, a path that went,
//! a folder that appeared. The music scan's thread ([`super::scan`]) takes them once nothing new
//! has come for [`QUIET`] (or [`MAX_WAIT`] after the first, if a long copy never stops), so an
//! album copied in is one batch, and reads them with the scan's own code: what is at each path
//! *then* decides what is done, whatever the event said. A song is read (when its row does not
//! match it), a folder is walked as a sidebar folder is, and a path with nothing at it has its
//! rows (and those below it) dropped by the rule of the full prune, so an unplugged drive keeps
//! its songs. Only the songs it wrote are listened to then. A song that changes while it is read
//! (a copy that paused) is read again a little later. A full pass and these never run at once,
//! and a full pass that is asked for goes first.
//!
//! Only what lies in a sidebar folder counts (the watcher also watches the folder of a page,
//! which may lie outside them), with the scan's rules: hidden and system folders, names that are
//! not UTF-8, and folders deeper than the walk goes are left out, and a removable volume only
//! under a saved folder (D-084). Events that were lost ([`Change::Rescan`]) ask for a full pass,
//! at most every [`RESCAN_EVERY`], and not while the watch is incomplete (the watcher asks for
//! that every minute then; the next start-up catches up).

use super::scan::{self, Options, Stats};
use crate::folder::{MediaKind, canonical, outermost};
use crate::sync::MutexExt;
use crate::watch::Change;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use vuna_library::Library;

/// The paths are taken once nothing new has come for this long...
pub const QUIET: Duration = Duration::from_millis(1500);
/// ... or this long after the first, if things never quiet down.
pub const MAX_WAIT: Duration = Duration::from_secs(10);
/// More paths than this waiting at once: a full pass does it instead.
pub const MAX_PENDING: usize = 4000;
/// A song found changing while it was read is read again this many times at most, then taken as
/// it is (a file written for minutes on end is a real file; a later write is seen again).
pub const MAX_REREADS: u32 = 8;
/// The fewest minutes between two full passes asked for by lost events.
pub const RESCAN_EVERY: Duration = Duration::from_secs(10 * 60);

/// The paths waiting to be read, and when they came. Pure: the time is passed in.
#[derive(Debug)]
pub struct Pending {
    /// Each path, and how many times it was found changing while it was read.
    paths: BTreeMap<PathBuf, u32>,
    first: Option<Instant>,
    last: Option<Instant>,
    /// Too many paths came: a full pass instead.
    overflow: bool,
}

/// What the scan's thread takes.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    /// These paths, with their rereads so far.
    Paths(Vec<(PathBuf, u32)>),
    /// Too many: a full pass over the sidebar folders.
    Everything,
}

impl Pending {
    pub const fn new() -> Self {
        Pending {
            paths: BTreeMap::new(),
            first: None,
            last: None,
            overflow: false,
        }
    }

    /// A path the watcher reported (a path that is there already counts once).
    pub fn push(&mut self, path: PathBuf, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
        if self.overflow {
            return;
        }
        self.paths.entry(path).or_insert(0);
        if self.paths.len() > MAX_PENDING {
            self.overflow = true;
            self.paths.clear();
        }
    }

    /// A song that changed while it was read is put back, to be read once things are quiet
    /// again. False (and it is not put back) when it was read [`MAX_REREADS`] times already.
    pub fn reread(&mut self, path: PathBuf, rereads: u32, now: Instant) -> bool {
        if rereads >= MAX_REREADS {
            return false;
        }
        self.push(path.clone(), now);
        if let Some(n) = self.paths.get_mut(&path) {
            *n = (*n).max(rereads + 1);
        }
        true
    }

    /// Nothing waits.
    pub fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    /// How long until the paths are due: `None` when nothing waits, zero when they are due.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let (first, last) = (self.first?, self.last?);
        let due = (last + QUIET).min(first + MAX_WAIT);
        Some(due.saturating_duration_since(now))
    }

    /// Everything waiting, if it is due.
    pub fn take(&mut self, now: Instant) -> Option<Taken> {
        if self.wait(now)? > Duration::ZERO {
            return None;
        }
        self.first = None;
        self.last = None;
        if std::mem::take(&mut self.overflow) {
            return Some(Taken::Everything);
        }
        Some(Taken::Paths(
            std::mem::take(&mut self.paths).into_iter().collect(),
        ))
    }
}

impl Default for Pending {
    fn default() -> Self {
        Pending::new()
    }
}

static PENDING: Mutex<Pending> = Mutex::new(Pending::new());
static LIBRARY: OnceLock<Arc<Library>> = OnceLock::new();
static LAST_RESCAN: Mutex<Option<Instant>> = Mutex::new(None);

/// From now on the watcher's changes in the sidebar folders go into `lib` (once, at start-up).
pub fn follow(lib: Arc<Library>) {
    let _ = LIBRARY.set(lib);
}

/// The watcher's batch, on the watcher's thread: notes the paths that may concern songs and
/// wakes the scan's thread. Returns at once.
pub fn changed(changes: &[Change]) {
    let Some(lib) = LIBRARY.get() else { return };
    let now = Instant::now();
    let mut noted = false;
    let mut lost = false;
    {
        let mut pending = PENDING.locked();
        for change in changes {
            let p = match change {
                Change::Added(p) if MediaKind::of(p) == Some(MediaKind::Audio) => p,
                // A path that went may have been a song, or a folder that held some; a video
                // or a photo that went never was.
                Change::Removed(p) if MediaKind::of(p).is_none_or(|k| k == MediaKind::Audio) => p,
                Change::DirAppeared(p) => p,
                Change::Rescan => {
                    lost = true;
                    continue;
                }
                _ => continue,
            };
            pending.push(p.clone(), now);
            noted = true;
        }
    }
    if lost && crate::watch::is_complete() && rescan_due(&mut LAST_RESCAN.locked(), now) {
        scan::request(lib.clone());
    } else if noted {
        scan::wake(lib.clone());
    }
}

/// Whether lost events may ask for a full pass now (and notes that one was asked for).
fn rescan_due(last: &mut Option<Instant>, now: Instant) -> bool {
    if last.is_some_and(|t| now.saturating_duration_since(t) < RESCAN_EVERY) {
        return false;
    }
    *last = Some(now);
    true
}

/// What the scan's thread does next about the watcher's paths.
pub(super) enum Next {
    /// Nothing waits.
    Idle,
    /// Paths wait, and are due in this long.
    Wait(Duration),
    Run(Taken),
}

pub(super) fn next(now: Instant) -> Next {
    let mut pending = PENDING.locked();
    match pending.take(now) {
        Some(taken) => Next::Run(taken),
        None => pending.wait(now).map_or(Next::Idle, Next::Wait),
    }
}

/// Paths wait (the scan's thread checks before it ends).
pub(super) fn has_pending() -> bool {
    !PENDING.locked().is_empty()
}

/// Reads the paths taken, on the scan's thread: the sidebar folders as they are now, then
/// [`apply`], then what changed is shown.
pub(super) fn run(lib: &Library, taken: Vec<(PathBuf, u32)>) {
    crate::volumes::wait_ready(crate::volumes::READY_WAIT);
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
    let started = Instant::now();
    let opts = Options::app();
    let done = apply(
        lib,
        taken,
        &roots,
        |p| crate::volumes::auto_scan_allowed(p, &opted),
        super::covers::dir().as_deref(),
        super::listen::scratch_dir().as_deref(),
        &opts,
    );
    if !done.reread.is_empty() {
        let now = Instant::now();
        let mut pending = PENDING.locked();
        for (path, rereads) in &done.reread {
            if !pending.reread(path.clone(), *rereads, now) {
                tracing::debug!("{} kept changing while it was read", path.display());
            }
        }
    }
    // The folder pages that show these songs read their cards again.
    if !done.touched.is_empty() {
        crate::watch::rows_changed(done.touched.clone());
    }
    tracing::info!(
        read = done.stats.read,
        folders = done.folders,
        gone = done.gone,
        reread = done.reread.len(),
        music = done.heard.music,
        speech = done.heard.speech,
        by_tags = done.heard.by_tags,
        ms = started.elapsed().as_millis() as u64,
        "music scan of watched changes"
    );
}

/// What [`apply`] did.
#[derive(Debug, Default)]
pub struct Applied {
    /// Songs looked at and read (folders walked included).
    pub stats: Stats,
    /// Folders walked.
    pub folders: usize,
    /// Rows dropped.
    pub gone: usize,
    /// Songs that changed while they were read, with their rereads so far: not written.
    pub reread: Vec<(PathBuf, u32)>,
    /// The paths whose rows were written or dropped (and the folders walked).
    pub touched: Vec<PathBuf>,
    pub heard: super::listen::Heard,
}

/// Brings the rows of `taken` in line with the disk. `roots` are the sidebar folders
/// (canonical, outermost); `allowed`, `covers` and `scratch` are as for a full pass. Blocking:
/// the scan's thread.
pub fn apply(
    lib: &Library,
    taken: Vec<(PathBuf, u32)>,
    roots: &[PathBuf],
    allowed: impl Fn(&Path) -> bool,
    covers: Option<&Path>,
    scratch: Option<&Path>,
    opts: &Options,
) -> Applied {
    let mut done = Applied::default();
    let mut files: Vec<(PathBuf, u32)> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut gone: Vec<PathBuf> = Vec::new();
    for (path, rereads) in taken {
        let Some(root) = roots.iter().find(|r| path.starts_with(r)) else {
            continue;
        };
        if crate::volumes::is_released(&path) || !allowed(&path) {
            continue;
        }
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if path != *root {
                    gone.push(path);
                }
            }
            Err(_) => {}
            Ok(m) if m.is_dir() => {
                if scan::walked(&path, root, true) {
                    dirs.push(path);
                }
            }
            Ok(m) if m.is_file() => {
                if MediaKind::of(&path) == Some(MediaKind::Audio)
                    && scan::walked(&path, root, false)
                {
                    files.push((path, rereads));
                }
            }
            Ok(_) => {}
        }
    }
    // A folder that is walked reads the songs in it.
    dirs = outermost(dirs, |d| d);
    files.retain(|(f, _)| !dirs.iter().any(|d| f.starts_with(d)));

    if !gone.is_empty() {
        done.gone = lib
            .prune_audio_scans_at(roots, &gone, |r| {
                !crate::volumes::is_released(r) && r.is_dir()
            })
            .unwrap_or_else(|e| {
                tracing::warn!("prune_audio_scans_at: {e}");
                0
            });
        if done.gone > 0 {
            scan::bump_generation();
            done.touched.extend(gone);
        }
    }
    let mut read: Vec<PathBuf> = Vec::new();
    if !dirs.is_empty() {
        done.folders = dirs.len();
        done.stats = scan::scan_roots(lib, &dirs, &allowed, covers, opts);
    }
    if !files.is_empty() {
        let (stats, written, changing) = scan::scan_files(lib, &files, &allowed, covers, opts);
        done.stats.files += stats.files;
        done.stats.read += stats.read;
        read = written;
        done.reread = changing;
    }
    if done.stats.read == 0 {
        return done;
    }
    // Only what was just written is listened to: the rows that failed before wait for the
    // next start-up, as they would.
    done.heard = super::listen::listen_pass(
        lib,
        |p| allowed(p) && (read.iter().any(|r| r == p) || dirs.iter().any(|d| p.starts_with(d))),
        scratch,
        opts,
    );
    done.touched.extend(read);
    done.touched.extend(dirs);
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_library::AudioScope;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn nothing_pending_means_no_wait_and_nothing_taken() {
        let mut p = Pending::new();
        let now = Instant::now();
        assert!(p.is_empty());
        assert_eq!(p.wait(now), None);
        assert_eq!(p.take(now), None);
    }

    #[test]
    fn an_album_copied_in_one_file_at_a_time_is_one_batch() {
        let mut p = Pending::new();
        let t = Instant::now();
        // Fifteen songs, one every 700 ms (each settled by the watcher on its own).
        for i in 0..15u64 {
            p.push(
                PathBuf::from(format!("/m/Album/{i:02}.mp3")),
                at(t, i * 700),
            );
            // Not due while they keep coming.
            assert_eq!(p.take(at(t, i * 700 + 100)), None);
        }
        // Once they stop, all of them at once.
        let last = at(t, 14 * 700);
        let Some(Taken::Paths(paths)) = p.take(last + QUIET) else {
            panic!("one batch")
        };
        assert_eq!(paths.len(), 15);
        assert!(paths.iter().all(|(_, n)| *n == 0));
        assert!(p.is_empty());
    }

    #[test]
    fn a_copy_that_never_stops_is_taken_in_parts_after_the_longest_wait() {
        let mut p = Pending::new();
        let t = Instant::now();
        let mut batches = 0;
        for i in 0..100u64 {
            let now = at(t, i * 500);
            p.push(PathBuf::from(format!("/m/{i}.mp3")), now);
            if p.take(now).is_some() {
                batches += 1;
            }
        }
        // 50 s of songs, one every half second: a batch every MAX_WAIT.
        assert_eq!(batches, 4);
    }

    #[test]
    fn paths_are_due_once_things_are_quiet_and_a_path_counts_once() {
        let mut p = Pending::new();
        let t = Instant::now();
        p.push("/m/a.mp3".into(), t);
        p.push("/m/a.mp3".into(), at(t, 500));
        p.push("/m/b".into(), at(t, 600));
        assert_eq!(p.wait(at(t, 600)), Some(QUIET));
        assert_eq!(p.take(at(t, 2000)), None);
        let taken = p.take(at(t, 600) + QUIET).unwrap();
        assert_eq!(
            taken,
            Taken::Paths(vec![("/m/a.mp3".into(), 0), ("/m/b".into(), 0)])
        );
        assert_eq!(p.take(at(t, 10_000)), None);
    }

    #[test]
    fn too_many_paths_ask_for_a_full_pass() {
        let mut p = Pending::new();
        let t = Instant::now();
        for i in 0..=MAX_PENDING {
            p.push(PathBuf::from(format!("/m/{i}.mp3")), t);
        }
        // More that come after are part of it.
        p.push("/m/late.mp3".into(), t);
        assert_eq!(p.take(t + QUIET), Some(Taken::Everything));
        // And then it starts afresh.
        p.push("/m/next.mp3".into(), t + QUIET);
        assert_eq!(
            p.take(t + QUIET * 2),
            Some(Taken::Paths(vec![("/m/next.mp3".into(), 0)]))
        );
    }

    #[test]
    fn a_song_that_keeps_changing_is_read_again_a_few_times_then_let_be() {
        let mut p = Pending::new();
        let t = Instant::now();
        let mut rereads = 0;
        let mut now = t;
        while p.reread("/m/rec.mp3".into(), rereads, now) {
            now += QUIET;
            let Some(Taken::Paths(paths)) = p.take(now) else {
                panic!("due after the quiet time")
            };
            assert_eq!(paths.len(), 1);
            assert_eq!(paths[0].1, rereads + 1);
            rereads = paths[0].1;
        }
        assert_eq!(rereads, MAX_REREADS);
        assert!(p.is_empty());
    }

    #[test]
    fn lost_events_ask_for_a_full_pass_at_most_every_few_minutes() {
        let mut last = None;
        let t = Instant::now();
        assert!(rescan_due(&mut last, t));
        assert!(!rescan_due(&mut last, t + Duration::from_secs(60)));
        assert!(rescan_due(&mut last, t + RESCAN_EVERY));
    }

    fn quick() -> Options {
        Options {
            dir_pause: Duration::ZERO,
            file_pause: Duration::ZERO,
            ..Options::app()
        }
    }

    fn paths_in(lib: &Library) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = lib
            .songs(AudioScope::Both)
            .unwrap()
            .into_iter()
            .map(|s| s.path)
            .collect();
        paths.sort();
        paths
    }

    fn run_on(lib: &Library, root: &Path, paths: &[&Path]) -> Applied {
        let taken = paths.iter().map(|p| (p.to_path_buf(), 0)).collect();
        apply(
            lib,
            taken,
            &[root.to_path_buf()],
            |_| true,
            None,
            None,
            &quick(),
        )
    }

    #[test]
    fn songs_added_renamed_and_removed_follow_the_disk() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Music")).unwrap();
        let music = canonical(&tmp.path().join("Music"));
        std::fs::write(music.join("other.txt"), b"x").unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();

        // Added: a song is read, a video or a text file is not.
        let song = music.join("song.mp3");
        std::fs::write(&song, b"a song").unwrap();
        std::fs::write(music.join("clip.mp4"), b"x").unwrap();
        let done = run_on(&lib, &music, &[&song, &music.join("clip.mp4")]);
        assert_eq!(done.stats.read, 1);
        assert_eq!(done.touched, std::slice::from_ref(&song));
        assert_eq!(paths_in(&lib), std::slice::from_ref(&song));
        let media = lib.songs(AudioScope::Both).unwrap()[0].meta.media.clone();
        // Reported again but unchanged: not read again.
        assert_eq!(run_on(&lib, &music, &[&song]).stats.read, 0);

        // Renamed: the old path is gone, the new one read, and it is the same song.
        let renamed = music.join("renamed.mp3");
        std::fs::rename(&song, &renamed).unwrap();
        let done = run_on(&lib, &music, &[&song, &renamed]);
        assert_eq!((done.gone, done.stats.read), (1, 1));
        let songs = lib.songs(AudioScope::Both).unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].path, renamed);
        assert_eq!(songs[0].meta.media, media);

        // Changed where it is: read again.
        std::fs::write(&renamed, b"a song, with other tags").unwrap();
        assert_eq!(run_on(&lib, &music, &[&renamed]).stats.read, 1);

        // Removed.
        std::fs::remove_file(&renamed).unwrap();
        let done = run_on(&lib, &music, &[&renamed]);
        assert_eq!(done.gone, 1);
        assert!(paths_in(&lib).is_empty());
    }

    #[test]
    fn a_folder_moved_in_is_walked_and_a_folder_moved_out_takes_its_songs() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Music")).unwrap();
        let music = canonical(&tmp.path().join("Music"));
        std::fs::write(music.join("other.txt"), b"x").unwrap();
        let outside = tmp.path().join("Elsewhere/Album");
        std::fs::create_dir_all(outside.join("CD1")).unwrap();
        std::fs::write(outside.join("01.mp3"), b"one").unwrap();
        std::fs::write(outside.join("CD1/02.flac"), b"two").unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();

        // Moved in: the folder (and the songs reported with it) are read once.
        let album = music.join("Album");
        std::fs::rename(&outside, &album).unwrap();
        let done = run_on(&lib, &music, &[&album, &album.join("01.mp3")]);
        assert_eq!((done.folders, done.stats.read), (1, 2));
        assert_eq!(
            paths_in(&lib),
            [album.join("01.mp3"), album.join("CD1/02.flac")]
        );

        // Renamed: the songs follow.
        let renamed = music.join("Album (2024)");
        std::fs::rename(&album, &renamed).unwrap();
        let done = run_on(&lib, &music, &[&album, &renamed]);
        assert_eq!((done.gone, done.stats.read), (2, 2));
        assert_eq!(
            paths_in(&lib),
            [renamed.join("01.mp3"), renamed.join("CD1/02.flac")]
        );

        // Moved out of the sidebar folder.
        std::fs::rename(&renamed, tmp.path().join("Elsewhere/Gone")).unwrap();
        let done = run_on(&lib, &music, &[&renamed]);
        assert_eq!(done.gone, 2);
        assert!(paths_in(&lib).is_empty());
    }

    #[test]
    fn what_lies_outside_the_sidebar_folders_or_in_hidden_ones_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Music/.hidden")).unwrap();
        std::fs::create_dir_all(tmp.path().join("Music/@eaDir")).unwrap();
        std::fs::create_dir_all(tmp.path().join("Page")).unwrap();
        let music = canonical(&tmp.path().join("Music"));
        let page = canonical(&tmp.path().join("Page"));
        let paths = [
            page.join("browsed.mp3"),
            music.join(".hidden/a.mp3"),
            music.join("@eaDir/b.mp3"),
            music.join("._c.mp3"),
        ];
        for p in &paths {
            std::fs::write(p, b"x").unwrap();
        }
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let refs: Vec<&Path> = paths.iter().map(|p| p.as_path()).collect();
        let done = run_on(&lib, &music, &refs);
        assert_eq!(done.stats, Stats::default());
        assert!(paths_in(&lib).is_empty());
        // Nor what may not be read now.
        let song = music.join("song.mp3");
        std::fs::write(&song, b"x").unwrap();
        let refused = apply(
            &lib,
            vec![(song, 0)],
            std::slice::from_ref(&music),
            |_| false,
            None,
            None,
            &quick(),
        );
        assert_eq!(refused.stats, Stats::default());
        assert!(paths_in(&lib).is_empty());
    }

    /// The tag reader stands for a copy that goes on while the song is read.
    fn growing_reader(path: &Path) -> vuna_audio::Result<vuna_audio::AudioTags> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(b" more").unwrap();
        Ok(vuna_audio::AudioTags::default())
    }

    #[test]
    fn a_song_that_changes_while_it_is_read_is_not_written_but_read_again() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Music")).unwrap();
        let music = canonical(&tmp.path().join("Music"));
        let song = music.join("copying.mp3");
        std::fs::write(&song, b"the first part").unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let opts = Options {
            read_tags: growing_reader,
            ..quick()
        };
        let done = apply(
            &lib,
            vec![(song.clone(), 2)],
            std::slice::from_ref(&music),
            |_| true,
            None,
            None,
            &opts,
        );
        assert_eq!(done.reread, [(song.clone(), 2)]);
        assert_eq!(done.stats.read, 0);
        assert!(paths_in(&lib).is_empty());
        // Once it is still, it is written.
        let done = run_on(&lib, &music, &[&song]);
        assert_eq!(done.stats.read, 1);
        assert_eq!(paths_in(&lib), [song]);
    }

    #[test]
    fn a_removed_song_whose_folder_is_left_empty_keeps_its_row_like_an_unplugged_drive() {
        // The rule of the full prune: the nearest folder that is there holds nothing, as the
        // folder a drive was mounted on does once it is unplugged.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("Music/nas")).unwrap();
        let music = canonical(&tmp.path().join("Music"));
        std::fs::write(music.join("kept.mp3"), b"x").unwrap();
        let on_nas = music.join("nas/song.mp3");
        std::fs::write(&on_nas, b"y").unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        run_on(&lib, &music, &[&music.join("kept.mp3"), &on_nas]);
        std::fs::remove_file(&on_nas).unwrap();
        assert_eq!(run_on(&lib, &music, &[&on_nas]).gone, 0);
        assert_eq!(paths_in(&lib).len(), 2);
    }
}
