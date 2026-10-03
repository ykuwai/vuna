//! What vuna remembers about a video, keyed by its [`MediaId`]: resume position and bookmarks.
//! Stored by `vuna-library`, shown by the app, exposed over MCP.

use crate::media::MediaId;
use serde::{Deserialize, Serialize};

/// Where a bookmark came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookmarkKind {
    /// Added by the user (`b`, right-click, MCP).
    #[default]
    User,
    /// Found by automatic scene detection ("create chapters").
    Scene,
}

/// A chapter the library stores: one the user added, moved or named, or one found by scene
/// detection. (Named "bookmark" for historical reasons; a *favorite scene* is a
/// [`FavoriteScene`], a different thing.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    /// Database id.
    pub id: i64,
    pub media: MediaId,
    /// Seconds from the start.
    pub time: f64,
    pub title: Option<String>,
    pub note: Option<String>,
    /// Unix time in seconds.
    pub created_at: i64,
    #[serde(default)]
    pub kind: BookmarkKind,
    /// Always false. Chapters used to be starred in the chapter list; stars became the separate
    /// list of [`FavoriteScene`]s and the old ones were moved there.
    #[serde(default)]
    pub favorite: bool,
}

/// A scene the user likes: a moment in a video that is marked on the seek bar and listed apart
/// from the chapters. It never splits the seek bar and chapter jumps skip it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FavoriteScene {
    /// Database id.
    pub id: i64,
    pub media: MediaId,
    /// Seconds from the start.
    pub time: f64,
    pub title: Option<String>,
    pub note: Option<String>,
    /// Unix time in seconds.
    pub created_at: i64,
}

/// Where the user left off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackRecord {
    pub media: MediaId,
    /// Seconds.
    pub position: f64,
    /// Seconds, if known when the position was saved.
    pub duration: Option<f64>,
    /// Unix time in seconds.
    pub updated_at: i64,
    pub play_count: u32,
}

/// Below this fraction of its length a video counts as not started (D-013's lower bound).
pub const STARTED_FRACTION: f64 = 0.03;
/// Past this fraction of its length a video counts as watched to the end: the upper end of the
/// range where "continue watching" offers to resume (D-013).
pub const FINISHED_FRACTION: f64 = 0.95;

/// Resume only in the middle of a video that is long enough to be worth it (D-013):
/// at least 60 s long, and the saved position between 3% and 95% of the duration.
pub fn resume_position(record: &PlaybackRecord) -> Option<f64> {
    const MIN_DURATION: f64 = 60.0;
    let duration = record.duration?;
    let fraction = record.position / duration;
    (duration >= MIN_DURATION && (STARTED_FRACTION..=FINISHED_FRACTION).contains(&fraction))
        .then_some(record.position)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(position: f64, duration: Option<f64>) -> PlaybackRecord {
        PlaybackRecord {
            media: MediaId::v1(1, 1),
            position,
            duration,
            updated_at: 0,
            play_count: 1,
        }
    }

    #[test]
    fn resume_rule() {
        assert_eq!(resume_position(&rec(600.0, Some(3600.0))), Some(600.0));
        assert_eq!(resume_position(&rec(30.0, Some(3600.0))), None); // < 3%
        assert_eq!(resume_position(&rec(3500.0, Some(3600.0))), None); // > 95%
        assert_eq!(resume_position(&rec(20.0, Some(40.0))), None); // too short
        assert_eq!(resume_position(&rec(600.0, None)), None);
    }
}
