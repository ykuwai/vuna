//! Start-screen data: recently watched videos and the folder of the last one.

use crate::folder::{file_name, videos_in};
use std::path::PathBuf;
use vuna_library::Library;

/// How many recent videos the start screen shows.
const RECENT: usize = 6;

pub struct RecentEntry {
    pub media: vuna_core::MediaId,
    pub path: PathBuf,
    /// Cached thumbnail image, once generated.
    pub thumbnail: Option<PathBuf>,
    /// Moment the thumbnail shows.
    pub thumb_time: f64,
    pub duration: Option<f64>,
    pub title: String,
    pub folder: String,
    /// Watched fraction 0..1 (0 when unknown).
    pub progress: f32,
    /// Where "continue" would start, if the resume rule applies.
    pub resume: Option<f64>,
}

#[derive(Default)]
pub struct History {
    pub recent: Vec<RecentEntry>,
    pub last_folder: Option<(PathBuf, Vec<PathBuf>)>,
}

impl History {
    /// Blocking (database + a directory listing): call on a worker thread.
    pub fn load(lib: &Library) -> Self {
        let known = lib.search("", RECENT * 3).unwrap_or_default();
        let recent: Vec<RecentEntry> = known
            .into_iter()
            // Files that moved or live on a disconnected drive are skipped.
            .filter(|k| k.path.is_file())
            .take(RECENT)
            .map(|k| {
                let record = lib.playback(&k.media).ok().flatten();
                let duration = record.as_ref().and_then(|r| r.duration).or(k.duration);
                let progress = match (&record, duration) {
                    (Some(r), Some(d)) if d > 0.0 => (r.position / d).clamp(0.0, 1.0) as f32,
                    _ => 0.0,
                };
                let title = if k.title.is_empty() {
                    file_name(&k.path)
                } else {
                    k.title.clone()
                };
                let thumb_time = crate::thumbs::pick_time(k.thumbnail_time, duration);
                RecentEntry {
                    thumbnail: crate::thumbs::path_for(&k.media, thumb_time)
                        .filter(|p| p.is_file()),
                    thumb_time,
                    duration,
                    media: k.media.clone(),
                    folder: k.path.parent().map(file_name).unwrap_or_default(),
                    title,
                    progress,
                    resume: record.as_ref().and_then(vuna_core::resume_position),
                    path: k.path,
                }
            })
            .collect();
        let last_folder = recent
            .first()
            .and_then(|r| r.path.parent().map(|d| d.to_path_buf()))
            .map(|dir| {
                let files = videos_in(&dir);
                (dir, files)
            });
        History {
            recent,
            last_folder,
        }
    }
}
