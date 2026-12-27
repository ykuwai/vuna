//! Reading a folder for photos, and the scan that fills the library's `image_scan` table
//! (D-109, D-112).
//!
//! A folder page lists its files once (`read_folder`), asks the library for the rows of the
//! folder in one query and joins them with the listing (`join_rows`): a row is valid for a file
//! only while the size and the modification time match. The files without a valid row go to a
//! background scan that reads the first 64 KiB of each (`vuna_image::read_info`) and writes the
//! rows in bulk transactions. Nothing here reads a whole photo, stores a GPS position or holds
//! the library lock while reading a file.

use super::PhotoFacts;
use crate::folder::{MediaKind, MediaKinds, file_name, name_cmp};
use crate::sync::MutexExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use vuna_library::{ImageEntry, ImageMeta, Library};

/// Rows written in one transaction.
const BATCH: usize = 200;

/// A photo file as the folder listing saw it.
#[derive(Clone, Debug, PartialEq)]
pub struct PhotoFile {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
}

/// What a folder holds, read once.
#[derive(Default)]
pub struct FolderFiles {
    pub videos: Vec<PathBuf>,
    pub photos: Vec<PhotoFile>,
    /// Songs and spoken audio, only named like the videos.
    pub audio: Vec<PathBuf>,
}

/// The files of `dir` of the kinds `want`, each list in natural name order. An unreadable folder
/// is an empty one. The photos are stat-ed (their size and time are what the library's rows are
/// checked against); the videos are only named, as `folder::videos_in` does.
pub fn read_folder(dir: &Path, want: MediaKinds) -> FolderFiles {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return FolderFiles::default();
    };
    let mut out = FolderFiles::default();
    for entry in entries.filter_map(|e| e.ok()) {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        match MediaKind::of(&path) {
            Some(MediaKind::Video) if want.has_videos() => out.videos.push(path),
            Some(MediaKind::Audio) if want.has_audio() => out.audio.push(path),
            Some(MediaKind::Image) if want.has_images() => {
                let Ok(meta) = entry.metadata() else { continue };
                out.photos.push(PhotoFile {
                    path,
                    size: meta.len(),
                    mtime_ns: vuna_library::mtime_ns(&meta),
                });
            }
            _ => {}
        }
    }
    out.videos.sort_by(|a, b| name_cmp(a, b));
    out.audio.sort_by(|a, b| name_cmp(a, b));
    out.photos.sort_by(|a, b| name_cmp(&a.path, &b.path));
    out
}

/// The first `limit` files of `dir` in name order, of the kinds `want`, when the folder has at
/// least `from` of them (and `None` when it has fewer: read it whole, with [`read_folder`]). Only
/// the names of the others are read, none of them is stat-ed, and only those `limit` are sorted
/// (a selection, not a sort of all). Also gives how many files the folder has of those kinds. So
/// the top of a folder of a hundred thousand is on the page in a fraction of the time that the
/// whole of it takes.
pub fn read_folder_head(
    dir: &Path,
    want: MediaKinds,
    limit: usize,
    from: usize,
) -> Option<(FolderFiles, usize)> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut named: Vec<(PathBuf, MediaKind)> = Vec::new();
    for entry in entries.filter_map(|e| e.ok()) {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        match MediaKind::of(&path) {
            Some(MediaKind::Video) if want.has_videos() => named.push((path, MediaKind::Video)),
            Some(MediaKind::Image) if want.has_images() => named.push((path, MediaKind::Image)),
            Some(MediaKind::Audio) if want.has_audio() => named.push((path, MediaKind::Audio)),
            _ => {}
        }
    }
    let total = named.len();
    if total < from.max(limit + 1) {
        return None;
    }
    named.select_nth_unstable_by(limit - 1, |a, b| name_cmp(&a.0, &b.0));
    named.truncate(limit);
    named.sort_by(|a, b| name_cmp(&a.0, &b.0));
    let mut out = FolderFiles::default();
    for (path, kind) in named {
        match kind {
            MediaKind::Image => {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                out.photos.push(PhotoFile {
                    path,
                    size: meta.len(),
                    mtime_ns: vuna_library::mtime_ns(&meta),
                });
            }
            MediaKind::Audio => out.audio.push(path),
            _ => out.videos.push(path),
        }
    }
    Some((out, total))
}

