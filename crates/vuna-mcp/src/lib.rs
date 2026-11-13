//! vuna's MCP server (Streamable HTTP on 127.0.0.1). The app implements [`Host`]; the server
//! translates MCP tool calls into `Host` calls.
//!
//! MCP clients don't talk to that endpoint directly: they run `vuna mcp`, a standard stdio MCP
//! server ([`run_stdio_bridge`]) that forwards to the running app, so no URL or token ends up in
//! the client's configuration. [`claude_add_command`] and [`mcp_json`] give the snippets.
//!
//! The API below is the contract between this crate and `vuna-app`.

mod bridge;
mod http;
mod tools;

pub use bridge::{
    BridgeConfig, LaunchApp, claude_add_command, mcp_json, run_stdio_bridge, serve_bridge,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use tokio_util::sync::CancellationToken;
use vuna_core::{AppStatus, Bookmark, MediaId, PlayerCommand, TabId};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The port is taken. Reported instead of silently using another port, because the user's
    /// `claude mcp add` command points at this one.
    #[error("port {0} is already in use")]
    PortInUse(u16),
    #[error("{0}")]
    Other(String),
}

/// Optional narrowing and ordering of `search_library` (D-059). Every field off is the plain
/// search. The values are already checked by the tool's argument parsing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchOptions {
    /// Only videos at least this long (seconds). Videos of unknown length are left out.
    pub min_duration_sec: Option<u32>,
    /// Only videos at most this long (seconds).
    pub max_duration_sec: Option<u32>,
    /// Only videos in this folder or below.
    pub folder: Option<PathBuf>,
    pub watch_state: Option<WatchState>,
    /// Only the user's favorites.
    pub favorite: bool,
    pub sort: Option<SearchSort>,
}

/// The orders `search_library` accepts for `sort`; the first is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSort {
    Relevance,
    LastWatched,
    Modified,
    Shortest,
    Longest,
    Title,
    Largest,
}

impl SearchSort {
    pub const ALL: [SearchSort; 7] = [
        SearchSort::Relevance,
        SearchSort::LastWatched,
        SearchSort::Modified,
        SearchSort::Shortest,
        SearchSort::Longest,
        SearchSort::Title,
        SearchSort::Largest,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SearchSort::Relevance => "relevance",
            SearchSort::LastWatched => "last_watched",
            SearchSort::Modified => "modified",
            SearchSort::Shortest => "shortest",
            SearchSort::Longest => "longest",
            SearchSort::Title => "title",
            SearchSort::Largest => "largest",
        }
    }
}

impl std::str::FromStr for SearchSort {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|v| v.as_str() == s).ok_or(())
    }
}

/// The values `search_library` accepts for `watch_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchState {
    Unwatched,
    InProgress,
    Finished,
}

impl WatchState {
    pub const ALL: [WatchState; 3] = [
        WatchState::Unwatched,
        WatchState::InProgress,
        WatchState::Finished,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            WatchState::Unwatched => "unwatched",
            WatchState::InProgress => "in_progress",
            WatchState::Finished => "finished",
        }
    }
}

impl std::str::FromStr for WatchState {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|v| v.as_str() == s).ok_or(())
    }
}

/// A search result for `search_library`.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub path: PathBuf,
    pub title: String,
    pub media: Option<MediaId>,
    pub duration: Option<f64>,
    /// The user marked it "not interested" in vuna: it stays findable, the assistant only
    /// learns that the user set it aside.
    pub not_interested: bool,
}

/// What `search_music` looks in: the music, the spoken audio (podcasts, audiobooks) or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SongScope {
    #[default]
    Music,
    Spoken,
    All,
}

impl SongScope {
    pub const ALL: [SongScope; 3] = [SongScope::Music, SongScope::Spoken, SongScope::All];

    pub fn as_str(self) -> &'static str {
        match self {
            SongScope::Music => "music",
            SongScope::Spoken => "spoken",
            SongScope::All => "all",
        }
    }
}

impl std::str::FromStr for SongScope {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|v| v.as_str() == s).ok_or(())
    }
}

/// A song or a spoken file found by `search_music`: what the scan of its tags learned.
#[derive(Debug, Clone, PartialEq)]
pub struct SongHit {
    pub path: PathBuf,
    /// The title from the tags, else the file name without its extension.
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// A podcast or an audiobook (it resumes where it stopped).
    pub spoken: bool,
    pub duration: Option<f64>,
}

/// What kind of file a tagged file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Video,
    Photo,
    /// Music or spoken audio.
    Audio,
}

impl FileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FileKind::Video => "video",
            FileKind::Photo => "photo",
            FileKind::Audio => "audio",
        }
    }
}

/// A tag and how many files have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagInfo {
    /// As shown, without `#`.
    pub name: String,
    pub count: usize,
}

/// A file found by `list_tagged_files`.
#[derive(Debug, Clone, PartialEq)]
pub struct TaggedHit {
    pub path: PathBuf,
    pub title: String,
    pub kind: FileKind,
    pub duration: Option<f64>,
}

/// The default answer of the memo and tag methods of [`Host`].
const NOTES_UNAVAILABLE: &str = "memos and tags are not available in this build of vuna";

