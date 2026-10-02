//! Data for the Home side of the app (sidebar pages): recent videos, recent folders, the full
//! history and a folder's videos. Built on worker threads; thumbnails are filled in afterwards.

use crate::folder::media_tree;
use crate::folder::{MediaKinds, canonical, file_name, now_secs, stem_title, videos_in};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vuna_core::{BrowseKind, MediaId};
use vuna_library::{Library, SearchFilter};

/// Cards in Home's "recently watched" row.
pub const RECENT_CARDS: usize = 6;
/// Recent folders on Home, and videos shown per folder before "more".
pub const HOME_FOLDERS: usize = 4;
pub const FOLDER_PREVIEW: usize = 5;
/// Folders in Home's "next episodes" row (D-044).
pub const NEXT_UP_CARDS: usize = 8;
/// A video counts as watched to the end from this fraction of its length.
const FINISHED_FRACTION: f64 = 0.9;
/// Only folders where something was finished within this many days get a next episode.
const NEXT_UP_DAYS: i64 = 30;
/// History page size.
pub const HISTORY_PAGE: usize = 60;
/// Favorites shown at once.
pub const LIST_PAGE: usize = 500;
/// Favorites in the Library page's strip (it shows one row of them).
pub const LIBRARY_STRIP: usize = 12;
/// How long a folder page may spend finding out which subfolders hold media (D-081). A
/// folder still unknown after it is shown.
const PAGE_SCAN_TIME: Duration = Duration::from_millis(1500);
/// Columns of a subfolder tile's name; a longer chain is cut in the middle.
const TILE_LABEL_WIDTH: usize = 40;
/// The subfolder tiles of a folder page on a removable volume whose contents are read.
const DEVICE_TILE_LIMIT: usize = 60;

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Home,
    History,
    Folder(PathBuf),
    Favorites,
    Playlist(i64),
    /// Playlists (managed here), the queue, favorites and history at a glance.
    Library,
    /// Groups of identical files and what can be freed by trashing the extra copies (D-069).
    /// Its data is not in `HomeData`: it comes from the scan (`dupes`).
    Duplicates,
    /// Search results for what's typed in the title bar's search box (`/`), narrowed and
    /// ordered by the filter (D-059). Both belong to the page, so back and forward and tab
    /// switches keep them.
    Search(String, SearchFilter),
}

impl Page {
    /// The kind of page, as `get_status` reports it.
    pub fn browse_kind(&self) -> BrowseKind {
        match self {
            Page::Home => BrowseKind::Home,
            Page::History => BrowseKind::History,
            Page::Folder(_) => BrowseKind::Folder,
            Page::Favorites => BrowseKind::Favorites,
            Page::Playlist(_) => BrowseKind::Playlist,
            Page::Library => BrowseKind::Library,
            Page::Duplicates => BrowseKind::Duplicates,
            Page::Search(..) => BrowseKind::Search,
        }
    }

    /// The number the tab strip and the tab card draw the page's icon by (see
    /// `browse::kind_code`; 0 is a video tab).
    pub fn kind(&self) -> i32 {
        crate::browse::kind_code(Some(self.browse_kind()))
    }

    /// The page the sidebar entry `nav` opens (the `home-nav` callback and the "open in new
    /// tab" menu of the sidebar share the numbers; the odd ones are the entries' outlined
    /// icons). Anything else is Home.
    pub fn from_nav(nav: i32) -> Page {
        match nav {
            1 => Page::History,
            3 => Page::Favorites,
            5 => Page::Library,
            7 => Page::Duplicates,
            _ => Page::Home,
        }
    }
}

/// How a folder page orders its videos (subfolders are always by name). Remembered per folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderSort {
    /// Natural order, "ep2" before "ep10".
    #[default]
    Name,
    /// Last modified, newest first.
    Newest,
    /// Largest first.
    Size,
    /// Longest first; videos whose length vuna doesn't know yet go last.
    Length,
    /// Last modified, oldest first. Only the player's side panel offers it (D-060); the folder
    /// page has no chip for it.
    Oldest,
    /// A random order made when the user picks it and kept for the session (D-094).
    Shuffle,
    /// Date taken, newest first (D-112). Photos go by the date in the file, and by the
    /// modification time without one; videos go by the modification time. The chip exists only
    /// where photos are shown.
    Taken,
}

impl FolderSort {
    /// In the order of the chips on the folder page.
    pub const ALL: [FolderSort; 7] = [
        FolderSort::Name,
        FolderSort::Newest,
        FolderSort::Size,
        FolderSort::Length,
        FolderSort::Oldest,
        FolderSort::Shuffle,
        FolderSort::Taken,
    ];

