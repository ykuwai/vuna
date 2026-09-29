//! Snapshot of what the player is doing. The player owns it; the UI and the MCP server read it.

use crate::media::MediaId;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    pub media: Option<MediaInfo>,
    /// Seconds.
    pub position: f64,
    pub paused: bool,
    pub speed: f64,
    /// Percent (0–100).
    pub volume: f64,
    pub muted: bool,
    pub subtitle_visible: bool,
    pub tracks: Vec<Track>,
    /// Chapters embedded in the file, sorted by time. Bookmarks are kept separately.
    pub chapters: Vec<Chapter>,
    /// Playback reached the end (the last frame stays on screen).
    pub eof: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub title: String,
    /// Seconds; `None` until known (or for live streams).
    pub duration: Option<f64>,
    /// `None` until the fingerprint has been computed.
    pub id: Option<MediaId>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// mpv track id (unique per kind).
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub language: Option<String>,
    pub codec: Option<String>,
    /// Loaded from a separate file (e.g. `movie.ja.srt`).
    pub external: bool,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    /// Seconds.
    pub time: f64,
    pub title: Option<String>,
}

impl PlayerState {
    pub fn duration(&self) -> f64 {
        self.media.as_ref().and_then(|m| m.duration).unwrap_or(0.0)
    }

    pub fn tracks_of(&self, kind: TrackKind) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(move |t| t.kind == kind)
    }

    pub fn selected(&self, kind: TrackKind) -> Option<&Track> {
        self.tracks_of(kind).find(|t| t.selected)
    }
}

/// Identifies a tab (one video) across the app, e.g. for MCP tools. Stable while the tab is open.
pub type TabId = u32;

/// Everything open in the app, for status queries (MCP `get_status`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppStatus {
    /// Video tabs (each has its own player).
    pub tabs: Vec<TabStatus>,
    /// Browse tabs (pages of the library, folders, playlists, search results), leftmost first.
    #[serde(default)]
    pub browse_tabs: Vec<BrowseTabStatus>,
}

/// A tab that shows a page instead of a video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowseTabStatus {
    pub tab: TabId,
    /// The browse tab in front (no video tab is shown then).
    pub active: bool,
    /// `home`, `library`, `history`, `favorites`, `folder`, `playlist` or `search`.
    pub kind: String,
    /// The folder path, the playlist id or the search text; empty for the other kinds.
    pub location: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabStatus {
    pub tab: TabId,
    /// The visible tab of the most recently used window; commands without a tab go here.
    pub active: bool,
    pub state: PlayerState,
}

impl AppStatus {
    pub fn active(&self) -> Option<&TabStatus> {
        self.tabs.iter().find(|t| t.active)
    }
}