/// How many photos lie directly in `dir`, by name alone: for the hint a folder page gives about
/// photos it does not show. One directory read, no file is opened.
pub fn count_photos(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| MediaKind::of(&e.path()) == Some(MediaKind::Image))
        .count()
}

/// How many videos, photos and audio files lie directly in `dir`, by name alone: what a folder
/// page needs to know to offer only the kinds the folder has. One directory read, no file is
/// opened.
pub fn census(dir: &Path) -> (usize, usize, usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0, 0);
    };
    let (mut videos, mut photos, mut audio) = (0, 0, 0);
    for entry in entries.filter_map(|e| e.ok()) {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        match MediaKind::of(&entry.path()) {
            Some(MediaKind::Video) => videos += 1,
            Some(MediaKind::Image) => photos += 1,
            Some(MediaKind::Audio) => audio += 1,
            _ => {}
        }
    }
    (videos, photos, audio)
}

/// How many photos lie directly in `dir`, and the first of them in natural name order (the cover
/// of a folder tile). One directory read; only that photo is stat-ed.
pub fn photo_summary(dir: &Path) -> (usize, Option<PhotoFile>) {
    let (_, count, first) = tile_files(dir);
    (count, first.and_then(photo_file))
}

/// What a folder's tile needs of the files directly in `dir`, from one read of it: the videos in
/// natural name order, how many photos there are, and the first of those.
pub fn tile_files(dir: &Path) -> (Vec<PathBuf>, usize, Option<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), 0, None);
    };
    let mut videos = Vec::new();
    let mut photos = 0;
    let mut first: Option<PathBuf> = None;
    for entry in entries.filter_map(|e| e.ok()) {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        match MediaKind::of(&path) {
            Some(MediaKind::Video) => videos.push(path),
            Some(MediaKind::Image) => {
                photos += 1;
                if first.as_ref().is_none_or(|f| name_cmp(&path, f).is_lt()) {
                    first = Some(path);
                }
            }
            _ => {}
        }
    }
    videos.sort_by(|a, b| name_cmp(a, b));
    (videos, photos, first)
}

/// `path` as a listing gives a photo, if it is there.
pub fn photo_file(path: PathBuf) -> Option<PhotoFile> {
    let meta = std::fs::metadata(&path).ok()?;
    Some(PhotoFile {
        size: meta.len(),
        mtime_ns: vuna_library::mtime_ns(&meta),
        path,
    })
}

/// What each file of `files` is known to be, and which of them still have to be scanned
/// (indices into `files`). `rows` are the folder's rows from the library, keyed by file name
/// here, so the folder may be spelled differently from the library's (its canonical form).
pub fn join_rows(files: &[PhotoFile], rows: Vec<ImageEntry>) -> (Vec<PhotoFacts>, Vec<usize>) {
    join_facts(files, rows.into_iter().map(ImageFacts::from).collect())
}

/// What a folder listing needs of a library row: not the strings (camera, lens and so on) that
/// the info panel reads, which for a folder of a hundred thousand are most of its memory.
pub struct ImageFacts {
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub width: u32,
    pub height: u32,
    pub taken: Option<i64>,
    pub animated: bool,
}

impl From<ImageEntry> for ImageFacts {
    fn from(r: ImageEntry) -> Self {
        ImageFacts {
            name: file_name(&r.path),
            size: r.size,
            mtime_ns: r.mtime_ns,
            width: r.meta.width,
            height: r.meta.height,
            taken: r.meta.taken_unix,
            animated: r.meta.animated,
        }
    }
}

impl From<vuna_library::ImageFacts> for ImageFacts {
    fn from(r: vuna_library::ImageFacts) -> Self {
        ImageFacts {
            name: r.name,
            size: r.size,
            mtime_ns: r.mtime_ns,
            width: r.width,
            height: r.height,
            taken: r.taken_unix,
            animated: r.animated,
        }
    }
}

