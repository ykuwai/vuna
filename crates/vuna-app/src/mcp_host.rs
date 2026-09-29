//! The app side of the MCP server: `vuna_mcp::Host` implemented by handing each request to the
//! UI thread, where the tabs live, and waiting for the answer. Requests go to the window that
//! holds the tab they name, or to the window used last (D-062).

use crate::app::App;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_core::{AppStatus, Bookmark, PlayerCommand, TabId, WindowId, WindowStatus};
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

impl Request {
    /// The tab the request names, if any.
    pub fn tab(&self) -> Option<TabId> {
        match self {
            Request::Apply(tab, ..)
            | Request::Bookmarks(tab, _)
            | Request::AddBookmark(tab, ..) => *tab,
        }
    }

    /// Answers without running it (there is no window to run it in).
    pub fn refuse(self, why: &str) {
        match self {
            Request::Apply(.., tx) => drop(tx.send(Err(why.into()))),
            Request::Bookmarks(_, tx) => drop(tx.send(Err(why.into()))),
            Request::AddBookmark(.., tx) => drop(tx.send(Err(why.into()))),
        }
    }
}

/// What every window last published for `get_status`, and which window was used last.
#[derive(Debug, Default)]
pub struct StatusBoard {
    /// Per window, oldest window first. Each window marks its own tab in front `active`.
    windows: Vec<(WindowId, AppStatus)>,
    last_active: Option<WindowId>,
}

impl StatusBoard {
    /// A window's tabs (their `active` meaning "in front in that window").
    pub fn publish(&mut self, window: WindowId, status: AppStatus) {
        match self.windows.iter_mut().find(|(w, _)| *w == window) {
            Some((_, s)) => *s = status,
            None => self.windows.push((window, status)),
        }
    }

    /// The window closed.
    pub fn remove(&mut self, window: WindowId) {
        self.windows.retain(|(w, _)| *w != window);
        if self.last_active == Some(window) {
            self.last_active = None;
        }
    }

    pub fn set_last_active(&mut self, window: WindowId) {
        self.last_active = Some(window);
    }

    /// The window whose tab in front takes the commands that name no tab: the one used last,
    /// else the oldest.
    fn active_window(&self) -> Option<WindowId> {
        self.last_active
            .filter(|w| self.windows.iter().any(|(id, _)| id == w))
            .or_else(|| self.windows.first().map(|(w, _)| *w))
    }

    /// All windows as one status: each tab names its window, and only the tab in front of the
    /// active window is `active`.
    pub fn merged(&self) -> AppStatus {
        let active = self.active_window();
        let mut out = AppStatus::default();
        for (window, status) in &self.windows {
            let here = Some(*window) == active;
            out.tabs.extend(status.tabs.iter().cloned().map(|mut t| {
                t.window = *window;
                t.active &= here;
                t
            }));
            out.browse_tabs
                .extend(status.browse_tabs.iter().cloned().map(|mut t| {
                    t.window = *window;
                    t.active &= here;
                    t
                }));
            out.windows.push(WindowStatus {
                window: *window,
                active: here,
            });
        }
        out
    }
}

pub struct AppHost {
    queue: Arc<Mutex<Vec<Request>>>,
    /// Refreshed by the UI thread on every sync, per window.
    status: Arc<Mutex<StatusBoard>>,
    library: Option<Arc<Library>>,
    /// Settings → AI assistant. Off refuses every tool call; the server keeps running so the
    /// assistant hears why instead of trying to start vuna.
    enabled: Arc<AtomicBool>,
}

impl AppHost {
    pub fn new(
        queue: Arc<Mutex<Vec<Request>>>,
        status: Arc<Mutex<StatusBoard>>,
        library: Option<Arc<Library>>,
        enabled: Arc<AtomicBool>,
    ) -> Self {
        AppHost {
            queue,
            status,
            library,
            enabled,
        }
    }

    fn call<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, String>>) -> Request,
    ) -> Result<T, String> {
        let (tx, rx) = channel();
        self.queue.lock().unwrap().push(make(tx));
        // Whichever window holds the tab runs it (see `windows::drain_mcp`).
        slint::invoke_from_event_loop(crate::windows::drain_mcp)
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
        self.status.lock().unwrap().merged()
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

/// Runs one MCP request in the window of `app`, on the UI thread.
pub fn run(app: &mut App, request: Request) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_core::{BrowseTabStatus, PlayerState, TabStatus};

    /// A window's own status: one video tab (in front if `video_in_front`) and its Home.
    fn window(video: TabId, home: TabId, video_in_front: bool) -> AppStatus {
        AppStatus {
            tabs: vec![TabStatus {
                tab: video,
                window: 0,
                active: video_in_front,
                state: PlayerState::default(),
            }],
            browse_tabs: vec![BrowseTabStatus {
                tab: home,
                window: 0,
                active: !video_in_front,
                kind: "home".into(),
                location: String::new(),
            }],
            windows: Vec::new(),
        }
    }

    #[test]
    fn only_the_window_used_last_has_an_active_tab() {
        let mut board = StatusBoard::default();
        board.publish(1, window(1, 2, true));
        board.publish(2, window(3, 4, true));
        // Nothing focused yet: the oldest window.
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(1));
        board.set_last_active(2);
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(3));
        assert_eq!(
            s.tabs.iter().map(|t| (t.tab, t.window)).collect::<Vec<_>>(),
            [(1, 1), (3, 2)]
        );
        assert!(s.browse_tabs.iter().all(|t| !t.active));
        assert_eq!(
            s.windows
                .iter()
                .map(|w| (w.window, w.active))
                .collect::<Vec<_>>(),
            [(1, false), (2, true)]
        );
        // The window used last closes: the other one takes the commands.
        board.remove(2);
        let s = board.merged();
        assert_eq!(s.active().map(|t| t.tab), Some(1));
        assert_eq!(s.windows.len(), 1);
    }

    #[test]
    fn a_window_publishes_over_its_own_part() {
        let mut board = StatusBoard::default();
        board.publish(1, window(1, 2, true));
        board.publish(1, window(5, 2, false));
        let s = board.merged();
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.tabs[0].tab, 5);
        assert!(s.active().is_none());
        assert!(s.browse_tabs[0].active);
    }
}
