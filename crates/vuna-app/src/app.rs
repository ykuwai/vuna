//! Window-level state: the open tabs and everything about the controls that isn't per video.

use crate::tab::Tab;
use crate::{AppWindow, view};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, Image, SharedString};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{
    AppStatus, Bookmark, Clock, MediaId, PlayerCommand, PlayerState, SeekTarget, TabId, TabStatus,
};
use vuna_library::Library;

/// Controls stay up this long after the last pointer or key activity while playing.
pub const CONTROLS_TIMEOUT: Duration = Duration::from_secs(3);

/// Height of the controls over the video, used to lift subtitles above them.
const CONTROLS_HEIGHT: f32 = 72.0;

pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "sup"];

/// A folder and the videos in it.
type FolderListing = (PathBuf, Vec<PathBuf>);

/// How often the position is saved while playing.
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// Result of the background part of opening a file (fingerprint, resume, bookmarks).
pub struct OpenReady {
    tab: TabId,
    path: PathBuf,
    media: Option<MediaId>,
    start: Option<f64>,
    bookmarks: Vec<Bookmark>,
}

pub struct App {
    pub ui: slint::Weak<AppWindow>,
    /// Always at least one tab.
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: TabId,
    /// Shared "a player changed" flag, see `Tab::new`.
    dirty: Arc<AtomicBool>,

    pub last_activity: Instant,
    pub last_key: Instant,
    pub pointer_inside: bool,
    pub last_click: Option<Instant>,
    /// Clicks are ignored until then, right after a double click: the window switching to
    /// full screen can deliver one more release event.
    pub ignore_clicks_until: Instant,
    last_scrub: Instant,
    subtitles_lifted: bool,
    /// Videos in the current video's folder (listed on a worker thread).
    pub folder: Arc<Mutex<Option<FolderListing>>>,
    /// `None` if the database could not be opened; vuna then just doesn't remember things.
    pub library: Option<Arc<Library>>,
    pending_opens: Arc<Mutex<Vec<OpenReady>>>,
    /// Start-screen data (recent videos, last folder), built on a worker thread.
    pub history: Arc<Mutex<Option<crate::history::History>>>,
    /// Snapshot for the MCP server's `get_status`, refreshed on every sync.
    pub mcp_status: Option<Arc<Mutex<AppStatus>>>,
    /// Files to open as tabs, from the file dialog and from later launches (see `instance`).
    pub open_queue: Arc<Mutex<Vec<PathBuf>>>,
    /// Closed tabs wait here until the next frame: their mpv render contexts must be freed
    /// while the window's GL context is current.
    pub graveyard: Vec<Tab>,
}

impl App {
    pub fn new(ui: &AppWindow, dirty: Arc<AtomicBool>) -> Result<Self, String> {
        let first = Tab::new(1, ui.as_weak(), dirty.clone())?;
        Ok(App {
            ui: ui.as_weak(),
            tabs: vec![first],
            active: 0,
            next_tab_id: 2,
            dirty,
            last_activity: Instant::now(),
            last_key: Instant::now() - CONTROLS_TIMEOUT,
            pointer_inside: false,
            last_click: None,
            ignore_clicks_until: Instant::now(),
            last_scrub: Instant::now(),
            subtitles_lifted: false,
            folder: Arc::default(),
            library: match Library::open_default() {
                Ok(lib) => Some(Arc::new(lib)),
                Err(e) => {
                    tracing::warn!("library unavailable: {e}");
                    None
                }
            },
            pending_opens: Arc::default(),
            history: Arc::default(),
            mcp_status: None,
            graveyard: Vec::new(),
            open_queue: Arc::default(),
        })
    }

    pub fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window alive")
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn tabs_mut(&mut self) -> &mut [Tab] {
        &mut self.tabs
    }

    /// State of the visible tab.
    pub fn state(&self) -> &PlayerState {
        &self.tab().state
    }

    pub fn duration(&self) -> f64 {
        self.tab().duration()
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        self.tab().apply(cmd);
    }

    /// Refresh every tab's state snapshot and the window (after `sync-tick`).
    pub fn sync(&mut self) {
        self.dirty
            .store(false, std::sync::atomic::Ordering::Release);
        for tab in &mut self.tabs {
            tab.state = tab.player.state();
        }
        self.finish_opens();
        self.record_details();
        self.refresh_folder();
        self.publish_status();
        view::sync(self);
    }