/// [`join_rows`] for rows already reduced to what it needs.
pub fn join_facts(files: &[PhotoFile], rows: Vec<ImageFacts>) -> (Vec<PhotoFacts>, Vec<usize>) {
    let by_name: HashMap<String, ImageFacts> =
        rows.into_iter().map(|r| (r.name.clone(), r)).collect();
    let mut todo = Vec::new();
    let facts = files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let listed = PhotoFacts::listed(f.size, f.mtime_ns);
            match by_name.get(&file_name(&f.path)) {
                Some(row) if row.size == f.size && row.mtime_ns == f.mtime_ns => PhotoFacts {
                    width: row.width,
                    height: row.height,
                    taken: row.taken,
                    animated: row.animated,
                    scanned: true,
                    ..listed
                },
                _ => {
                    todo.push(i);
                    listed
                }
            }
        })
        .collect();
    (facts, todo)
}

/// The library's record of what `info` says. The GPS position is not copied: only the fact that
/// there is one (D-105, D-109).
pub fn meta_of(info: &vuna_image::ImageInfo) -> ImageMeta {
    let (width, height) = info.display_size();
    ImageMeta {
        format: Some(format!("{:?}", info.format).to_ascii_lowercase()),
        width,
        height,
        orientation: u8::try_from(info.orientation.exif_value())
            .ok()
            .filter(|o| (1..=8).contains(o))
            .unwrap_or(1),
        taken_unix: info.taken.map(|t| t.unix_seconds()),
        taken_offset_min: info.taken.and_then(|t| t.offset_minutes),
        make: info.make.clone(),
        model: info.model.clone(),
        lens: info.lens.clone(),
        exif_json: None,
        animated: info.animated,
        frame_count: info.frame_count,
        has_gps: info.gps.is_some(),
        content_identifier: None,
    }
}

/// The record for one file. A file that cannot be read as a picture still gets one (size 0 by
/// 0), so it is not read again on every visit; it is read again when it changes.
#[cfg(test)]
pub fn scan_file(file: &PhotoFile, real_dir: &Path) -> ImageEntry {
    scan_file_as(file, real_dir.join(file_name(&file.path)))
}

/// [`scan_file`] with the path the record is filed under.
fn scan_file_as(file: &PhotoFile, filed: PathBuf) -> ImageEntry {
    let meta = vuna_image::read_info(&file.path)
        .map(|info| meta_of(&info))
        .unwrap_or_default();
    ImageEntry {
        path: filed,
        size: file.size,
        mtime_ns: file.mtime_ns,
        meta,
        sort_key: 0,
    }
}

/// Scans `files` (all in the folder whose library spelling is `real_dir`), writing the rows in
/// transactions of [`BATCH`]. `keep_going` is asked before each file and `allowed` says whether
/// a file may be read at all (a removable volume is not read on its own, D-084). Returns how
/// many rows were written. Blocking: a worker thread.
#[cfg(test)]
pub fn scan_files(
    lib: &Library,
    real_dir: &Path,
    files: &[PhotoFile],
    keep_going: impl Fn() -> bool,
    allowed: impl Fn(&Path) -> bool,
) -> usize {
    scan_files_in(lib, real_dir, None, files, keep_going, allowed)
}

/// [`scan_files`] for files that may lie anywhere below `tree` (a folder page that includes its
/// subfolders): each record is filed under `real_dir` and the way the file lies below `tree`.
/// Without a `tree` all the files are directly in the folder `real_dir` stands for.
#[cfg(test)]
pub fn scan_files_in(
    lib: &Library,
    real_dir: &Path,
    tree: Option<&Path>,
    files: &[PhotoFile],
    keep_going: impl Fn() -> bool,
    allowed: impl Fn(&Path) -> bool,
) -> usize {
    scan_files_with(
        lib,
        real_dir,
        tree,
        files,
        keep_going,
        allowed,
        &mut Hooks::default(),
    )
}

/// What a scan tells the page as it goes, and how it takes its turns.
#[derive(Default)]
pub struct Hooks<'a> {
    /// How urgent a file is (smaller first): the scan takes the next [`BATCH`] files that hold
    /// the most urgent one, so what the window shows is read first. Without it the files go in
    /// the order given.
    pub rank: Option<&'a dyn Fn(&Path) -> usize>,
    /// Gets what each batch of files turned out to be, once it is written.
    pub progress: Option<&'a mut dyn FnMut(Vec<Scanned>)>,
}

/// What the scan found in a file, as the page sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Scanned {
    /// The file as the listing spells it.
    pub path: PathBuf,
    pub facts: PhotoFacts,
}

