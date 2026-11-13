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
    /// Frames per second of the video, 0 until known (or for a still picture).
    #[serde(default)]
    pub fps: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// The file of an external track (mpv's `external-filename`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The stream of a track inside the file, by its index among all of the file's streams
    /// (mpv's `ff-index`, ffmpeg's `-map 0:<index>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ff_index: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
}

impl TrackKind {
    /// The mpv property that selects a track of this kind.
    pub fn mpv_property(self) -> &'static str {
        match self {
            TrackKind::Subtitle => "sid",
            TrackKind::Audio => "aid",
            TrackKind::Video => "vid",
        }
    }

    /// The kind for the `type` of an entry of mpv's `track-list`; `None` for kinds vuna ignores.
    pub fn from_mpv(kind: &str) -> Option<Self> {
        match kind {
            "video" => Some(TrackKind::Video),
            "audio" => Some(TrackKind::Audio),
            "sub" => Some(TrackKind::Subtitle),
            _ => None,
        }
    }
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

/// Identifies a tab (one video) across the app, e.g. for MCP tools. Stable while the tab is open,
/// and unique across all windows.
pub type TabId = u32;

/// Identifies a window of the app (D-062). Stable while the window is open.
pub type WindowId = u32;

/// Everything open in the app, for status queries (MCP `get_status`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppStatus {
    /// Video tabs (each has its own player), of every window.
    pub tabs: Vec<TabStatus>,
    /// Browse tabs (pages of the library, folders, playlists, search results), leftmost first,
    /// of every window.
    #[serde(default)]
    pub browse_tabs: Vec<BrowseTabStatus>,
    /// The open windows, oldest first.
    #[serde(default)]
    pub windows: Vec<WindowStatus>,
}

/// A window of the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowStatus {
    pub window: WindowId,
    /// The most recently used window: commands without a tab go to its tab in front.
    pub active: bool,
    /// What plays small in the window's corner while the user browses (the I key on a play page).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mini_player: Option<PlayItemStatus>,
}

/// The kind of item a play page or the mini player shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayItemKind {
    Video,
    Photo,
    Audio,
}

/// The item of a play page, or of the mini player.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayItemStatus {
    pub kind: PlayItemKind,
    pub path: std::path::PathBuf,
    /// It moves on now (a video or a song that is not paused, a slideshow that runs).
    pub playing: bool,
}

/// The page a browse tab shows. Serialized as the lower-case name (`home`, `library`, ...), which
/// is what `get_status` reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowseKind {
    Home,
    Library,
    History,
    Favorites,
    Duplicates,
    Mixes,
    /// The videos with an edit in progress (the "Video editing" page).
    VideoEdits,
    /// The music and spoken audio, an album or an artist of it (the "Music" page).
    Music,
    Folder,
    Playlist,
    Search,
    /// The files with one tag (the tag page).
    Tag,
    /// Every tag (the "Tags" page).
    Tags,
}

impl BrowseKind {
    pub const ALL: [BrowseKind; 13] = [
        BrowseKind::Home,
        BrowseKind::Library,
        BrowseKind::History,
        BrowseKind::Favorites,
        BrowseKind::Duplicates,
        BrowseKind::Mixes,
        BrowseKind::VideoEdits,
        BrowseKind::Music,
        BrowseKind::Folder,
        BrowseKind::Playlist,
        BrowseKind::Search,
        BrowseKind::Tag,
        BrowseKind::Tags,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BrowseKind::Home => "home",
            BrowseKind::Library => "library",
            BrowseKind::History => "history",
            BrowseKind::Favorites => "favorites",
            BrowseKind::Duplicates => "duplicates",
            BrowseKind::Mixes => "mixes",
            BrowseKind::VideoEdits => "video_edits",
            BrowseKind::Music => "music",
            BrowseKind::Folder => "folder",
            BrowseKind::Playlist => "playlist",
            BrowseKind::Search => "search",
            BrowseKind::Tag => "tag",
            BrowseKind::Tags => "tags",
        }
    }
}

/// A tab that shows a page instead of a video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowseTabStatus {
    pub tab: TabId,
    /// The window the tab is in.
    #[serde(default)]
    pub window: WindowId,
    /// The browse tab in front of the most recently used window (no video tab is shown then).
    pub active: bool,
    pub kind: BrowseKind,
    /// The folder path, the playlist id or the search text; empty for the other kinds.
    pub location: String,
    /// A photo floating over this page (an overlay, not a tab): what it shows, as for a photo tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_photo: Option<PhotoStatus>,
    /// How many cards are picked on the page (several selected at once); never which ones.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub selected: usize,
    /// The play page in front of this tab (a video, a photo or a song opened as the tab's next
    /// page), when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_page: Option<PlayItemStatus>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabStatus {
    pub tab: TabId,
    /// The window the tab is in.
    #[serde(default)]
    pub window: WindowId,
    /// The visible tab of the most recently used window; commands without a tab go here.
    pub active: bool,
    pub state: PlayerState,
    /// Set for a tab that shows photos instead of a video (`state` is then empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<PhotoStatus>,
    /// Set for a tab that plays music or spoken audio (D-083): what its tags say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioStatus>,
    /// The list the tab goes through with next / previous and autoplay, when it was started
    /// from one (a playlist or a search); absent when it follows its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<ListStatus>,
    /// Where the video plays. Left out of the status for a tab of the strip.
    #[serde(default, skip_serializing_if = "TabHost::is_strip")]
    pub host: TabHost,
}

