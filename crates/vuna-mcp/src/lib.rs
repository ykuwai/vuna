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

use std::path::PathBuf;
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
    port: u16,
    token: String,
    shutdown: CancellationToken,
    thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The HTTP form of the Claude Code command, with the token in it. Superseded by the stdio
    /// form, [`crate::claude_add_command`] (and [`crate::mcp_json`]), which keeps the token out
    /// of client configuration.
    pub fn claude_add_command(&self) -> String {
        format!(
            "claude mcp add --transport http vuna http://127.0.0.1:{}{} --header \"Authorization: Bearer {}\"",
            self.port,
            http::PATH,
            self.token
        )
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
        // Never print the token.
        f.debug_struct("ServerHandle")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// Starts the server on its own thread and returns once it is listening.
///
/// `config.port == 0` picks a free port; [`ServerHandle::port`] tells which.
pub fn spawn(host: Arc<dyn Host>, config: ServerConfig) -> Result<ServerHandle, Error> {
    let token = config.token.clone();
    let running = http::start(host, config)?;
    Ok(ServerHandle {
        port: running.port,
        token,
        shutdown: running.shutdown,
        thread: Some(running.thread),
    })
}