/// [`scan_files_in`] with `hooks`.
pub fn scan_files_with(
    lib: &Library,
    real_dir: &Path,
    tree: Option<&Path>,
    files: &[PhotoFile],
    keep_going: impl Fn() -> bool,
    allowed: impl Fn(&Path) -> bool,
    hooks: &mut Hooks<'_>,
) -> usize {
    let filed = |file: &PhotoFile| match tree.and_then(|t| file.path.strip_prefix(t).ok()) {
        Some(below) => real_dir.join(below),
        None => real_dir.join(file_name(&file.path)),
    };
    let mut written = 0;
    let mut batch: Vec<ImageEntry> = Vec::with_capacity(BATCH);
    let mut seen: Vec<Scanned> = Vec::with_capacity(BATCH);
    let chunks: Vec<&[PhotoFile]> = files.chunks(BATCH).collect();
    let mut taken = vec![false; chunks.len()];
    let mut stopped = false;
    for turn in 0..chunks.len() {
        // The next batch: the most urgent one, or simply the next.
        let at = match hooks.rank {
            None => turn,
            Some(rank) => (0..chunks.len())
                .filter(|i| !taken[*i])
                .min_by_key(|&i| {
                    let (first, last) = (chunks[i].first(), chunks[i].last());
                    let urgency = |f: Option<&PhotoFile>| f.map_or(usize::MAX, |f| rank(&f.path));
                    (urgency(first).min(urgency(last)), i)
                })
                .unwrap_or(turn),
        };
        taken[at] = true;
        for file in chunks[at] {
            if !keep_going() {
                stopped = true;
                break;
            }
            // A video playing has the machine to itself (the duplicate scan waits the same way).
            while crate::dupes::get().is_paused() {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if !keep_going() {
                    stopped = true;
                    break;
                }
            }
            if stopped {
                break;
            }
            // A photo still in the cloud keeps no record, so it is read once it is here.
            if !allowed(&file.path) || vuna_core::cloud::is_placeholder(&file.path) {
                continue;
            }
            // An eject waits for this read to end.
            let _reading = crate::volumes::read_guard(&file.path);
            let entry = scan_file_as(file, filed(file));
            if hooks.progress.is_some() {
                seen.push(Scanned {
                    path: file.path.clone(),
                    facts: PhotoFacts {
                        width: entry.meta.width,
                        height: entry.meta.height,
                        taken: entry.meta.taken_unix,
                        animated: entry.meta.animated,
                        scanned: true,
                        ..PhotoFacts::listed(file.size, file.mtime_ns)
                    },
                });
            }
            batch.push(entry);
        }
        if !batch.is_empty() {
            match lib.upsert_image_scans(&batch) {
                Ok(()) => written += batch.len(),
                Err(e) => tracing::warn!("upsert_image_scans: {e}"),
            }
            batch.clear();
        }
        if let Some(progress) = hooks.progress.as_mut()
            && !seen.is_empty()
        {
            progress(std::mem::take(&mut seen));
        }
        if stopped {
            break;
        }
    }
    written
}

/// How urgent a file is, smaller first.
pub type Rank = Box<dyn Fn(&Path) -> usize + Send>;

/// One folder's worth of scanning.
pub struct Job {
    pub lib: Arc<Library>,
    /// The folder as the library spells it (canonical), where the rows are filed.
    pub dir: PathBuf,
    pub files: Vec<PhotoFile>,
    /// The files lie anywhere below this folder (as the page spells it) and not only directly
    /// in `dir`: a folder page that includes its subfolders.
    pub tree: Option<PathBuf>,
    /// Whether a file may be read (see `volumes::allowed_on_page`).
    pub allowed: Box<dyn Fn(&Path) -> bool + Send>,
    /// Whether the folder is still the one the window shows. Checked between files.
    pub current: Box<dyn Fn() -> bool + Send>,
    /// How urgent a file is, smaller first (see [`Hooks::rank`]); `None` scans in order.
    pub rank: Option<Rank>,
    /// Gets what each batch turned out to be (see [`Hooks::progress`]).
    pub progress: Option<Box<dyn FnMut(Vec<Scanned>) + Send>>,
    /// Runs when the scan ends, with the number of rows written.
    pub done: Box<dyn FnOnce(usize) + Send>,
}

