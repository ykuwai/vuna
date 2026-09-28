//! Data for the Home side of the app (sidebar pages): recent videos, recent folders, the full
//! history and a folder's videos. Built on worker threads; thumbnails are filled in afterwards.

use crate::folder::{file_name, videos_in};
use std::path::{Path, PathBuf};
use vuna_core::MediaId;
use vuna_library::Library;

/// Cards in Home's "recently watched" row.
pub const RECENT_CARDS: usize = 6;
/// Recent folders on Home, and videos shown per folder before "more".
pub const HOME_FOLDERS: usize = 4;
pub const FOLDER_PREVIEW: usize = 5;
/// History page size.
pub const HISTORY_PAGE: usize = 60;
/// Favorites shown at once.
pub const LIST_PAGE: usize = 500;

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Home,
    History,
    Folder(PathBuf),
    Favorites,
    Playlist(i64),
}

#[derive(Clone, Debug)]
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
}

impl VideoEntry {
    /// Just the path; [`complete_entry`] fills in the rest.
    pub fn bare(path: &Path) -> Self {
        VideoEntry {
            path: path.to_path_buf(),
            media: None,
            title: String::new(),
            folder: String::new(),
            duration: None,
            progress: 0.0,
            resume: None,
            thumb_time: None,
            thumbnail: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FolderSection {
    pub path: PathBuf,
    pub name: String,
    pub videos: Vec<VideoEntry>,
    pub total: usize,
}

#[derive(Default, Clone, Debug)]
pub struct HomeData {
    pub recent: Vec<VideoEntry>,
    pub folders: Vec<FolderSection>,
    /// Folders the user added with "Open folder" (sidebar).
    pub saved: Vec<(PathBuf, String)>,
    /// The user's playlists (sidebar), most recently changed first.
    pub playlists: Vec<vuna_library::Playlist>,
    /// The page being shown and its videos (History / Folder).
    pub page: Page,
    pub page_videos: Vec<VideoEntry>,
    /// Bumped on every change, so the UI only rebuilds its lists when something changed.
    pub version: u64,
}

impl HomeData {
    /// Blocking (database + directory listings): call on a worker thread.
    pub fn load(lib: &Library, page: &Page) -> Self {
        let recent = known_entries(lib, lib.history(RECENT_CARDS * 3, 0).unwrap_or_default())
            .into_iter()
            .take(RECENT_CARDS)
            .collect();
        let folders = lib
            .recent_folders(HOME_FOLDERS)
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f.path.is_dir())
            .map(|f| {
                let files = videos_in(&f.path);
                FolderSection {
                    name: file_name(&f.path),
                    total: files.len(),
                    videos: files
                        .iter()
                        .take(FOLDER_PREVIEW)
                        .map(|p| file_entry(lib, p))
                        .collect(),
                    path: f.path,
                }
            })
            .filter(|s| s.total > 0)
            .collect();
        let saved = lib
            .saved_folders()
            .unwrap_or_default()
            .into_iter()
            .map(|f| (f.path.clone(), file_name(&f.path)))
            .collect();
        let playlists = lib.playlists().unwrap_or_default();
        let page_videos = match page {
            Page::Home => Vec::new(),
            Page::History => known_entries(lib, lib.history(HISTORY_PAGE, 0).unwrap_or_default()),
            Page::Folder(dir) => videos_in(dir).iter().map(|p| file_entry(lib, p)).collect(),
            Page::Favorites => known_entries(lib, lib.favorites(LIST_PAGE, 0).unwrap_or_default()),
            Page::Playlist(id) => known_entries(lib, lib.playlist_items(*id).unwrap_or_default()),
        };
        HomeData {
            recent,
            folders,
            saved,
            playlists,
            page: page.clone(),
            page_videos,
            version: 0,
        }
    }

    /// Every entry that still needs a thumbnail, as (media, path, time, entry keys).
    pub fn all_entries_mut(&mut self) -> impl Iterator<Item = &mut VideoEntry> {
        self.recent
            .iter_mut()
            .chain(self.folders.iter_mut().flat_map(|f| f.videos.iter_mut()))
            .chain(self.page_videos.iter_mut())
    }
}

fn known_entries(lib: &Library, known: Vec<vuna_library::KnownMedia>) -> Vec<VideoEntry> {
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
                title: if k.title.is_empty() {
                    file_name(&k.path)
                } else {
                    k.title.clone()
                },
                folder: k.path.parent().map(file_name).unwrap_or_default(),
                duration,
                progress,
                resume: record.as_ref().and_then(vuna_core::resume_position),
                media: Some(k.media),
                path: k.path,
            }
        })
        .collect()
}

/// A file in a folder listing. Only what's cheap now; the fingerprint (for thumbnails and
/// progress) is computed later on the thumbnail worker.
fn file_entry(_lib: &Library, path: &Path) -> VideoEntry {
    VideoEntry {
        path: path.to_path_buf(),
        media: None,
        title: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        folder: path.parent().map(file_name).unwrap_or_default(),
        duration: None,
        progress: 0.0,
        resume: None,
        thumb_time: None,
        thumbnail: None,
    }
}

/// Fills in what `file_entry` skipped: fingerprint, progress and the thumbnail (blocking).
pub fn complete_entry(lib: &Library, e: &mut VideoEntry) {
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
