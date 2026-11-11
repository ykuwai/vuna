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
//! not read again on every pass; it is read again when it changes.

use crate::folder::{MediaKind, canonical, file_name, media_tree::is_system_folder, outermost};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use vuna_library::{AudioEntry, AudioMeta, Library};

/// Rows written in one transaction.
const BATCH: usize = 100;
/// How deep below a saved folder the walk goes.
const MAX_DEPTH: usize = 24;
/// Directory entries looked at in one pass, at most: a pass over a whole disk ends.
const MAX_ENTRIES: usize = 500_000;

static RUNNING: AtomicBool = AtomicBool::new(false);
static AGAIN: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Grows each time a pass wrote rows: a page that lists songs reads it to know when to ask the
/// library again.
#[allow(dead_code)] // for the music pages, which come later
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Starts a pass over the saved folders, or asks the running one to go round once more when it
/// is done. Returns at once.
pub fn request(lib: Arc<Library>) {
    AGAIN.store(true, Ordering::SeqCst);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = crate::spawn::named("vuna-music-scan", move || {
        use thread_priority::{ThreadPriority, set_current_thread_priority};
        if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
            tracing::debug!("the music scan keeps its priority: {e:?}");
        }
        loop {
            while AGAIN.swap(false, Ordering::SeqCst) {
                run_pass(&lib);
            }
            RUNNING.store(false, Ordering::SeqCst);
            // A request that came between the last check and the store above found the flag
            // still set and left: take it here.
            if !AGAIN.load(Ordering::SeqCst) || RUNNING.swap(true, Ordering::SeqCst) {
                break;
            }
        }
    });
    if !started {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// One pass over the saved folders, then the rows of files that are gone from them are dropped.
fn run_pass(lib: &Library) {
    // Which volumes are removable must be known before anything is read (D-084).
    crate::volumes::wait_ready(crate::volumes::READY_WAIT);
    let saved: Vec<PathBuf> = lib
        .saved_folders()
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.path)
        .collect();
    let roots: Vec<PathBuf> = saved.iter().map(|p| canonical(p)).collect();
    let opted: Vec<PathBuf> = saved.iter().chain(&roots).cloned().collect();
    let roots = outermost(roots, |r| r);
    let started = std::time::Instant::now();
    let stats = scan_roots(
        lib,
        &roots,
        |p| crate::volumes::auto_scan_allowed(p, &opted),
        super::covers::dir().as_deref(),
    );
    // Rows go only for folders that are there now: an unplugged drive's songs are kept.
    let present: Vec<PathBuf> = roots
        .iter()
        .filter(|r| !crate::volumes::is_released(r) && r.is_dir())
        .cloned()
        .collect();
    let pruned = lib.prune_audio_scans(&present).unwrap_or(0);
    tracing::info!(
        files = stats.files,
        read = stats.read,
        pruned,
        ms = started.elapsed().as_millis() as u64,
        "music scan"
    );
}

/// What a pass did.
#[derive(Debug, Default, PartialEq, Eq)]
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

/// Walks `roots` and writes a row for every audio file that has none valid. `allowed` says
/// whether a path may be read; `covers` is the cover cache (none: covers are not kept).
/// Blocking: a worker thread.
pub fn scan_roots(
    lib: &Library,
    roots: &[PathBuf],
    allowed: impl Fn(&Path) -> bool,
    covers: Option<&Path>,
) -> Stats {
    let mut stats = Stats::default();
    let mut batch: Vec<AudioEntry> = Vec::with_capacity(BATCH);
    let mut looked = 0usize;
    for root in roots {
        let mut queue = VecDeque::from([(root.clone(), 0usize)]);
        while let Some((dir, depth)) = queue.pop_front() {
            // A volume being ejected is let alone, saved folder or not.
            if crate::volumes::is_released(&dir) || !allowed(&dir) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut found: Vec<Found> = Vec::new();
            for entry in entries.filter_map(|e| e.ok()) {
                looked += 1;
                if looked > MAX_ENTRIES {
                    tracing::info!("music scan stopped listing early after {looked} entries");
                    flush(lib, &mut batch);
                    return stats;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    if depth < MAX_DEPTH && !is_system_folder(&name) {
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
                // A video playing has the machine to itself (the duplicate scan waits the
                // same way).
                while crate::dupes::get().is_paused() {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                if !allowed(&file.path) {
                    continue;
                }
                if let Some(entry) = read_file(&file, covers) {
                    stats.read += 1;
                    batch.push(entry);
                    if batch.len() >= BATCH {
                        flush(lib, &mut batch);
                    }
                }
            }
        }
    }
    flush(lib, &mut batch);
    stats
}

fn flush(lib: &Library, batch: &mut Vec<AudioEntry>) {
    if batch.is_empty() {
        return;
    }
    match lib.upsert_audio_scans(batch) {
        Ok(()) => {
            GENERATION.fetch_add(1, Ordering::Relaxed);
        }
        Err(e) => tracing::warn!("upsert_audio_scans: {e}"),
    }
    batch.clear();
}

/// The row for one file, its cover saved to `covers` on the way. `None` when the file cannot
/// be read at all (it has no fingerprint).
fn read_file(file: &Found, covers: Option<&Path>) -> Option<AudioEntry> {
    // An eject waits for this read to end.
    let _reading = crate::volumes::read_guard(&file.path);
    let media = vuna_library::fingerprint(&file.path).ok()?;
    let tags = match vuna_audio::tags::read(&file.path) {
        Ok(tags) => tags,
        Err(e) => {
            tracing::debug!("tags of {}: {e}", file.path.display());
            vuna_audio::AudioTags::default()
        }
    };
    let has_cover = match (&tags.cover, covers) {
        (Some(picture), Some(dir)) => super::covers::save_in(dir, &media, picture).is_some(),
        (Some(_), None) => true,
        (None, _) => false,
    };
    let spoken = vuna_audio::spoken::is_spoken(&tags, &file.path, None);
    Some(AudioEntry {
        path: file.path.clone(),
        size: file.size,
        mtime_ns: file.mtime_ns,
        meta: AudioMeta {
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
            ..AudioMeta::new(media)
        },
    })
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

        let first = scan_roots(&lib, std::slice::from_ref(&music), |_| true, Some(&covers));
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
        let again = scan_roots(&lib, std::slice::from_ref(&music), |_| true, Some(&covers));
        assert_eq!(again, Stats { files: 1, read: 0 });
        // A changed file is read again.
        std::fs::write(music.join("Album/broken.mp3"), b"not audio, longer").unwrap();
        let changed = scan_roots(&lib, std::slice::from_ref(&music), |_| true, Some(&covers));
        assert_eq!(changed, Stats { files: 1, read: 1 });
        assert_eq!(lib.songs(AudioScope::Both).unwrap().len(), 1);
        // What may not be read is not.
        std::fs::write(music.join("Album/new.flac"), b"x").unwrap();
        let refused = scan_roots(&lib, std::slice::from_ref(&music), |_| false, None);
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

        let stats = scan_roots(&lib, std::slice::from_ref(&music), |_| true, Some(&covers));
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