struct Scanner {
    queue: Mutex<VecDeque<Job>>,
    wake: Condvar,
    /// The folders queued or being scanned, and whether the job is for the tree below it: asking
    /// again for one of them does nothing.
    active: Mutex<HashSet<(PathBuf, bool)>>,
}

static SCANNER: OnceLock<Arc<Scanner>> = OnceLock::new();

/// Queues `job` for the scan thread, which starts with the first job and lives on at low
/// priority. `false` (and the job is dropped) when the same folder is queued or being scanned
/// already, or the thread could not start.
pub fn submit(job: Job) -> bool {
    let scanner = SCANNER.get_or_init(|| {
        let scanner = Arc::new(Scanner {
            queue: Mutex::default(),
            wake: Condvar::new(),
            active: Mutex::default(),
        });
        let worker = scanner.clone();
        crate::spawn::named("vuna-photo-scan", move || worker.run());
        scanner
    });
    if !scanner
        .active
        .locked()
        .insert((job.dir.clone(), job.tree.is_some()))
    {
        return false;
    }
    scanner.queue.locked().push_back(job);
    scanner.wake.notify_one();
    true
}

impl Scanner {
    fn run(&self) {
        use thread_priority::{ThreadPriority, set_current_thread_priority};
        if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
            tracing::debug!("the photo scan keeps its priority: {e:?}");
        }
        loop {
            let job = {
                let mut queue = self.queue.locked();
                loop {
                    if let Some(job) = queue.pop_front() {
                        break job;
                    }
                    queue = self.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
            };
            crate::volumes::wait_ready(crate::volumes::READY_WAIT);
            let started = std::time::Instant::now();
            let Job {
                lib,
                dir,
                files,
                tree,
                allowed,
                current,
                rank,
                mut progress,
                done,
            } = job;
            let wide = tree.is_some();
            let mut hooks = Hooks {
                rank: rank.as_deref().map(|r| r as &dyn Fn(&Path) -> usize),
                progress: progress
                    .as_mut()
                    .map(|p| p.as_mut() as &mut dyn FnMut(Vec<Scanned>)),
            };
            let written = scan_files_with(
                &lib,
                &dir,
                tree.as_deref(),
                &files,
                &current,
                &allowed,
                &mut hooks,
            );
            tracing::debug!(
                written,
                files = files.len(),
                ms = started.elapsed().as_millis() as u64,
                "photo scan of {} finished",
                dir.display()
            );
            self.active.locked().remove(&(dir, wide));
            done(written);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::MediaKinds;
    use crate::folder::natural_cmp;

    fn touch(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// A real small JPEG.
    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let rgba = vec![200u8; (w * h * 4) as usize];
        vuna_image::encode_jpeg(&rgba, w, h, 80, [255, 255, 255]).unwrap()
    }

    #[test]
    fn a_folder_is_read_once_into_videos_and_photos_in_natural_order() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for name in [
            "IMG_10.jpg",
            "IMG_2.JPG",
            "clip2.mp4",
            "clip10.mp4",
            "notes.txt",
            "._IMG_3.jpg",
            "x.srt",
            "pic.heic",
            // Music is a scope of its own (D-083): no folder listing takes it in.
            "song.mp3",
            "track.flac",
            "book.m4b",
        ] {
            touch(d, name, b"x");
        }
        std::fs::create_dir(d.join("sub.jpg")).unwrap();
        let names = |v: &[PathBuf]| v.iter().map(|p| file_name(p)).collect::<Vec<_>>();

        let both = read_folder(d, MediaKinds::ALL_VISUAL);
        assert_eq!(names(&both.videos), ["clip2.mp4", "clip10.mp4"]);
        let photos: Vec<String> = both.photos.iter().map(|p| file_name(&p.path)).collect();
        assert_eq!(photos, ["IMG_2.JPG", "IMG_10.jpg", "pic.heic"]);
        assert!(both.photos.iter().all(|p| p.size == 1 && p.mtime_ns > 0));

        // Only what the scope asks for is listed: a videos scope never sees a photo, and a
        // photos scope never a video.
        let videos = read_folder(d, MediaKinds::VIDEO);
        assert_eq!(videos.videos.len(), 2);
        assert!(videos.photos.is_empty());
        let photos = read_folder(d, MediaKinds::IMAGE);
        assert!(photos.videos.is_empty());
        assert_eq!(photos.photos.len(), 3);
        // An unreadable folder is an empty one.
        assert!(
            read_folder(&d.join("missing"), MediaKinds::ALL_VISUAL)
                .photos
                .is_empty()
        );
    }

    #[test]
    fn the_head_of_a_big_folder_is_its_first_files_in_name_order_and_only_they_are_stat_ed() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for i in (1..=60).rev() {
            touch(d, &format!("IMG_{i}.jpg"), b"xy");
        }
        for i in 1..=5 {
            touch(d, &format!("clip{i}.mp4"), b"x");
        }
        touch(d, "notes.txt", b"x");
        // Songs are neither listed nor counted.
        for i in 1..=7 {
            touch(d, &format!("a song {i}.mp3"), b"x");
        }
        let names = |files: &FolderFiles| {
            let mut all: Vec<String> = files.videos.iter().map(|p| file_name(p)).collect();
            all.extend(files.photos.iter().map(|p| file_name(&p.path)));
            all.sort_by(|a, b| natural_cmp(a, b));
            all
        };
        let (head, total) = read_folder_head(d, MediaKinds::ALL_VISUAL, 8, 50).unwrap();
        assert_eq!(total, 65);
        // The same eight that the whole listing would put first.
        let whole = read_folder(d, MediaKinds::ALL_VISUAL);
        let mut first: Vec<String> = names(&whole);
        first.truncate(8);
        assert_eq!(names(&head), first);
        assert!(head.photos.iter().all(|p| p.size == 2 && p.mtime_ns > 0));
        // A folder with fewer than `from` files is read whole instead, and so is one that is
        // not larger than the head.
        assert!(read_folder_head(d, MediaKinds::ALL_VISUAL, 8, 66).is_none());
        assert!(read_folder_head(d, MediaKinds::ALL_VISUAL, 65, 1).is_none());
        // Only the kinds wanted are named, and counted.
        let (only, n) = read_folder_head(d, MediaKinds::IMAGE, 5, 10).unwrap();
        assert_eq!((only.photos.len(), only.videos.len(), n), (5, 0, 60));
        assert_eq!(
            only.photos
                .iter()
                .map(|p| file_name(&p.path))
                .collect::<Vec<_>>(),
            [
                "IMG_1.jpg",
                "IMG_2.jpg",
                "IMG_3.jpg",
                "IMG_4.jpg",
                "IMG_5.jpg"
            ]
        );
        assert!(read_folder_head(&d.join("missing"), MediaKinds::ALL_VISUAL, 8, 1).is_none());
    }