    /// The sort a page of `kinds` really uses. Date taken means the newest first for videos,
    /// so where there are no photos it is that order (and its chip, which is not shown there,
    /// is not lit).
    pub fn within(self, kinds: crate::folder::MediaKinds) -> FolderSort {
        if self == FolderSort::Taken && !kinds.has_images() {
            FolderSort::Newest
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct VideoEntry {
    pub path: PathBuf,
    /// Known for videos vuna has opened; computed lazily for others (for thumbnails).
    pub media: Option<MediaId>,
    pub title: String,
    pub folder: String,
    pub duration: Option<f64>,
    /// Watched fraction 0..1.
    pub progress: f32,
    pub resume: Option<f64>,
    pub thumb_time: Option<f64>,
    pub thumbnail: Option<PathBuf>,
    /// Marked "not interested" (D-034): shown dimmed where it is still listed.
    pub not_interested: bool,
    /// How many places hold this exact file (D-069): 0 when the scan knows of no duplicate,
    /// else the number of copies. A card says "in 2 places" from 2 on.
    pub copies: usize,
}

impl VideoEntry {
    /// Just the path; [`complete_entry`] fills in the rest.
    pub fn bare(path: &Path) -> Self {
        VideoEntry {
            path: path.to_path_buf(),
            ..Self::default()
        }
    }
}

/// The videos marked "not interested" (D-034), read once per load: by fingerprint, and by
/// every path vuna knows them at (a folder listing has no fingerprints).
#[derive(Default)]
pub struct NotInterested {
    media: HashSet<MediaId>,
    paths: HashSet<PathBuf>,
}

impl NotInterested {
    pub fn load(lib: &Library) -> Self {
        NotInterested {
            media: lib
                .not_interested()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            paths: lib
                .not_interested_paths()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        }
    }

    pub fn has_media(&self, media: &MediaId) -> bool {
        self.media.contains(media)
    }

    /// `path` is a known path of a marked video. The library records canonical paths (real
    /// case, no symlinked folder in between), so the file is looked up in its folder's
    /// canonical form too. Nothing is read from the file.
    pub fn has_path(&self, path: &Path) -> bool {
        match path.parent() {
            Some(dir) => self.in_folder(dir, &[path.to_path_buf()])[0],
            None => self.paths.contains(path),
        }
    }

    /// Which of `files` (all in `dir`) are marked, with one canonicalization of the folder.
    pub fn in_folder(&self, dir: &Path, files: &[PathBuf]) -> Vec<bool> {
        if self.paths.is_empty() {
            return vec![false; files.len()];
        }
        let real = canonical(dir);
        files
            .iter()
            .map(|p| {
                self.paths.contains(p)
                    || p.file_name()
                        .is_some_and(|name| self.paths.contains(&real.join(name)))
            })
            .collect()
    }

    pub fn has_entry(&self, e: &VideoEntry) -> bool {
        e.media.as_ref().is_some_and(|m| self.has_media(m)) || self.has_path(&e.path)
    }
}

#[derive(Clone, Debug)]
pub struct FolderSection {
    pub path: PathBuf,
    pub name: String,
    pub videos: Vec<VideoEntry>,
    pub total: usize,
}

/// A subfolder on a folder page: counts and the first video (its thumbnail is the cover).
#[derive(Clone, Debug)]
pub struct SubfolderEntry {
    pub path: PathBuf,
    pub name: String,
    pub videos: usize,
    pub folders: usize,
    pub cover: Option<VideoEntry>,
    /// Whether `videos` and `cover` were read. A folder page on a removable volume reads only
    /// the first [`DEVICE_TILE_LIMIT`] subfolders, so a slow drive with hundreds of folders
    /// stays quick (D-085); the others are listed by name.
    pub counted: bool,
}

/// How many of a playlist's videos its Library tile shows (cover plus two sheets behind it).
pub const PLAYLIST_PREVIEW: usize = 3;

#[derive(Default, Clone, Debug)]
pub struct HomeData {
    /// The page this was loaded for (the page's own lists belong to it).
    pub page: Page,
    pub recent: Vec<VideoEntry>,
    /// Home: for each folder where an episode was watched to the end lately, the next one
    /// (D-044), newest activity first.
    pub next_up: Vec<VideoEntry>,
    pub folders: Vec<FolderSection>,
    /// Folders the user added with "Open folder" (sidebar).
    pub saved: Vec<(PathBuf, String)>,
    /// The user's playlists (sidebar, Library), in the user's order.
    pub playlists: Vec<vuna_library::Playlist>,
    /// Library page: each playlist's first [`PLAYLIST_PREVIEW`] videos (the cover and the two
    /// sheets behind it), parallel to `playlists`.
    pub playlist_covers: Vec<Vec<VideoEntry>>,
    /// Library page: how many favorites there are (`page_videos` holds only the newest).
    pub favorites_total: usize,
    /// OS folders offered for the sidebar (Downloads, Desktop, Videos) that aren't saved yet:
    /// names only, nothing in them is read until the user picks one. Shown on an empty Home
    /// and in the sidebar's "add a folder" menu.
    pub suggested: Vec<(PathBuf, String)>,
    /// The videos of the page being shown (History, a folder, Favorites, a playlist; the
    /// newest favorites on the Library page).
    pub page_videos: Vec<VideoEntry>,
    /// A folder page's subfolders (unreadable ones left out).
    pub page_folders: Vec<SubfolderEntry>,
    /// Search page: what the results say about the whole match (D-059).
    pub search: crate::search::SearchSummary,
    /// Bumped on every change, so the UI only rebuilds its lists when something changed.
    pub version: u64,
}

impl HomeData {
    /// Blocking (database + directory listings): call on a worker thread. `sort` orders a
    /// folder page's videos. With `tidy` a folder page leaves out the subfolders without media
    /// of `kinds` and shows single-child chains as one tile (D-081).
    pub fn load(
        lib: &Library,
        page: &Page,
        sort: FolderSort,
        tidy: bool,
        kinds: MediaKinds,
    ) -> Self {
        // Which volumes are removable must be known before any folder is listed (D-084).
        crate::volumes::wait_ready(crate::volumes::READY_WAIT);
        let hidden = NotInterested::load(lib);
        // Home leaves out what the user marked not interested; the Library page's history
        // strip is a record, so it keeps them, dimmed.
        let history_strip = *page == Page::Library;
        let recent = known_entries(
            lib,
            lib.history(RECENT_CARDS * 3 + hidden.media.len(), 0)
                .unwrap_or_default(),
        )
        .into_iter()
        .map(|mut e| {
            e.not_interested = hidden.has_entry(&e);
            e
        })
        .filter(|e| history_strip || !e.not_interested)
        .take(RECENT_CARDS)
        .collect();
        let section = |path: PathBuf| {
            let mut files = videos_in(&path);
            let mut marked = hidden.in_folder(&path, &files).into_iter();
            files.retain(|_| !marked.next().unwrap_or(false));
            FolderSection {
                name: file_name(&path),
                total: files.len(),
                videos: files
                    .iter()
                    .take(FOLDER_PREVIEW)
                    .map(|p| file_entry(p))
                    .collect(),
                path,
            }
        };
        let saved: Vec<(PathBuf, String)> = lib
            .saved_folders()
            .unwrap_or_default()
            .into_iter()
            .map(|f| (f.path.clone(), file_name(&f.path)))
            .collect();
        // Folders watched from recently, then the saved ones (so a folder just added shows
        // up on Home before anything in it was played).
        let mut folders: Vec<FolderSection> = Vec::new();
        let candidates = lib
            .recent_folders(HOME_FOLDERS)
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.path)
            .chain(
                saved
                    .iter()
                    .map(|(p, _)| p.clone())
                    .filter(|p| !lib.is_folder_hidden(p).unwrap_or(false)),
            );
        // Folders on a removable volume are listed only when the user saved them: a folder
        // watched from once must not spin up a stick on Home.
        let opted: Vec<PathBuf> = saved.iter().map(|(p, _)| p.clone()).collect();
        for path in candidates {
            if folders.len() >= HOME_FOLDERS {
                break;
            }
            if folders.iter().any(|f| f.path == path)
                || !crate::volumes::auto_scan_allowed(&path, &opted)
                || !path.is_dir()
            {
                continue;
            }
            let s = section(path);
            if s.total > 0 {
                folders.push(s);
            }
        }
        let next_up = if *page == Page::Home {
            next_up(lib, &hidden, &opted)
        } else {
            Vec::new()
        };
        let playlists = lib.playlists().unwrap_or_default();
        let suggested = unsaved(suggested_folders(), &saved);
        let (mut playlist_covers, mut favorites_total) = (Vec::new(), 0);
        if *page == Page::Library {
            playlist_covers = playlists
                .iter()
                .map(|p| {
                    let items = lib.playlist_items(p.id).unwrap_or_default();
                    let first: Vec<_> = items
                        .into_iter()
                        .filter(|k| k.path.is_file())
                        .take(PLAYLIST_PREVIEW)
                        .collect();
                    known_entries(lib, first)
                })
                .collect();
        }
        let mut search = crate::search::SearchSummary::default();
        let page_videos = match page {
            Page::Home => Vec::new(),
            Page::History => {
                let mut videos =
                    known_entries(lib, lib.history(HISTORY_PAGE, 0).unwrap_or_default());
                for e in &mut videos {
                    e.not_interested = hidden.has_entry(e);
                }
                videos
            }
            Page::Folder(dir) => folder_videos(lib, dir, sort, &hidden),
            Page::Favorites => known_entries(lib, lib.favorites(LIST_PAGE, 0).unwrap_or_default()),
            Page::Playlist(id) => known_entries(lib, lib.playlist_items(*id).unwrap_or_default()),
            Page::Duplicates => Vec::new(),
            Page::Library => {
                let favorites: Vec<_> = lib
                    .favorites(LIST_PAGE, 0)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|k| k.path.is_file())
                    .collect();
                favorites_total = favorites.len();
                known_entries(lib, favorites.into_iter().take(LIBRARY_STRIP).collect())
            }
            Page::Search(query, filter) => {
                let roots: Vec<PathBuf> = saved.iter().map(|(p, _)| p.clone()).collect();
                // Marked ones last, dimmed (still found: the user may be looking for one),
                // unless the filter leaves them out.
                let (videos, summary) = crate::search::results(lib, query, filter, &roots);
                search = summary;
                videos
            }
        };
        let page_folders = match page {
            Page::Folder(dir) => {
                // Judged here, before the page is delivered, so its tiles do not jump around:
                // a folder that holds a video of its own needs no search, and a search is
                // bounded, and the whole page has a time budget too (see `media_tree`).
                let deadline = Instant::now() + PAGE_SCAN_TIME;
                let removable = crate::volumes::is_removable_path(dir);
                media_tree::page_entries(dir, tidy, kinds, deadline)
                    .into_iter()
                    .enumerate()
                    .map(|(n, chain)| {
                        if removable && n >= DEVICE_TILE_LIMIT {
                            return SubfolderEntry {
                                name: chain.label(TILE_LABEL_WIDTH),
                                videos: 0,
                                folders: chain.folders,
                                cover: None,
                                path: chain.deepest,
                                counted: false,
                            };
                        }
                        let videos = videos_in(&chain.deepest);
                        // The cover is a video the user still wants to see, if there is one.
                        let marked = hidden.in_folder(&chain.deepest, &videos);
                        let cover = videos
                            .iter()
                            .zip(&marked)
                            .find(|(_, m)| !**m)
                            .map(|(p, _)| p)
                            .or(videos.first());
                        SubfolderEntry {
                            name: chain.label(TILE_LABEL_WIDTH),
                            videos: videos.len(),
                            folders: chain.folders,
                            cover: cover.map(|p| file_entry(p)),
                            path: chain.deepest,
                            counted: true,
                        }
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        let mut data = HomeData {
            page: page.clone(),
            recent,
            next_up,
            folders,
            saved,
            playlists,
            playlist_covers,
            favorites_total,
            suggested,
            page_videos,
            page_folders,
            search,
            version: 0,
        };
        crate::dupes::annotate(data.all_entries_mut());
        // A folder page lists the copies inside it once (D-069).
        if let Page::Folder(_) = page {
            data.page_videos = crate::dupes::collapse(std::mem::take(&mut data.page_videos));
        }
        data
    }

    /// Every entry of every list. The page's own entries come first, so its thumbnails are
    /// made first.
    pub fn all_entries_mut(&mut self) -> impl Iterator<Item = &mut VideoEntry> {
        self.page_folders
            .iter_mut()
            .filter_map(|f| f.cover.as_mut())
            .chain(self.playlist_covers.iter_mut().flatten())
            .chain(self.page_videos.iter_mut())
            .chain(self.recent.iter_mut())
            .chain(self.next_up.iter_mut())
            .chain(self.folders.iter_mut().flat_map(|f| f.videos.iter_mut()))
    }
}

/// Home's "next episodes" (D-044): one video per folder where a video was watched to the end (or
/// nearly) in the last [`NEXT_UP_DAYS`] days, at most [`NEXT_UP_CARDS`], the folder with the
/// latest activity first. Blocking (database and directory listings).
fn next_up(lib: &Library, hidden: &NotInterested, opted: &[PathBuf]) -> Vec<VideoEntry> {
    let finished = lib
        .finished_paths(FINISHED_FRACTION, 2000)
        .unwrap_or_default();
    let since = now_secs() - NEXT_UP_DAYS * 24 * 3600;
    // Per folder: the video finished last (the rows come newest first), and every finished one.
    struct Folder {
        last: PathBuf,
        at: i64,
        finished: HashSet<PathBuf>,
    }
    let mut order: Vec<PathBuf> = Vec::new();
    let mut folders: HashMap<PathBuf, Folder> = HashMap::new();
    for (path, at) in finished {
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            continue;
        };
        folders
            .entry(dir.clone())
            .or_insert_with(|| {
                order.push(dir);
                Folder {
                    last: path.clone(),
                    at,
                    finished: HashSet::new(),
                }
            })
            .finished
            .insert(path);
    }
    let mut out = Vec::new();
    for dir in order {
        if out.len() >= NEXT_UP_CARDS {
            break;
        }
        let folder = &folders[&dir];
        if folder.at < since || lib.is_folder_hidden(&dir).unwrap_or(false) {
            continue;
        }
        // Listing the folder and opening its next file would wake a removable volume.
        if !crate::volumes::auto_scan_allowed(&dir, opted) {
            continue;
        }
        let files = videos_in(&dir);
        let marked = hidden.in_folder(&dir, &files);
        let Some(next) = next_after(&files, &folder.last, &folder.finished, &marked) else {
            continue;
        };
        // Not readable (no permission, a drive that went away): leave the folder out.
        if std::fs::File::open(&next).is_err() {
            continue;
        }
        out.push(file_entry(&next));
    }
    out
}

/// The first of `files` (in natural order) after `last` that is not among the `finished` ones
/// and not `marked` not interested. `None` when `last` is not listed (it moved) or nothing
/// follows it.
fn next_after(
    files: &[PathBuf],
    last: &Path,
    finished: &HashSet<PathBuf>,
    marked: &[bool],
) -> Option<PathBuf> {
    let marked: HashSet<&Path> = files
        .iter()
        .zip(marked)
        .filter(|(_, m)| **m)
        .map(|(f, _)| f.as_path())
        .collect();
    crate::folder::next_after(files, last, |p| finished.contains(p) || marked.contains(p))
}

/// The folders from the saved folder that contains `dir` down to `dir` itself: the folder
/// page's breadcrumb. Never above a saved folder (browsing stays inside what the user added);
/// a folder outside every saved one is just itself. With saved folders inside saved folders,
/// the outermost one is the root, so the way back up stays open.
pub fn breadcrumb(dir: &Path, saved: &[PathBuf]) -> Vec<PathBuf> {
    let Some(root) = saved
        .iter()
        .filter(|r| dir.starts_with(r))
        .min_by_key(|r| r.components().count())
    else {
        return vec![dir.to_path_buf()];
    };
    let mut crumbs = vec![root.clone()];
    let mut at = root.clone();
    if let Ok(rest) = dir.strip_prefix(root) {
        for part in rest.components() {
            at.push(part);
            crumbs.push(at.clone());
        }
    }
    crumbs
}

/// The user's standard folders that exist (only checked for existence, not listed).
fn suggested_folders() -> Vec<(PathBuf, String)> {
    let Some(dirs) = directories::UserDirs::new() else {
        return Vec::new();
    };
    let home = dirs.home_dir().to_path_buf();
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    for dir in [dirs.download_dir(), dirs.desktop_dir(), dirs.video_dir()]
        .into_iter()
        .flatten()
    {
        // XDG falls back to the home folder when a folder isn't set up.
        if *dir == home || !dir.is_dir() || out.iter().any(|(p, _)| p == dir) {
            continue;
        }
        out.push((dir.to_path_buf(), file_name(dir)));
    }
    out
}

/// `suggested` without the folders already in the sidebar.
fn unsaved(
    suggested: Vec<(PathBuf, String)>,
    saved: &[(PathBuf, String)],
) -> Vec<(PathBuf, String)> {
    suggested
        .into_iter()
        .filter(|(p, _)| !saved.iter().any(|(s, _)| s == p))
        .collect()
}

pub fn known_entries(lib: &Library, known: Vec<vuna_library::KnownMedia>) -> Vec<VideoEntry> {
    known
        .into_iter()
        // Files that moved or live on a disconnected drive are skipped.
        .filter(|k| k.path.is_file())
        .map(|k| {
            let record = lib.playback(&k.media).ok().flatten();
            let duration = record.as_ref().and_then(|r| r.duration).or(k.duration);
            let progress = match (&record, duration) {
                (Some(r), Some(d)) if d > 0.0 => (r.position / d).clamp(0.0, 1.0) as f32,
                _ => 0.0,
            };
            let thumb_time = crate::thumbs::pick_time(k.thumbnail_time, duration);
            VideoEntry {
                thumbnail: crate::thumbs::path_for(&k.media, thumb_time).filter(|p| p.is_file()),
                thumb_time: Some(thumb_time),
                title: crate::folder::title_or_name(&k.title, &k.path),
                folder: k.path.parent().map(file_name).unwrap_or_default(),
                duration,
                progress,
                resume: record.as_ref().and_then(vuna_core::resume_position),
                media: Some(k.media),
                path: k.path,
                ..VideoEntry::default()
            }
        })
        .collect()
}

/// A folder page's videos in the chosen order (ties keep the natural name order), the ones
/// marked not interested gathered at the end in the same order.
fn folder_videos(
    lib: &Library,
    dir: &Path,
    sort: FolderSort,
    hidden: &NotInterested,
) -> Vec<VideoEntry> {
    let files = videos_in(dir);
    let marked = hidden.in_folder(dir, &files);
    let mut entries: Vec<VideoEntry> = files
        .iter()
        .zip(marked)
        .map(|(p, m)| VideoEntry {
            not_interested: m,
            ..file_entry(p)
        })
        .collect();
    if sort == FolderSort::Length {
        let lengths = crate::folder::KnownLengths::load(lib, dir);
        for e in &mut entries {
            e.duration = lengths.get(&e.path);
        }
    }
    crate::folder::sort_items(&mut entries, dir, |e| &e.path, |e| e.duration, |_| None, sort);
    // Stable: each part keeps the chosen order.
    entries.sort_by_key(|e| e.not_interested);
    entries
}

/// A file in a folder listing. Only what's cheap now; the fingerprint (for thumbnails and
/// progress) is computed later on the thumbnail worker.
pub fn file_entry(path: &Path) -> VideoEntry {
    VideoEntry {
        title: stem_title(path),
        folder: path.parent().map(file_name).unwrap_or_default(),
        ..VideoEntry::bare(path)
    }
}

/// The videos the search box suggests for `query` (D-053): the first `max` results of the
/// search behind the results page, in the same order (videos vuna knows, newest first, then
/// files from the sidebar folders), with the ones marked "not interested" last. Files that
/// are gone are not among them. Blocking (the database, and once a walk of the sidebar
/// folders): call on a worker. Thumbnails are only those already made.
pub fn suggestions(lib: &Library, query: &str, roots: &[PathBuf], max: usize) -> Vec<VideoEntry> {
    enum Hit {
        Known(vuna_library::KnownMedia),
        File(PathBuf),
    }
    let found = crate::search::find(lib, query, roots);
    let hidden = NotInterested::load(lib);
    let mut hits: Vec<(bool, Hit)> = found
        .known
        .into_iter()
        .map(|k| {
            (
                hidden.has_media(&k.media) || hidden.has_path(&k.path),
                Hit::Known(k),
            )
        })
        .chain(
            found
                .files
                .into_iter()
                .map(|p| (hidden.has_path(&p), Hit::File(p))),
        )
        .collect();
    // Stable: each part keeps the order of the results page.
    hits.sort_by_key(|(marked, _)| *marked);
    hits.truncate(max);
    hits.into_iter()
        .filter_map(|(marked, hit)| {
            let mut entry = match hit {
                Hit::Known(k) => known_entries(lib, vec![k]).pop()?,
                Hit::File(p) => file_entry(&p),
            };
            // A video without a title of its own is named by its file, like the ones found in
            // the folders: without the extension.
            if entry.title == file_name(&entry.path) {
                entry.title = stem_title(&entry.path);
            }
            entry.not_interested = marked;
            Some(entry)
        })
        .collect()
}

/// Fills in what `file_entry` skipped: fingerprint, progress and the thumbnail (blocking).
pub fn complete_entry(lib: &Library, e: &mut VideoEntry) {
    complete_entry_if(lib, e, true);
}

/// [`complete_entry`], but the file is read only when `read` is true. The callers decide with
/// `volumes::auto_scan_allowed` (or `allowed_on_page`): a file on a removable volume is not
/// read on its own unless its folder is saved or its page is open (D-084). What the entry
/// already holds (a cached thumbnail) stays.
pub fn complete_entry_if(lib: &Library, e: &mut VideoEntry, read: bool) {
    if !read {
        return;
    }
    // An eject waits for this read to end.
    let _reading = crate::volumes::read_guard(&e.path);
    if e.media.is_none() {
        e.media = vuna_library::fingerprint(&e.path).ok();
        if let Some(id) = &e.media
            && let Ok(Some(rec)) = lib.playback(id)
            && let Some(d) = rec.duration
        {
            e.duration = Some(d);
            e.progress = (rec.position / d).clamp(0.0, 1.0) as f32;
        }
        if let Some(id) = &e.media {
            e.thumb_time = Some(crate::thumbs::pick_time(
                lib.thumbnail_time(id).ok().flatten(),
                e.duration,
            ));
        }
    }
    if e.thumbnail.is_none()
        && let (Some(id), Some(t)) = (&e.media, e.thumb_time)
    {
        e.thumbnail = crate::thumbs::ensure(id, &e.path, t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_put_marked_videos_last_and_skip_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(dir.join("Clips")).unwrap();
        let clips = dunce::canonicalize(dir.join("Clips")).unwrap();
        for name in ["a-one.mp4", "b-two.mp4", "c-three.mp4"] {
            std::fs::write(clips.join(name), b"x").unwrap();
        }
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let (a, b, gone) = (MediaId::v1(1, 1), MediaId::v1(2, 2), MediaId::v1(3, 3));
        lib.record_open(&a, &clips.join("a-one.mp4"), "", None)
            .unwrap();
        lib.record_open(&b, &clips.join("b-two.mp4"), "", None)
            .unwrap();
        // Known, but the file is gone.
        lib.record_open(&gone, &clips.join("d-four.mp4"), "", None)
            .unwrap();
        lib.set_not_interested(&a, true).unwrap();

        let found = suggestions(&lib, "-", std::slice::from_ref(&clips), 5);
        let names: Vec<String> = found.iter().map(|e| e.title.clone()).collect();
        // Known videos first (newest first), then the file only found in the folder, and the
        // marked video last of all; the missing file is not there.
        assert_eq!(names, ["b-two", "c-three", "a-one"].map(String::from));
        assert!(found[2].not_interested && !found[0].not_interested);
        // Only as many as asked for, and nothing for words that match nothing.
        assert_eq!(
            suggestions(&lib, "-", std::slice::from_ref(&clips), 2).len(),
            2
        );
        assert!(suggestions(&lib, "zzz", std::slice::from_ref(&clips), 5).is_empty());
    }

    /// D-084: Home lists folders on a removable volume only when the user saved them.
    #[test]
    fn home_rows_skip_removable_volumes_unless_their_folder_is_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        for sub in ["stick/seen", "stick/kept", "disk/seen"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        for (i, f) in ["stick/seen/a.mp4", "stick/kept/b.mp4", "disk/seen/c.mp4"]
            .into_iter()
            .enumerate()
        {
            std::fs::write(root.join(f), b"x").unwrap();
            lib.record_open(&MediaId::v1(1, i as u128 + 1), &root.join(f), "", None)
                .unwrap();
        }
        lib.save_folder(&root.join("stick/kept")).unwrap();
        let stick = root.join("stick");
        let source = vuna_volumes::FakeSource::with_volumes(vec![crate::volumes::test_volume(
            "uuid:S",
            "stick",
            &stick.to_string_lossy(),
        )]);
        crate::volumes::install_for_test(&source);

        let data = HomeData::load(
            &lib,
            &Page::Home,
            FolderSort::Name,
            true,
            crate::folder::MediaKinds::VIDEO,
        );
        let mut shown: Vec<PathBuf> = data
            .folders
            .iter()
            .map(|f| f.path.strip_prefix(&root).unwrap().to_path_buf())
            .collect();
        shown.sort();
        // The folder watched from on the stick is left out; the saved one and the disk stay.
        assert_eq!(
            shown,
            [PathBuf::from("disk/seen"), PathBuf::from("stick/kept")]
        );
    }

    #[test]
    fn breadcrumb_starts_at_the_saved_folder() {
        let saved = vec![
            PathBuf::from("/v/courses"),
            PathBuf::from("/v/courses/a/deep"),
        ];
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            breadcrumb(&p("/v/courses/a/b"), &saved),
            [p("/v/courses"), p("/v/courses/a"), p("/v/courses/a/b")]
        );
        assert_eq!(breadcrumb(&p("/v/courses"), &saved), [p("/v/courses")]);
        // A saved folder inside another one: the outer one is the root.
        assert_eq!(
            breadcrumb(&p("/v/courses/a/deep/x"), &saved),
            [
                p("/v/courses"),
                p("/v/courses/a"),
                p("/v/courses/a/deep"),
                p("/v/courses/a/deep/x")
            ]
        );
        // Outside every saved folder, and a name that merely starts the same way.
        assert_eq!(breadcrumb(&p("/v/other"), &saved), [p("/v/other")]);
        assert_eq!(breadcrumb(&p("/v/courses2"), &saved), [p("/v/courses2")]);
    }

    #[test]
    fn next_episode_skips_watched_and_not_interested() {
        let files: Vec<PathBuf> = ["ep1", "ep2", "ep9", "ep10", "ep11", "ep12"]
            .iter()
            .map(|n| PathBuf::from(format!("/s/{n}.mp4")))
            .collect();
        let set = |names: &[usize]| -> HashSet<PathBuf> {
            names.iter().map(|&i| files[i].clone()).collect()
        };
        let none = vec![false; files.len()];
        // ep9 finished: ep10 is next (files are in natural order).
        assert_eq!(
            next_after(&files, &files[2], &set(&[0, 1, 2]), &none),
            Some(files[3].clone())
        );
        // ep10 finished before, ep11 marked: ep12.
        let mut marked = none.clone();
        marked[4] = true;
        assert_eq!(
            next_after(&files, &files[2], &set(&[2, 3]), &marked),
            Some(files[5].clone())
        );
        // The last file finished, or a finished file that moved away: nothing.
        assert_eq!(next_after(&files, &files[5], &set(&[5]), &none), None);
        assert_eq!(
            next_after(&files, Path::new("/s/gone.mp4"), &set(&[]), &none),
            None
        );
        // Everything after is watched.
        assert_eq!(next_after(&files, &files[3], &set(&[3, 4, 5]), &none), None);
    }

    #[test]
    fn longest_first_and_unknown_lengths_last() {
        let entry = |name: &str, d: Option<f64>| VideoEntry {
            duration: d,
            ..VideoEntry::bare(Path::new(name))
        };
        let mut v = vec![
            entry("a", None),
            entry("b", Some(60.0)),
            entry("c", None),
            entry("d", Some(600.0)),
        ];
        crate::folder::sort_items(
            &mut v,
            Path::new(""),
            |e| &e.path,
            |e| e.duration,
            |_| None,
            FolderSort::Length,
        );
        let names: Vec<_> = v.iter().map(|e| e.path.to_str().unwrap()).collect();
        assert_eq!(names, ["d", "b", "a", "c"]);
    }

    #[test]
    fn folder_sort_is_saved_by_name() {
        assert_eq!(
            serde_json::to_string(&FolderSort::Newest).unwrap(),
            "\"newest\""
        );
    }

    #[test]
    fn the_sorts_keep_their_numbers_and_are_saved_by_name() {
        assert_eq!(FolderSort::ALL.len(), 7);
        assert_eq!(FolderSort::ALL[0], FolderSort::Name);
        assert_eq!(FolderSort::ALL[4], FolderSort::Oldest);
        assert_eq!(FolderSort::ALL[5], FolderSort::Shuffle);
        assert_eq!(FolderSort::ALL[6], FolderSort::Taken);
        assert_eq!(
            serde_json::to_string(&FolderSort::Shuffle).unwrap(),
            "\"shuffle\""
        );
        let mut prefs = crate::prefs::Prefs::default();
        prefs.set_folder_sort(Path::new("/v"), FolderSort::Shuffle);
        prefs.set_panel_sort(Path::new("/v"), FolderSort::Shuffle);
        let back: crate::prefs::Prefs =
            serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
        assert_eq!(back.folder_sort(Path::new("/v")), FolderSort::Shuffle);
        assert_eq!(back.panel_sort(Path::new("/v")), FolderSort::Shuffle);
        // Settings written before Shuffle existed still load.
        let old: crate::prefs::Prefs =
            serde_json::from_str(r#"{"folder_sorts":{"/v":"size"}}"#).unwrap();
        assert_eq!(old.folder_sort(Path::new("/v")), FolderSort::Size);
        assert_eq!(old.panel_sort(Path::new("/v")), FolderSort::Name);
    }

    #[test]
    fn shuffled_items_keep_one_order_and_all_items() {
        let dir = Path::new("/shuffle-test-folder");
        let by_name: Vec<PathBuf> = (0..20)
            .map(|i| PathBuf::from(format!("/shuffle-test-folder/{i:02}.mp4")))
            .collect();
        let shuffled = || {
            let mut v: Vec<VideoEntry> = by_name.iter().map(|p| VideoEntry::bare(p)).collect();
            crate::folder::sort_items(
                &mut v,
                dir,
                |e| &e.path,
                |e| e.duration,
                |_| None,
                FolderSort::Shuffle,
            );
            v.into_iter().map(|e| e.path).collect::<Vec<_>>()
        };
        let first = shuffled();
        assert_ne!(first, by_name);
        assert_eq!(shuffled(), first);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(sorted, by_name);
        crate::shuffle::reshuffle(dir);
    }

    #[test]
    fn saved_folders_are_not_suggested_again() {
        let p = |s: &str| (PathBuf::from(s), file_name(Path::new(s)));
        let suggested = vec![p("/h/Downloads"), p("/h/Desktop"), p("/h/Videos")];
        assert_eq!(
            unsaved(suggested, &[p("/h/Desktop")]),
            [p("/h/Downloads"), p("/h/Videos")]
        );
    }
}
