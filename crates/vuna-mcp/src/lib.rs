//! vuna's MCP server (Streamable HTTP on 127.0.0.1). The app implements [`Host`]; the server
//! translates MCP tool calls into `Host` calls.
//!
//! The API below is the contract between this crate and `vuna-app`.

use std::path::PathBuf;
use std::sync::Arc;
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

/// A search result for `search_library`.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub path: PathBuf,
    pub title: String,
    pub media: Option<MediaId>,
    pub duration: Option<f64>,
}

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
    fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, String>;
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

/// A running server. Dropping it shuts the server down.
pub struct ServerHandle {
    _private: (),
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        todo!()
    }

    /// The command the user runs once to connect Claude Code.
    pub fn claude_add_command(&self) -> String {
        todo!()
    }
}

/// Starts the server on its own thread and returns once it is listening.
pub fn spawn(_host: Arc<dyn Host>, _config: ServerConfig) -> Result<ServerHandle, Error> {
    todo!()
}