    #[test]
    fn photos_are_counted_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        for name in [
            "a.jpg", "b.PNG", "c.mp4", "d.txt", "._e.jpg", "f.gif", "g.mp3", "h.m4a",
        ] {
            touch(tmp.path(), name, b"x");
        }
        assert_eq!(count_photos(tmp.path()), 3);
        assert_eq!(census(tmp.path()), (1, 3, 2));
        assert_eq!(count_photos(&tmp.path().join("missing")), 0);
        assert_eq!(census(&tmp.path().join("missing")), (0, 0, 0));
    }

    fn row(path: &str, size: u64, mtime_ns: i64, taken: Option<i64>) -> ImageEntry {
        ImageEntry {
            path: PathBuf::from(path),
            size,
            mtime_ns,
            meta: ImageMeta {
                width: 400,
                height: 300,
                taken_unix: taken,
                animated: true,
                ..ImageMeta::default()
            },
            sort_key: 0,
        }
    }

    fn file(path: &str, size: u64, mtime_ns: i64) -> PhotoFile {
        PhotoFile {
            path: PathBuf::from(path),
            size,
            mtime_ns,
        }
    }

    #[test]
    fn a_row_counts_only_while_the_file_is_the_one_it_was_scanned_for() {
        let files = [
            file("/v/a.jpg", 10, 100),
            file("/v/b.jpg", 20, 200),
            file("/v/c.jpg", 30, 300),
            file("/v/d.jpg", 40, 400),
        ];
        // The library spells the folder differently (a symlink resolved): names are what match.
        let rows = vec![
            row("/real/a.jpg", 10, 100, Some(5)),
            // The file grew.
            row("/real/b.jpg", 21, 200, None),
            // Touched.
            row("/real/c.jpg", 30, 301, None),
            // d has no row at all; e has a row but no file any more.
            row("/real/e.jpg", 50, 500, None),
        ];
        let (facts, todo) = join_rows(&files, rows);
        assert_eq!(todo, [1, 2, 3]);
        assert!(facts[0].scanned);
        assert_eq!((facts[0].width, facts[0].height), (400, 300));
        assert_eq!(facts[0].taken, Some(5));
        assert!(facts[0].animated);
        // Without a valid row the listing's size and time are all that is known.
        for f in &facts[1..] {
            assert!(!f.scanned);
            assert_eq!((f.width, f.height, f.taken), (0, 0, None));
        }
        assert_eq!((facts[1].size, facts[1].mtime_ns), (20, 200));
    }

    #[test]
    fn the_record_keeps_that_there_is_a_position_and_not_the_position() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.jpg");
        std::fs::write(&path, jpeg(64, 48)).unwrap();
        let f = PhotoFile {
            path: path.clone(),
            size: std::fs::metadata(&path).unwrap().len(),
            mtime_ns: 1,
        };
        let e = scan_file(&f, Path::new("/real"));
        assert_eq!(e.path, Path::new("/real/a.jpg"));
        assert_eq!((e.meta.width, e.meta.height), (64, 48));
        assert!(!e.meta.has_gps);
        assert_eq!(e.meta.format.as_deref(), Some("jpeg"));
        // The struct has no field for a position at all, and the free text is empty.
        assert!(e.meta.exif_json.is_none());
    }

    #[test]
    fn a_file_that_is_no_picture_still_gets_a_row_so_it_is_not_read_again() {
        let tmp = tempfile::tempdir().unwrap();
        let path = touch(tmp.path(), "broken.jpg", b"definitely not a jpeg");
        let f = PhotoFile {
            path,
            size: 21,
            mtime_ns: 7,
        };
        let e = scan_file(&f, Path::new("/real"));
        assert_eq!((e.meta.width, e.meta.height), (0, 0));
        assert_eq!((e.size, e.mtime_ns), (21, 7));
    }

    #[test]
    fn a_scan_fills_the_library_and_the_next_listing_finds_nothing_to_do() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(tmp.path()).unwrap();
        let photos = dir.join("shots");
        std::fs::create_dir(&photos).unwrap();
        for i in 0..5 {
            std::fs::write(photos.join(format!("p{i}.jpg")), jpeg(40 + i, 30)).unwrap();
        }
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let found = read_folder(&photos, MediaKinds::IMAGE);
        let (_, todo) = join_rows(
            &found.photos,
            lib.images_in_folder(&photos, vuna_library::ImageOrder::NewestFirst)
                .unwrap(),
        );
        assert_eq!(todo.len(), 5);

        let wrote = scan_files(&lib, &photos, &found.photos, || true, |_| true);
        assert_eq!(wrote, 5);
        let rows = lib
            .images_in_folder(&photos, vuna_library::ImageOrder::NewestFirst)
            .unwrap();
        assert_eq!(rows.len(), 5);
        // The numbers the listing computes are the numbers the library checks against.
        let again = read_folder(&photos, MediaKinds::IMAGE);
        let (facts, todo) = join_rows(&again.photos, rows);
        assert!(todo.is_empty());
        assert!(facts.iter().all(|f| f.scanned && f.height == 30));
        for f in &again.photos {
            assert!(
                lib.image_scan(&f.path, f.size, f.mtime_ns)
                    .unwrap()
                    .is_some(),
                "{}",
                f.path.display()
            );
        }

        // A changed file is to be scanned again.
        std::fs::write(photos.join("p0.jpg"), jpeg(100, 80)).unwrap();
        let changed = read_folder(&photos, MediaKinds::IMAGE);
        let (_, todo) = join_rows(
            &changed.photos,
            lib.images_in_folder(&photos, vuna_library::ImageOrder::NewestFirst)
                .unwrap(),
        );
        assert_eq!(todo, [0]);
    }

    #[test]
    fn the_scan_stops_when_the_page_moves_on_and_leaves_out_what_may_not_be_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(tmp.path()).unwrap();
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let files: Vec<PhotoFile> = (0..6)
            .map(|i| {
                let p = dir.join(format!("p{i}.jpg"));
                std::fs::write(&p, jpeg(32, 24)).unwrap();
                PhotoFile {
                    path: p,
                    size: 1,
                    mtime_ns: 1,
                }
            })
            .collect();
        // The page moves on after two files.
        let asked = std::cell::Cell::new(0);
        let wrote = scan_files(
            &lib,
            &dir,
            &files,
            || {
                asked.set(asked.get() + 1);
                asked.get() <= 2
            },
            |_| true,
        );
        assert_eq!(wrote, 2);
        // A file the gate refuses is not read (a card the user did not open), and not recorded.
        let wrote = scan_files(&lib, &dir, &files, || true, |p| !p.ends_with("p3.jpg"));
        assert_eq!(wrote, 5);
        let rows = lib
            .images_in_folder(&dir, vuna_library::ImageOrder::NewestFirst)
            .unwrap();
        assert_eq!(rows.len(), 5);
        assert!(!rows.iter().any(|r| r.path.ends_with("p3.jpg")));
    }

    #[test]
    fn the_photos_the_window_shows_are_scanned_first_and_each_batch_is_told() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(tmp.path()).unwrap();
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let total = BATCH * 2 + 50;
        let files: Vec<PhotoFile> = (0..total)
            .map(|i| {
                let p = dir.join(format!("p{i:04}.jpg"));
                std::fs::write(&p, jpeg(32, 24)).unwrap();
                PhotoFile {
                    path: p,
                    size: 1,
                    mtime_ns: 1,
                }
            })
            .collect();
        // The window shows the last photos: they are the most urgent.
        let rank = |p: &Path| 10_000 - file_name(p)[1..5].parse::<usize>().unwrap();
        let mut told: Vec<Vec<Scanned>> = Vec::new();
        let mut progress = |batch: Vec<Scanned>| told.push(batch);
        let wrote = scan_files_with(
            &lib,
            &dir,
            None,
            &files,
            || true,
            |_| true,
            &mut Hooks {
                rank: Some(&rank),
                progress: Some(&mut progress),
            },
        );
        assert_eq!(wrote, total);
        // Three batches; the one with the last files came first, the one with the first last.
        assert_eq!(told.len(), 3);
        assert_eq!(told[0].len(), 50);
        assert_eq!(told[0][0].path, files[BATCH * 2].path);
        assert_eq!(told[2][0].path, files[0].path);
        // What was told is what was found: a real size, and the file's own listing facts.
        let first = &told[0][0].facts;
        assert_eq!((first.width, first.height), (32, 24));
        assert!(first.scanned && first.size == 1 && first.mtime_ns == 1);
        // Everything is in the library once, whatever the order.
        let rows = lib
            .images_in_folder(&dir, vuna_library::ImageOrder::NewestFirst)
            .unwrap();
        assert_eq!(rows.len(), total);
        // Without a rank the files go in the order given.
        let mut order = Vec::new();
        let mut progress = |batch: Vec<Scanned>| order.push(batch[0].path.clone());
        scan_files_with(
            &lib,
            &dir,
            None,
            &files,
            || true,
            |_| true,
            &mut Hooks {
                rank: None,
                progress: Some(&mut progress),
            },
        );
        assert_eq!(
            order,
            [&files[0], &files[BATCH], &files[BATCH * 2]].map(|f| f.path.clone())
        );
    }

    #[test]
    fn many_rows_are_written_in_more_than_one_transaction() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(tmp.path()).unwrap();
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let one = jpeg(16, 16);
        let files: Vec<PhotoFile> = (0..BATCH * 2 + 17)
            .map(|i| {
                let p = dir.join(format!("p{i:04}.jpg"));
                std::fs::write(&p, &one).unwrap();
                PhotoFile {
                    path: p,
                    size: one.len() as u64,
                    mtime_ns: 3,
                }
            })
            .collect();
        let wrote = scan_files(&lib, &dir, &files, || true, |_| true);
        assert_eq!(wrote, files.len());
        assert_eq!(lib.image_count_in_folder(&dir).unwrap(), files.len());
    }
}