    /// Lists the current video's folder on a worker thread when the folder changes.
    fn refresh_folder(&mut self) {
        let Some(dir) = self
            .current_path()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        else {
            return;
        };
        if self
            .folder
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(d, _)| *d == dir)
        {
            return;
        }
        // Mark as in progress so we don't list twice.
        *self.folder.lock().unwrap() = Some((dir.clone(), Vec::new()));
        let folder = self.folder.clone();
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let files = crate::folder::videos_in(&dir);
            {
                let mut slot = folder.lock().unwrap();
                if slot.as_ref().is_some_and(|(d, _)| *d == dir) {
                    *slot = Some((dir, files));
                }
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        });
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.state()
            .media
            .as_ref()
            .map(|m| m.path.clone())
            .filter(|p| !p.as_os_str().is_empty())
    }

    /// Videos in the current folder and the index of the current one.
    pub fn siblings(&self) -> (Vec<PathBuf>, Option<usize>) {
        let files = self
            .folder
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, f)| f.clone())
            .unwrap_or_default();
        let index = self
            .current_path()
            .and_then(|c| files.iter().position(|f| *f == c));
        (files, index)
    }

    /// Shift+N / Shift+P: the next or previous video in the same folder.
    pub fn open_sibling(&mut self, step: isize) -> bool {
        let (files, index) = self.siblings();
        let Some(index) = index else { return false };
        let target = index as isize + step;
        match usize::try_from(target).ok().and_then(|i| files.get(i)) {
            Some(path) => {
                let path = path.clone();
                self.open(&path);
                true
            }
            None => false,
        }
    }

    /// Opens a video in the visible tab (or adds a subtitle file to it). The fingerprint is
    /// computed on a worker thread; playback starts from the saved position when there is one.
    pub fn open(&mut self, path: &Path) {
        self.open_at(path, None);
    }

    /// Like [`App::open`], but `start` (seconds) overrides the saved position.
    pub fn open_at(&mut self, path: &Path, start: Option<f64>) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            self.tab().player.add_subtitle(path);
            return;
        }
        self.save_position(true);
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let ui = self.ui.clone();
        let library = self.library.clone();
        let pending = self.pending_opens.clone();
        let tab = self.tab_mut();
        tab.reset_media();
        tab.loaded = true;
        tab.opening = Some(path.clone());
        tab.path = Some(path.clone());
        let tab_id = tab.id;
        std::thread::spawn(move || {
            let mut ready = prepare_open(tab_id, path, library.as_deref());
            if start.is_some() {
                ready.start = start;
            }
            pending.lock().unwrap().push(ready);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        });
        self.ui().set_has_media(true);
        self.poke();
    }

    /// Applies finished background opens to their tabs.
    fn finish_opens(&mut self) {
        let ready: Vec<OpenReady> = std::mem::take(&mut *self.pending_opens.lock().unwrap());
        for r in ready {
            let Some(tab) = self.tabs.iter_mut().find(|t| t.id == r.tab) else {
                continue;
            };
            // A newer open in the same tab wins.
            if tab.opening.as_ref() != Some(&r.path) {
                continue;
            }
            tab.opening = None;
            tab.media = r.media;
            tab.bookmarks = r.bookmarks;
            tab.last_saved = Instant::now();
            tab.apply(PlayerCommand::Open {
                path: r.path,
                start: r.start,
            });
        }
    }

    /// Once the title and duration are known, store them with the file.
    fn record_details(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        for tab in &mut self.tabs {
            if tab.details_recorded {
                continue;
            }
            let (Some(id), Some(media)) = (&tab.media, &tab.state.media) else {
                continue;
            };
            let Some(duration) = media.duration.filter(|d| *d > 0.0) else {
                continue;
            };
            if media.path.as_os_str().is_empty() {
                continue;
            }
            if let Err(e) = lib.record_open(id, &media.path, &media.title, Some(duration)) {
                tracing::warn!("record_open: {e}");
            }
            tab.details_recorded = true;
        }
    }

    /// Saves the visible tab's position: always when `force`, otherwise every few seconds while
    /// playing and once when playback pauses.
    pub fn save_position(&mut self, force: bool) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if !force && i != self.active {
                continue;
            }
            let Some(id) = tab.media.clone() else {
                continue;
            };
            let st = &tab.state;
            let Some(duration) = st.media.as_ref().and_then(|m| m.duration) else {
                continue;
            };
            let due = force
                || (!st.paused && tab.last_saved.elapsed() >= SAVE_EVERY)
                || (st.paused && !tab.saved_while_paused);
            if !due || st.position <= 0.0 {
                continue;
            }
            let position = if st.eof { duration } else { st.position };
            match lib.save_position(&id, position, Some(duration), !tab.session_started) {
                Ok(()) => {
                    tab.session_started = true;
                    tab.last_saved = Instant::now();
                    tab.saved_while_paused = st.paused;
                }
                Err(e) => tracing::warn!("save_position: {e}"),
            }
        }
    }

    /// `b`: bookmark the current moment. Returns the bookmark time.
    pub fn add_bookmark(&mut self) -> Option<f64> {
        let lib = self.library.clone()?;
        let tab = self.tab_mut();
        let id = tab.media.clone()?;
        let time = tab.state.position;
        match lib.add_bookmark(&id, time, None) {
            Ok(b) => {
                tab.bookmarks.push(b);
                tab.bookmarks.sort_by(|a, b| a.time.total_cmp(&b.time));
                self.sync();
                Some(time)
            }
            Err(e) => {
                tracing::warn!("add_bookmark: {e}");
                None
            }
        }
    }

    /// Ctrl+←/→: previous/next chapter or bookmark.
    pub fn jump_marker(&self, step: i32) {
        let starts: Vec<f64> = self.tab().markers().iter().map(|m| m.0).collect();
        let st = self.state();
        let t = SeekTarget::Chapter(step).resolve(st.position, st.duration(), &starts);
        self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
    }

    /// Rebuilds the start screen's recent list on a worker thread.
    pub fn refresh_history(&self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let slot = self.history.clone();
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let history = crate::history::History::load(&lib);
            *slot.lock().unwrap() = Some(history);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        });
    }

    fn publish_status(&self) {
        let Some(slot) = &self.mcp_status else {
            return;
        };
        let has_media = self.ui().get_has_media();
        let status = AppStatus {
            tabs: self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, t)| has_media || t.state.media.is_some())
                .map(|(i, t)| {
                    let mut state = t.state.clone();
                    if let Some(media) = state.media.as_mut() {
                        media.id = t.media.clone();
                    }
                    TabStatus {
                        tab: t.id,
                        active: i == self.active,
                        state,
                    }
                })
                .collect(),
        };
        *slot.lock().unwrap() = status;
    }

    fn tab_index(&self, tab: Option<TabId>) -> Result<usize, String> {
        match tab {
            None => Ok(self.active),
            Some(id) => self
                .tabs
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| format!("there is no tab {id}")),
        }
    }

    /// A command from the MCP server, run on the UI thread.
    pub fn mcp_apply(&mut self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String> {
        let index = self.tab_index(tab)?;
        if let PlayerCommand::Open { path, start } = cmd {
            if !path.is_file() {
                return Err(format!("file not found: {}", path.display()));
            }
            self.active = index;
            self.open_at(&path, start);
            return Ok(());
        }
        if !self.ui().get_has_media() {
            return Err("no video is open; use `open` first".into());
        }
        let tab = &self.tabs[index];
        match cmd {
            // Bookmarks count as chapters.
            PlayerCommand::Seek(SeekTarget::Chapter(n)) if index == self.active => {
                self.jump_marker(n)
            }
            cmd => tab.apply(cmd),
        }
        self.poke();
        Ok(())
    }

    pub fn mcp_bookmarks(&self, tab: Option<TabId>) -> Result<Vec<Bookmark>, String> {
        let index = self.tab_index(tab)?;
        Ok(self.tabs[index].bookmarks.clone())
    }

    pub fn mcp_add_bookmark(
        &mut self,
        tab: Option<TabId>,
        time: Option<f64>,
        title: Option<String>,
    ) -> Result<Bookmark, String> {
        let index = self.tab_index(tab)?;
        let lib = self.library.clone().ok_or("the library is not available")?;
        let t = &mut self.tabs[index];
        let id = t.media.clone().ok_or("no video is open")?;
        let time = time.unwrap_or(t.state.position);
        let bookmark = lib
            .add_bookmark(&id, time, title.as_deref())
            .map_err(|e| e.to_string())?;
        t.bookmarks.push(bookmark.clone());
        t.bookmarks.sort_by(|a, b| a.time.total_cmp(&b.time));
        self.sync();
        Ok(bookmark)
    }

    /// Shows the file dialog without blocking the UI: the choice arrives through `open_queue`
    /// (opened as a new tab while a video is playing, D-012). A modal dialog that ends up behind
    /// the window would otherwise freeze vuna completely.
    pub fn open_dialog(&self) {
        let ui = self.ui();
        let strings = ui.global::<crate::Strings>();
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter(strings.get_video_files().as_str(), crate::VIDEO_EXTENSIONS)
            .add_filter(strings.get_all_files().as_str(), &["*"]);
        // Parented to our window so it stays on top of it.
        let dialog = ui
            .window()
            .with_winit_window(|w: &winit::window::Window| dialog.clone().set_parent(w))
            .unwrap_or(dialog);
        let future = dialog.pick_file();
        let queue = self.open_queue.clone();
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            if let Some(file) = pollster::block_on(future) {
                queue.lock().unwrap().push(file.path().to_path_buf());
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_instance_tick();
                    }
                });
            }
        });
    }

    /// Before quitting: save every tab.
    pub fn shutdown(&mut self) {
        self.save_position(true);
    }

    /// Ctrl+W / ⌘W, like a browser: closes the visible tab. The last tab goes back to the start
    /// screen instead; on the start screen it closes the window.
    pub fn close_tab(&mut self) {
        self.close_tab_at(self.active);
    }

    pub fn close_tab_at(&mut self, index: usize) {
        let ui = self.ui();
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() > 1 {
            let old_active = self.active;
            self.active = index;
            self.save_position(true);
            let tab = self.tabs.remove(index);
            tab.apply(PlayerCommand::Stop);
            self.graveyard.push(tab);
            self.active = if old_active > index {
                old_active - 1
            } else if old_active == index {
                index.min(self.tabs.len() - 1)
            } else {
                old_active
            };
            self.after_tab_switch();
        } else if self.tab().loaded {
            self.save_position(true);
            self.tab_mut().reset_media();
            self.apply(PlayerCommand::Stop);
            ui.set_has_media(false);
            self.refresh_history();
            if ui.window().is_fullscreen() {
                self.toggle_fullscreen();
            }
            self.sync();
        } else {
            let _ = ui.hide();
        }
    }

    /// Opens `path` in a new tab and shows it (D-012).
    pub fn open_in_new_tab(&mut self, path: &Path) {
        if !self.tab().loaded {
            self.open(path);
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        match Tab::new(id, self.ui.clone(), self.dirty.clone()) {
            Ok(tab) => {
                self.pause_active();
                self.tabs.push(tab);
                self.active = self.tabs.len() - 1;
                self.open(path);
                self.after_tab_switch();
            }
            Err(e) => tracing::warn!("new tab: {e}"),
        }
    }

    pub fn activate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active {
            return;
        }
        self.pause_active();
        self.active = index;
        self.after_tab_switch();
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab.
    pub fn cycle_tab(&mut self, step: isize) {
        let n = self.tabs.len() as isize;
        if n > 1 {
            let next = (self.active as isize + step).rem_euclid(n) as usize;
            self.activate_tab(next);
        }
    }

    /// A tab going to the background pauses and remembers where it was.
    fn pause_active(&mut self) {
        self.save_position(true);
        self.apply(PlayerCommand::Pause);
    }

    fn after_tab_switch(&mut self) {
        let ui = self.ui();
        ui.set_has_media(self.tab().loaded);
        ui.set_thumbnail_ready(false);
        self.subtitles_lifted = !self.subtitles_lifted; // re-apply for the new tab
        self.sync();
        ui.window().request_redraw();
        self.poke();
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn tab_labels(&self) -> Vec<String> {
        self.tabs.iter().map(Tab::label).collect()
    }

    /// Something happened that should show the controls.
    pub fn poke(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn toggle_fullscreen(&mut self) {
        let ui = self.ui();
        let fs = !ui.window().is_fullscreen();
        ui.window().set_fullscreen(fs);
        ui.set_fullscreen(fs);
        self.poke();
    }

    pub fn flash(&self, icon: Image, text: impl Into<SharedString>) {
        let ui = self.ui();
        ui.set_bezel_icon(icon);
        ui.set_bezel_text(text.into());
        ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
    }

    pub fn update_controls(&mut self) {
        let ui = self.ui();
        let fullscreen = ui.window().is_fullscreen();
        if ui.get_fullscreen() != fullscreen {
            ui.set_fullscreen(fullscreen);
        }
        let maximized = ui.window().is_maximized();
        if ui.get_maximized() != maximized {
            ui.set_maximized(maximized);
        }
        let paused = self.state().paused;
        let recent = self.last_activity.elapsed() < CONTROLS_TIMEOUT;
        let from_key = self.last_key.elapsed() < CONTROLS_TIMEOUT;
        let visible = ui.get_has_media()
            && (paused
                || ui.get_pointer_over_controls()
                || ui.get_scrubbing()
                || (recent && (self.pointer_inside || fullscreen))
                || from_key);
        if ui.get_controls_visible() != visible {
            ui.set_controls_visible(visible);
        }
        // Lift subtitles above the controls while they are up.
        if visible != self.subtitles_lifted {
            self.subtitles_lifted = visible;
            let height = ui
                .window()
                .size()
                .to_logical(ui.window().scale_factor())
                .height;
            let covered = if visible {
                (CONTROLS_HEIGHT / height.max(1.0)) as f64
            } else {
                0.0
            };
            self.tab().player.set_bottom_inset(covered);
        }
        // Only hide the cursor in full screen (like YouTube). In a window the cursor always stays.
        let cursor_hidden = fullscreen && !visible && !paused;
        if ui.get_cursor_hidden() != cursor_hidden {
            ui.set_cursor_hidden(cursor_hidden);
            // Slint only applies a new cursor on the next pointer event; tell the window directly.
            ui.window().with_winit_window(|w: &winit::window::Window| {
                w.set_cursor_visible(!cursor_hidden);
            });
        }
    }

    pub fn seek_hover(&mut self, fraction: f32) {
        let duration = self.duration();
        if duration <= 0.0 {
            return;
        }
        let ui = self.ui.clone();
        self.tab_mut()
            .request_thumbnail(fraction as f64 * duration, &ui);
    }

    pub fn scrub(&mut self, fraction: f32) {
        self.seek_hover(fraction);
        // mpv coalesces seeks, but there is no point in sending more than ~30 per second.
        if self.last_scrub.elapsed() >= Duration::from_millis(30) {
            self.last_scrub = Instant::now();
            self.tab().player.scrub(fraction as f64 * self.duration());
        }
    }

    /// "0:34 · Middle part"
    pub fn describe(&self, fraction: f32) -> SharedString {
        let t = fraction as f64 * self.duration();
        let clock = Clock(t).to_string();
        match view::marker_at(self, t) {
            Some(title) => format!("{clock} · {title}").into(),
            None => clock.into(),
        }
    }
}

pub fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Worker-thread part of opening: fingerprint, remember the path, look up resume and bookmarks.
fn prepare_open(tab: TabId, path: PathBuf, library: Option<&Library>) -> OpenReady {
    let mut ready = OpenReady {
        tab,
        path,
        media: None,
        start: None,
        bookmarks: Vec::new(),
    };
    let Some(lib) = library else {
        return ready;
    };
    let id = match vuna_library::fingerprint(&ready.path) {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!("fingerprint {}: {e}", ready.path.display());
            return ready;
        }
    };
    let title = crate::folder::file_name(&ready.path);
    if let Err(e) = lib.record_open(&id, &ready.path, &title, None) {
        tracing::warn!("record_open: {e}");
    }
    ready.start = lib
        .playback(&id)
        .ok()
        .flatten()
        .and_then(|rec| vuna_core::resume_position(&rec));
    ready.bookmarks = lib.bookmarks(&id).unwrap_or_default();
    ready.media = Some(id);
    ready
}