/// What a tab playing audio knows of it from the file's tags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// Spoken audio (a podcast, an audiobook), which resumes where it stopped.
    #[serde(default)]
    pub spoken: bool,
}

/// What holds the player of a [`TabStatus`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TabHost {
    /// A tab of the strip.
    #[default]
    Strip,
    /// The video playing over a page (the viewer's overlay). It is in front while it plays, and
    /// commands that name no tab go to it.
    Overlay,
    /// The app-wide music player: songs, podcasts and audiobooks play in it, not in a tab. While
    /// a page is in front, commands that name no tab go to it.
    Music,
}

impl TabHost {
    fn is_strip(&self) -> bool {
        *self == TabHost::Strip
    }
}

/// What kind of list a tab was started from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListKind {
    Playlist,
    Search,
    /// A folder page that lists the folders below it too, as it stood when a video was opened.
    Folder,
    /// Any other list of videos a video was opened from: the favorites, the history, a mix
    /// list suggestion, a row of Home. Its name is the page's or the row's.
    Page,
}

/// The list a video tab goes through (see `TabStatus::list`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListStatus {
    pub kind: ListKind,
    /// The playlist's name, or the search text.
    pub name: String,
    /// The place of the video in the list, counted from 0.
    pub index: usize,
    pub count: usize,
}

/// What an assistant may know of a photo tab: the photo on screen and where it is in its folder.
/// Nothing from inside the picture is part of it (no location data, no camera).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhotoStatus {
    pub path: std::path::PathBuf,
    /// The place of the photo in the list the tab goes through, counted from 0.
    pub index: usize,
    pub count: usize,
    /// The zoom in percent, 100 being one pixel of the photo on one pixel of the screen.
    pub zoom: u32,
    /// The item on screen is a video, shown as its poster (the overlay goes through the page's
    /// videos too). Left out of the status for a photo.
    #[serde(default, skip_serializing_if = "is_false")]
    pub video: bool,
    /// The slideshow, when one is on in this viewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slideshow: Option<SlideshowStatus>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A photo viewer's slideshow, read only: whether it moves on by itself, how often, and where it
/// is in the list (the order may be shuffled; `index` is the place in the viewer's list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlideshowStatus {
    /// Moving on by itself. A slideshow that is on always is (it has no pause); kept so that
    /// readers of the status do not break.
    pub running: bool,
    pub interval_secs: u32,
    pub index: usize,
    pub count: usize,
    pub shuffle: bool,
    #[serde(rename = "loop")]
    pub looping: bool,
}

impl AppStatus {
    pub fn active(&self) -> Option<&TabStatus> {
        self.tabs.iter().find(|t| t.active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_over_a_page_says_so_and_a_strip_tab_does_not() {
        let mut tab = TabStatus {
            tab: 7,
            window: 1,
            active: true,
            state: PlayerState::default(),
            photo: None,
            audio: None,
            list: None,
            host: TabHost::Strip,
        };
        let plain = serde_json::to_value(&tab).unwrap();
        assert!(plain.get("host").is_none());
        tab.host = TabHost::Overlay;
        assert_eq!(serde_json::to_value(&tab).unwrap()["host"], "overlay");
        // A status from before the field still reads, as a tab of the strip.
        let old: TabStatus = serde_json::from_value(plain).unwrap();
        assert_eq!(old.host, TabHost::Strip);
    }

    #[test]
    fn browse_kind_serializes_as_its_name() {
        for kind in BrowseKind::ALL {
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{}\"", kind.as_str())
            );
        }
    }

    #[test]
    fn an_overlay_photo_is_only_said_when_there_is_one() {
        let mut tab = BrowseTabStatus {
            tab: 1,
            window: 1,
            active: true,
            kind: BrowseKind::Folder,
            location: "/p".into(),
            overlay_photo: None,
            selected: 0,
            play_page: None,
        };
        let plain = serde_json::to_value(&tab).unwrap();
        assert!(plain.get("overlay_photo").is_none());
        assert!(plain.get("selected").is_none());
        tab.overlay_photo = Some(PhotoStatus {
            path: "/p/a.jpg".into(),
            index: 2,
            count: 9,
            zoom: 100,
            video: false,
            slideshow: None,
        });
        let json = serde_json::to_value(&tab).unwrap();
        assert_eq!(json["overlay_photo"]["index"], 2);
        assert!(json["overlay_photo"].get("slideshow").is_none());
        if let Some(p) = tab.overlay_photo.as_mut() {
            p.slideshow = Some(SlideshowStatus {
                running: true,
                interval_secs: 4,
                index: 2,
                count: 9,
                shuffle: false,
                looping: true,
            });
        }
        let json = serde_json::to_value(&tab).unwrap();
        let show = &json["overlay_photo"]["slideshow"];
        assert_eq!(
            (show["running"].as_bool(), show["loop"].as_bool()),
            (Some(true), Some(true))
        );
        assert_eq!(show["interval_secs"], 4);
        // An older status without the field still reads.
        let old: BrowseTabStatus = serde_json::from_value(plain).unwrap();
        assert!(old.overlay_photo.is_none());
        assert_eq!(old.selected, 0);
        tab.selected = 12;
        assert_eq!(serde_json::to_value(&tab).unwrap()["selected"], 12);
    }
}
