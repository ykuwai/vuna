//! The app side of the MCP server: `vuna_mcp::Host` implemented by handing each request to the
//! UI thread, where the tabs live, and waiting for the answer.

use crate::AppWindow;
use crate::app::App;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_core::{AppStatus, Bookmark, PlayerCommand, TabId};
use vuna_library::{Library, SearchFilter, SearchSort};
use vuna_mcp::{Host, SearchHit, SearchOptions};

/// How long an MCP call waits for the UI thread.
const UI_TIMEOUT: Duration = Duration::from_secs(5);

/// Work for the UI thread, with a channel for the answer.
pub enum Request {
    Apply(Option<TabId>, PlayerCommand, Sender<Result<(), String>>),
    Bookmarks(Option<TabId>, Sender<Result<Vec<Bookmark>, String>>),
    AddBookmark(
        Option<TabId>,
        Option<f64>,
        Option<String>,
        Sender<Result<Bookmark, String>>,
    ),
}

pub struct AppHost {
    ui: slint::Weak<AppWindow>,
    queue: Arc<Mutex<Vec<Request>>>,
    /// Refreshed by the UI thread on every sync.
    pub status: Arc<Mutex<AppStatus>>,
    library: Option<Arc<Library>>,
    /// Settings → AI assistant. Off refuses every tool call; the server keeps running so the
    /// assistant hears why instead of trying to start vuna.
    pub enabled: Arc<AtomicBool>,
}

impl AppHost {
    pub fn new(ui: slint::Weak<AppWindow>, library: Option<Arc<Library>>, enabled: bool) -> Self {
        AppHost {
            ui,
            queue: Arc::default(),
            status: Arc::default(),
            library,
            enabled: Arc::new(AtomicBool::new(enabled)),
        }
    }

    pub fn queue(&self) -> Arc<Mutex<Vec<Request>>> {
        self.queue.clone()
    }

    fn call<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, String>>) -> Request,
    ) -> Result<T, String> {
        let (tx, rx) = channel();
        self.queue.lock().unwrap().push(make(tx));
        let ui = self.ui.clone();
        slint::invoke_from_event_loop(move || {
            if let Some(ui) = ui.upgrade() {
                ui.invoke_mcp_tick();
            }
        })
        .map_err(|_| "vuna is shutting down".to_string())?;
        rx.recv_timeout(UI_TIMEOUT)
            .map_err(|_| "vuna did not respond in time".to_string())?
    }
}

impl Host for AppHost {
    fn allowed(&self) -> Result<(), String> {
        if self.enabled.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(
                "AI control is turned off in vuna. The user can turn it on in vuna's \
                 Settings, under AI assistant."
                    .into(),
            )
        }
    }

    fn status(&self) -> AppStatus {
        self.status.lock().unwrap().clone()
    }

    fn apply(&self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String> {
        self.call(|tx| Request::Apply(tab, cmd, tx))
    }

    fn bookmarks(&self, tab: Option<TabId>) -> Result<Vec<Bookmark>, String> {
        self.call(|tx| Request::Bookmarks(tab, tx))
    }

    fn add_bookmark(
        &self,
        tab: Option<TabId>,
        time: Option<f64>,
        title: Option<String>,
    ) -> Result<Bookmark, String> {
        self.call(|tx| Request::AddBookmark(tab, time, title, tx))
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<SearchHit>, String> {
        let lib = self
            .library
            .as_ref()
            .ok_or("the library is not available")?;
        let found = lib
            .search_filtered(query, &search_filter(options), limit)
            .map_err(|e| e.to_string())?;
        // Reported, not hidden: the assistant decides what to do with it (D-034).
        let marked = crate::home::NotInterested::load(lib);
        Ok(found
            .into_iter()
            .map(|k| SearchHit {
                not_interested: marked.has_media(&k.media),
                title: if k.title.is_empty() {
                    crate::folder::file_name(&k.path)
                } else {
                    k.title
                },
                path: k.path,
                media: Some(k.media),
                duration: k.duration,
            })
            .collect())
    }
}

/// The library's filter for what `search_library` asked for (values are checked by vuna-mcp).
fn search_filter(options: &SearchOptions) -> SearchFilter {
    let mut filter = SearchFilter {
        min_secs: options.min_duration_sec,
        max_secs: options.max_duration_sec,
        folders: options.folder.iter().cloned().collect(),
        favorite: options.favorite,
        sort: options
            .sort
            .as_deref()
            .and_then(SearchSort::from_name)
            .unwrap_or_default(),
        ..SearchFilter::default()
    };
    match options.watch_state.as_deref() {
        Some("unwatched") => filter.states.unwatched = true,
        Some("in_progress") => filter.states.partial = true,
        Some("finished") => filter.states.finished = true,
        _ => {}
    }
    filter.normalize();
    filter
}

/// Runs queued MCP requests on the UI thread.
pub fn drain(app: &mut App, queue: &Mutex<Vec<Request>>) {
    let requests: Vec<Request> = std::mem::take(&mut *queue.lock().unwrap());
    for request in requests {
        match request {
            Request::Apply(tab, cmd, tx) => {
                let result = app.mcp_apply(tab, cmd);
                if result.is_ok() {
                    noticed(app);
                }
                let _ = tx.send(result);
            }
            Request::Bookmarks(tab, tx) => {
                let _ = tx.send(app.mcp_bookmarks(tab));
            }
            Request::AddBookmark(tab, time, title, tx) => {
                let result = app.mcp_add_bookmark(tab, time, title);
                if result.is_ok() {
                    noticed(app);
                }
                let _ = tx.send(result);
            }
        }
    }
}

/// An assistant changed something: the window shows a quiet note for a moment, so a change the
/// user didn't make isn't a mystery.
fn noticed(app: &App) {
    let ui = app.ui();
    ui.set_ai_seq(ui.get_ai_seq().wrapping_add(1));
}

/// The token Claude Code must send; created once and kept in the config directory.
pub fn load_or_create_token() -> String {
    let path =
        directories::ProjectDirs::from("", "", "vuna").map(|d| d.config_dir().join("mcp-token"));
    if let Some(path) = &path
        && let Ok(t) = std::fs::read_to_string(path)
        && t.trim().len() >= 32
    {
        return t.trim().to_owned();
    }
    let mut bytes = [0u8; 24];
    if getrandom::fill(&mut bytes).is_err() {
        tracing::warn!("no system randomness; MCP token is weak");
    }
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(path) = path {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
        // The token grants playback control: readable by this user only, from the start (not
        // written first and restricted after).
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let written = options.open(&path).and_then(|mut f| {
            use std::io::Write;
            f.write_all(token.as_bytes())
        });
        if let Err(e) = written {
            tracing::warn!("could not save the MCP token: {e}");
        }
        // An older file being replaced keeps its mode: tighten it too.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
    token
}