/// Implemented by the app. Called from the server's own (tokio) thread.
///
/// `tab: None` means the active tab (the visible tab of the most recently used window).
///
/// Implementation rule for the app: anything that touches the UI — `PlayerCommand::Open`
/// (resets the tab, applies resume), full screen, tabs — must hop to the UI thread with
/// `slint::invoke_from_event_loop` and send the result back over a channel. Only commands that
/// are purely mpv (seek, pause, volume, tracks, ...) may call `Player::apply` directly.
/// Errors are human-readable strings shown to the AI as tool errors.
pub trait Host: Send + Sync + 'static {
    /// Checked before every tool call: `Err` refuses it with that message (e.g. the user turned
    /// AI control off in the app's settings). Must not block.
    fn allowed(&self) -> Result<(), String> {
        Ok(())
    }
    fn status(&self) -> AppStatus;
    fn apply(&self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String>;
    fn bookmarks(&self, tab: Option<TabId>) -> Result<Vec<Bookmark>, String>;
    /// `time: None` = the tab's current position.
    fn add_bookmark(
        &self,
        tab: Option<TabId>,
        time: Option<f64>,
        title: Option<String>,
    ) -> Result<Bookmark, String>;
    fn search(
        &self,
        query: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<SearchHit>, String>;
    /// The songs (or spoken files) of `scope` whose title, artist, album or file name contains
    /// `query`, `limit` at most; a blank query lists them. The default refuses: a host without
    /// a music library has none.
    fn search_songs(
        &self,
        _query: &str,
        _scope: SongScope,
        _limit: usize,
    ) -> Result<Vec<SongHit>, String> {
        Err("searching music is not available in this build of vuna".into())
    }
    /// The play page and the mini player (the `play_page_*`, `navigate_back`,
    /// `mini_player_toggle` and `view_toggle` tools): the operation by name (`open`, `back`,
    /// `forward`, `mini`, `close_mini`, `pip`, `fullscreen`, `photo_fit`, `photo_fill`),
    /// its arguments as the tool checked them, and the answer as JSON. They act on the window
    /// used last. The default refuses: a host without pages has no play page.
    fn play_page(&self, _op: &str, _args: serde_json::Value) -> Result<serde_json::Value, String> {
        Err("the play page is not available in this build of vuna".into())
    }
    /// One step of the video editor (the `edit_*` tools): the operation by name, its arguments
    /// as the tool checked them, and the answer as JSON. The editor works on the video of the
    /// tab named (the one in front without a name). The default refuses: a build without the
    /// editor has none.
    fn edit(
        &self,
        _tab: Option<TabId>,
        _op: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        Err("video editing is not available in this build of vuna".into())
    }

    // The play page's memo and tags. `path` is an absolute path of a video, a photo or an
    // audio file; the host finds the file's media (its fingerprint) and its kind. The defaults
    // refuse.

    /// The memo of the file, `None` when it has none.
    fn memo(&self, _path: &Path) -> Result<Option<String>, String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// Saves the memo of the file; a blank text deletes it.
    fn set_memo(&self, _path: &Path, _text: &str) -> Result<(), String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// The tags of the file, in the order they were added.
    fn file_tags(&self, _path: &Path) -> Result<Vec<TagInfo>, String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// Adds the tags `names` (with or without `#`) to the file and returns its tags.
    fn add_tags(&self, _path: &Path, _names: &[String]) -> Result<Vec<TagInfo>, String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// Takes the tags `names` off the file and returns its tags. A name it does not have is not
    /// an error.
    fn remove_tags(&self, _path: &Path, _names: &[String]) -> Result<Vec<TagInfo>, String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// Every tag a file has, most used first.
    fn all_tags(&self) -> Result<Vec<TagInfo>, String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// The files with the tag `name` (any spelling of it), most recently tagged first, `limit`
    /// at most. `Err` when there is no such tag.
    fn tagged_files(&self, _name: &str, _limit: usize) -> Result<Vec<TaggedHit>, String> {
        Err(NOTES_UNAVAILABLE.into())
    }
    /// "Make subtitles" (the `make_subtitles`, `cancel_subtitles`, `subtitles_status` and
    /// `export_subtitles` tools): `op` is `make`, `cancel`, `status` or `export`, with the
    /// arguments as the tool checked them; the answer is JSON. The default refuses.
    fn subtitles(
        &self,
        _tab: Option<TabId>,
        _op: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        Err("making subtitles is not available in this build of vuna".into())
    }
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Listens on 127.0.0.1 only.
    pub port: u16,
    /// Required as `Authorization: Bearer <token>`.
    pub token: String,
}

/// Default port; changeable in settings.
pub const DEFAULT_PORT: u16 = 47811;

/// The port to serve and to bridge to: `VUNA_MCP_PORT` when set to a number (for a second vuna
/// that must not meet the first, as in tests), else [`DEFAULT_PORT`].
pub fn port() -> u16 {
    std::env::var("VUNA_MCP_PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// A running server. Dropping it shuts the server down.
pub struct ServerHandle {
    port: u16,
    shutdown: CancellationToken,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for ServerHandle {
    /// Stops accepting connections, gives running requests a moment to finish and joins the
    /// server thread. Bounded: a `Host` call that never returns is detached, not waited for.
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the MCP server thread panicked");
        }
    }
}

impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerHandle")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// Starts the server on its own thread and returns once it is listening.
///
/// `config.port == 0` picks a free port; [`ServerHandle::port`] tells which.
pub fn spawn(host: Arc<dyn Host>, config: ServerConfig) -> Result<ServerHandle, Error> {
    let running = http::start(host, config)?;
    Ok(ServerHandle {
        port: running.port,
        shutdown: running.shutdown,
        thread: Some(running.thread),
    })
}
