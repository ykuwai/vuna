//! Window-level state: the open tabs and everything about the controls that isn't per video.

mod autoplay;
mod dragout;
mod drop;
pub mod duplicates;
pub mod filters;
mod hover;
mod library;
mod menu;
mod moves;
mod palette;
mod panel_order;
mod queue;
mod search;
mod sleep;
mod tabcard;
mod tabs;

pub use drop::DropEvent;
pub use sleep::limit_malloc_arenas;

use crate::tab::Tab;
use crate::{AppWindow, view};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, Image, SharedString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{
    AppStatus, Bookmark, Clock, MediaId, PlayerCommand, PlayerState, SeekTarget, TabId, TabStatus,
    WindowId,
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
/// Skips closer together than this add up in the skip cue (it stays for a little less, then fades).
const SKIP_STREAK: Duration = Duration::from_millis(1200);
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// Result of the background part of opening a file (fingerprint, resume, bookmarks).
pub struct OpenReady {
    tab: TabId,
    path: PathBuf,
    media: Option<MediaId>,
    start: Option<f64>,
    bookmarks: Vec<Bookmark>,
    scenes_done: bool,
    /// The speed remembered for the file's folder (D-044); `None` means normal speed.
    speed: Option<f64>,
}

/// One window's state (D-062): its tabs, its side panel, its queue. What all windows share
/// (the library, the settings, tab ids, the MCP status) comes from `windows::Shared`.
pub struct App {
    pub ui: slint::Weak<AppWindow>,
    /// Which window this is.
    pub window: WindowId,
    /// Always at least one tab.
    tabs: Vec<Tab>,
    active: usize,
    /// Tab ids, unique across all windows.
    ids: crate::windows::TabIds,
    /// Next number for a tab's place in the strip (0 is the permanent Home).
    strip_seq: u64,
    /// The picture made for the card under a tab (see `tabcard`), and its request counter.
    tab_card_frame: Option<tabcard::CardFrame>,
    tab_card_generation: Arc<std::sync::atomic::AtomicU64>,
    /// Shared "a player changed" flag, see `Tab::new`.
    dirty: Arc<AtomicBool>,

    pub last_activity: Instant,
    /// Skips pressed in a row: seconds jumped so far (signed) and when, so the skip cue counts up
    /// "10 seconds", "20 seconds"... like YouTube.
    pub jump_streak: (f64, Instant),
    pub last_key: Instant,
    pub pointer_inside: bool,
    /// Where the pointer is in the window (logical), while it is inside.
    pub pointer: std::rc::Rc<std::cell::Cell<Option<slint::LogicalPosition>>>,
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
    /// Videos autoplay chose for tabs whose video ended, waiting for the UI thread.
    pending_autoplay: Arc<Mutex<Vec<autoplay::Next>>>,
    /// Start position to force for a tab's pending open (Ctrl+Shift+T).
    pending_start: Option<(TabId, f64)>,
    /// Start-screen data (recent videos, last folder), built on a worker thread.
    pub home: Arc<Mutex<crate::home::HomeData>>,
    /// Which Home page is showing (Home, History, a folder): always the page of the browse tab
    /// in front (or the one that was in front last, while a video tab shows). Change it with
    /// `navigate_front` or `replace_page`, which keep the browse tab's history in step.
    pub page: crate::home::Page,
    /// Browse tabs (D-056), leftmost first. The first is the permanent Home. Never empty.
    pub browse: Vec<crate::browse::BrowseTab>,
    /// The browse tab in front, or the one that was in front last while a video tab shows.
    pub active_browse: usize,
    /// A scroll position to give the page once its data is in (see `view::apply_pending_scroll`).
    pub pending_scroll: std::cell::Cell<Option<f32>>,
    /// Snapshots for the MCP server's `get_status`: this window's part is refreshed on every
    /// sync.
    status_board: Arc<Mutex<crate::mcp_host::StatusBoard>>,
    /// Decoded Home thumbnails, so a sync doesn't reload PNGs.
    pub thumb_images: std::cell::RefCell<std::collections::HashMap<PathBuf, slint::Image>>,
    /// Recently closed tabs (path, position), newest last, for Ctrl+Shift+T.
    closed_tabs: Vec<(PathBuf, f64)>,
    /// Home data version last pushed to the UI, and the page it was pushed for.
    pub home_applied: std::cell::Cell<u64>,
    pub home_applied_page: std::cell::RefCell<Option<crate::home::Page>>,
    /// Identity of the page last shown, to fade the content when it changes (D-063).
    pub page_fade_key: std::cell::RefCell<String>,
    /// A browse tab is in front, instead of a video tab.
    pub showing_home: bool,
    /// Sidebar folder tree: expanded folders, and subfolder listings (made on a worker thread).
    pub tree_expanded: std::collections::HashSet<PathBuf>,
    /// Videos to play after the current one (per window, not saved; like YouTube's queue).
    pub queue: std::collections::VecDeque<PathBuf>,
    /// Files waiting for a thumbnail (queue rows), and whether the worker is running.
    thumb_jobs: Arc<Mutex<std::collections::VecDeque<PathBuf>>>,
    thumb_worker: Arc<AtomicBool>,
    /// What the side panel's file and queue rows were last built from (see `view::sync`).
    pub panel_sig: std::cell::Cell<u64>,
    /// Hash of the same-folder list and the playing video, for scrolling the panel to it.
    pub reveal_sig: std::cell::Cell<u64>,
    /// Set while the user's own drag-and-drop reorder is applied: the list must not jump.
    pub reveal_quiet: std::cell::Cell<bool>,
    /// Settings (shared with main.rs, so neither side saves a stale copy over the other).
    pub prefs: std::rc::Rc<std::cell::RefCell<crate::prefs::Prefs>>,
    /// The search box and its results page (see `app/search.rs`).
    pub search: search::SearchState,
    /// The command palette's rows while it is open (see `app/palette.rs`).
    palette: palette::Palette,
    /// Bumped by every `refresh_history`; see there.
    home_gen: Arc<std::sync::atomic::AtomicU64>,
    /// What the open right-click menu belongs to.
    menu_target: Option<menu::Target>,
    /// What text typed into the menu is for (new playlist, rename).
    menu_input: Option<menu::Input>,
    /// Hover previews on Home cards (created on first hover).
    pub preview: Option<crate::preview::Preview>,
    /// Where each card's preview was left, so hovering it again carries on from there (the
    /// user may have moved it with the card's bar). Forgotten when the page changes.
    pub preview_left_at: std::collections::HashMap<PathBuf, f64>,
    pub tree_children: Arc<Mutex<std::collections::HashMap<PathBuf, Vec<PathBuf>>>>,
    /// Paths of the rows currently shown in the sidebar tree (index = row).
    pub tree_rows: std::cell::RefCell<Vec<PathBuf>>,
    /// Thumbnails, durations and progress for the "same folder" list, by file.
    pub sibling_thumbs: Arc<Mutex<std::collections::HashMap<PathBuf, crate::home::VideoEntry>>>,
    /// The folder listing is in an order the user gave by dragging (D-060).
    pub folder_custom: Arc<AtomicBool>,
    /// The file for which the folder was last re-listed (see `refresh_folder`).
    folder_relisted_for: Option<PathBuf>,
    /// A video marked "not interested" that the folder listing kept only because it was
    /// playing; once another one plays, the folder is listed again without it (D-034).
    folder_kept: Arc<Mutex<Option<PathBuf>>>,
    /// A folder picked in the "Open folder" dialog, waiting for the UI thread.
    pub folder_queue: Arc<Mutex<Option<PathBuf>>>,
    /// Files to open as tabs, from the file dialog and from later launches (see `instance`).
    pub open_queue: Arc<Mutex<Vec<PathBuf>>>,
    /// Closed tabs (and when they closed) wait here: their mpv render contexts must be freed
    /// while the window's GL context is current, which stalls the UI thread for a moment, so
    /// it waits until the tab strip's close animation has played (see `retire_closed_tabs`).
    graveyard: Vec<(Instant, Tab)>,
    /// Players and renderers of tabs that fell asleep, freed on the next frame like `graveyard`.
    pub retired: Vec<crate::tab::Remains>,
    /// Counts tab switches; `Tab::last_shown` holds its value when the tab was last shown.
    shown_clock: u64,
    /// Files and folders being dragged onto the window, and the drop in progress.
    drop: drop::DropState,
    /// The duplicates page (see `app/duplicates.rs`).
    dupes: duplicates::State,
}

/// Asks the window for a refresh from a worker thread.
pub(crate) fn tick(ui: &slint::Weak<AppWindow>) {
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui.upgrade() {
            ui.invoke_sync_tick();
        }
    });
}

/// "Up next" thumbnails for the first files of a folder listing, one by one (cached on disk
/// for next time). Stops when the panel has moved on to another folder. Worker thread.
pub(crate) fn load_sibling_thumbs(
    dir: &Path,
    files: &[PathBuf],
    folder: &Mutex<Option<FolderListing>>,
    thumbs: &Mutex<std::collections::HashMap<PathBuf, crate::home::VideoEntry>>,
    library: Option<Arc<Library>>,
    ui: &slint::Weak<AppWindow>,
) {
    let Some(lib) = library else { return };
    for path in files.iter().take(60) {
        if thumbs.lock().unwrap().contains_key(path) {
            continue;
        }
        let still_here = folder
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(d, _)| d == dir);
        if !still_here {
            return;
        }
        let mut entry = crate::home::VideoEntry::bare(path);
        crate::home::complete_entry(&lib, &mut entry);
        thumbs.lock().unwrap().insert(path.clone(), entry);
        tick(ui);
    }
}

/// How long a closed tab keeps its player: past the strip's close animation (`Theme.tab-motion`).
const RETIRE_AFTER: Duration = Duration::from_millis(300);

impl App {
    /// Ctrl+Shift+L: the opposite of the theme showing now, saved as the user's choice.
    pub fn toggle_theme(&mut self) {
        let ui = self.ui();
        let to_dark = !ui.global::<crate::Theme>().get_dark();
        let mode = if to_dark {
            vuna_core::Theme::Dark
        } else {
            vuna_core::Theme::Light
        };
        self.prefs.borrow_mut().theme = mode;
        self.prefs.borrow().save();
        crate::appearance::set_mode(mode);
        self.note(ui.global::<crate::Strings>().invoke_theme_note(to_dark));
    }

    /// The state of a new window, starting on Home. `dirty` is the window's "a player changed"
    /// flag (see `Tab::new`).
    pub fn new(
        ui: &AppWindow,
        shared: &crate::windows::Shared,
        window: WindowId,
        dirty: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let ids = shared.ids.clone();
        let first = Tab::new(ids.next(), ui.as_weak(), dirty.clone())?;
        let home = crate::browse::BrowseTab::new(ids.next(), crate::home::Page::Home);
        Ok(App {
            ui: ui.as_weak(),
            window,
            tabs: vec![first],
            active: 0,
            browse: vec![home],
            active_browse: 0,
            pending_scroll: Default::default(),
            ids,
            strip_seq: 1,
            tab_card_frame: None,
            tab_card_generation: tabcard::new_generation(),
            dirty,
            last_activity: Instant::now(),
            jump_streak: (0.0, Instant::now()),
            last_key: Instant::now() - CONTROLS_TIMEOUT,
            pointer_inside: false,
            pointer: Default::default(),
            last_click: None,
            ignore_clicks_until: Instant::now(),
            last_scrub: Instant::now(),
            subtitles_lifted: false,
            folder: Arc::default(),
            library: shared.library.clone(),
            pending_opens: Arc::default(),
            pending_start: None,
            home: Arc::default(),
            page: crate::home::Page::Home,
            status_board: shared.status.clone(),
            graveyard: Vec::new(),
            retired: Vec::new(),
            shown_clock: 0,
            drop: Default::default(),
            dupes: Default::default(),
            open_queue: Arc::default(),
            folder_queue: Arc::default(),
            folder_custom: Arc::default(),
            pending_autoplay: Arc::default(),
            folder_relisted_for: None,
            folder_kept: Arc::default(),
            sibling_thumbs: Arc::default(),
            tree_expanded: Default::default(),
            tree_children: Arc::default(),
            queue: Default::default(),
            thumb_jobs: Arc::default(),
            thumb_worker: Arc::default(),
            panel_sig: Default::default(),
            reveal_sig: Default::default(),
            reveal_quiet: Default::default(),
            home_gen: Arc::default(),
            prefs: shared.prefs.clone(),
            search: Default::default(),
            palette: Default::default(),
            menu_target: None,
            menu_input: None,
            preview: None,
            preview_left_at: Default::default(),
            tree_rows: Default::default(),
            showing_home: true,
            closed_tabs: Vec::new(),
            thumb_images: Default::default(),
            home_applied: Default::default(),
            home_applied_page: Default::default(),
            page_fade_key: Default::default(),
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
        match cmd {
            // Remembered for the folder (D-044).
            PlayerCommand::SetSpeed(_) | PlayerCommand::StepSpeed { .. } => {
                self.change_speed(self.active, cmd)
            }
            cmd => self.tab().apply(cmd),
        }
    }

    /// Refresh every tab's state snapshot and the window (after `sync-tick`).
    pub fn sync(&mut self) {
        self.dirty
            .store(false, std::sync::atomic::Ordering::Release);
        self.wake_active();
        let front = (!self.showing_home).then_some(self.active);
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            tab.set_visible(Some(i) == front);
            tab.refresh();
            if tab.state_is_current() {
                tab.waiting_at = None;
            }
        }
        self.play_queue_at_end();
        self.sync_preview();
        self.finish_opens();
        self.record_details();
        self.drain_scenes();
        self.refresh_folder();
        self.rest_tabs();
        self.publish_status();
        self.open_search_result_when_ready();
        self.report_open_tabs();
        self.finish_dupe_cleanups();
        let lists = (self.home_applied.get(), self.panel_sig.get());
        view::sync(self);
        self.sync_dupes();
        // A row playing highlights may be out of sight, or show another video once Home or the
        // side panel was rebuilt.
        self.check_row_preview(lists != (self.home_applied.get(), self.panel_sig.get()));
    }

    /// Lists the current video's folder on a worker thread when the folder changes.
    fn refresh_folder(&mut self) {
        let Some(dir) = self
            .current_path()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        else {
            return;
        };
        let current = self.current_path();
        // Up to date if it's this folder and it knows the current file. A file added to the
        // folder later makes it list again, once per file (so an unlisted type can't loop).
        let fresh = self
            .folder
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(d, files)| {
                *d == dir
                    && (files.is_empty()
                        || current.as_ref().is_none_or(|c| files.contains(c))
                        || self.folder_relisted_for == current)
            });
        let kept_elsewhere = self
            .folder_kept
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|k| current.as_ref() != Some(k));
        if fresh && !kept_elsewhere {
            return;
        }
        *self.folder_kept.lock().unwrap() = None;
        let playing = current.clone();
        self.folder_relisted_for = current;
        // Mark as in progress so we don't list twice.
        *self.folder.lock().unwrap() = Some((dir.clone(), Vec::new()));
        let folder = self.folder.clone();
        let library = self.library.clone();
        let kept = self.folder_kept.clone();
        let custom = self.folder_custom.clone();
        let thumbs = self.sibling_thumbs.clone();
        let sort = self.prefs.borrow().panel_sort(&dir);
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            // The custom order or the folder's sort, without the videos marked not interested
            // (D-034) except the one playing (see `folder::list_folder`).
            let list =
                crate::folder::list_folder(library.as_deref(), &dir, sort, playing.as_deref());
            *kept.lock().unwrap() = list.kept_playing;
            custom.store(list.custom, Ordering::Release);
            let files = list.files;
            {
                let mut slot = folder.lock().unwrap();
                if slot.as_ref().is_some_and(|(d, _)| *d == dir) {
                    *slot = Some((dir.clone(), files.clone()));
                }
            }
            tick(&ui);
            load_sibling_thumbs(&dir, &files, &folder, &thumbs, library, &ui);
        });
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        if let Some(p) = &self.tab().path {
            return Some(p.clone());
        }
        self.state()
            .media
            .as_ref()
            .map(|m| m.path.clone())
            .filter(|p| !p.as_os_str().is_empty())
    }

    /// Videos in the current folder and the index of the current one.
    pub fn siblings(&self) -> (Vec<PathBuf>, Option<usize>) {
        // Started from a playlist: its videos, in the playlist's own order (D-060).
        if let Some(ctx) = &self.tab().context
            && let Some(i) = self
                .current_path()
                .and_then(|c| ctx.paths.iter().position(|p| *p == c))
        {
            return (ctx.paths.clone(), Some(i));
        }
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
                self.open_keeping_context(&path);
                true
            }
            None => false,
        }
    }

    /// Opens a video of the same list (folder or playlist) in the visible tab: the playlist the
    /// tab was started from stays its context.
    pub fn open_keeping_context(&mut self, path: &Path) {
        let context = self.tab_mut().context.take();
        self.open(path);
        self.tab_mut().context = context;
    }

    /// Opens a video in the visible tab (or adds a subtitle file to it). The fingerprint is
    /// computed on a worker thread; playback starts from the saved position when there is one.
    pub fn open(&mut self, path: &Path) {
        self.open_at(path, None);
    }

    /// Like [`App::open`], but `start` (seconds) overrides the saved position.
    pub fn open_at(&mut self, path: &Path, start: Option<f64>) {
        self.open_at_tab(self.active, path, start, true);
    }

    /// Opens `path` in tab `index`. `show` brings the video to the front (the browse tab that
    /// was in front goes away); autoplay in a background tab opens without it. The tab
    /// forgets the playlist it was started from, unless the caller puts it back.
    pub(super) fn open_at_tab(
        &mut self,
        index: usize,
        path: &Path,
        start: Option<f64>,
        show: bool,
    ) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            self.tabs[index].add_subtitle(path);
            return;
        }
        if show {
            self.save_browse_scroll();
        }
        self.save_position(true);
        // A video moving on behind another tab leaves a preview on the page alone.
        if show {
            self.stop_preview();
            self.preview_left_at.clear();
        }
        self.start_open(index, path, start, false);
        if show {
            self.showing_home = false;
            self.ui().set_has_media(true);
        }
        self.poke();
    }

    /// Starts opening `path` in tab `index`: the fingerprint and the resume point are looked up
    /// on a worker thread, and `finish_opens` gives the file to mpv. `background`: the tab is
    /// not shown, so the file waits for mpv (it loads once the tab is first shown) and comes up
    /// paused, at its resume point. The tab forgets the playlist it was started from, unless
    /// the caller puts it back.
    fn start_open(&mut self, index: usize, path: &Path, start: Option<f64>, background: bool) {
        let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let ui = self.ui.clone();
        let library = self.library.clone();
        let pending = self.pending_opens.clone();
        // A video newly opened in a tab that showed none takes the right end of the strip.
        let seq = (!self.tabs[index].loaded).then(|| self.next_strip_seq());
        let tab = &mut self.tabs[index];
        tab.reset_media();
        tab.context = None;
        if let Some(seq) = seq {
            tab.seq = seq;
        }
        tab.loaded = true;
        tab.opening = Some(path.clone());
        tab.path = Some(path.clone());
        tab.open_paused = background;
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
    }

    /// Opens `path` in a new tab without switching to it, like a middle click on a link
    /// (D-058). The video waits paused at its resume point until the tab is first shown. A
    /// video already open in a tab is left alone (the note says so).
    pub fn open_in_background(&mut self, path: &Path, start: Option<f64>) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            return;
        }
        let wanted = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self
            .tabs
            .iter()
            .any(|t| t.loaded && t.path.as_deref() == Some(wanted.as_path()))
        {
            let text = self.ui().global::<crate::Strings>().get_already_open();
            self.note(text);
            return;
        }
        let index = match self.tabs.iter().position(|t| !t.loaded) {
            Some(i) => i,
            None => {
                let id = self.ids.next();
                match Tab::new(id, self.ui.clone(), self.dirty.clone()) {
                    Ok(tab) => {
                        self.tabs.push(tab);
                        self.tabs.len() - 1
                    }
                    Err(e) => {
                        tracing::warn!("new tab: {e}");
                        return;
                    }
                }
            }
        };
        self.start_open(index, &wanted, start, true);
        self.note_opened_in_new_tab();
        self.sync();
    }

    /// The click being handled was a middle click or one with Ctrl (⌘) held: what it points at
    /// opens in a new tab in the background (see `ClickIntent` in intent.slint).
    pub fn background_click(&self) -> bool {
        self.ui().global::<crate::ClickIntent>().get_background()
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
            let start = match self.pending_start {
                Some((id, t)) if id == tab.id => {
                    self.pending_start = None;
                    Some(t)
                }
                _ => r.start,
            };
            tab.opening = None;
            tab.media = r.media;
            tab.bookmarks = r.bookmarks;
            tab.scenes_done = r.scenes_done;
            tab.last_saved = Instant::now();
            tab.mpv_path = Some(r.path.clone());
            // mpv's speed belongs to the player, not the file: every open sets the folder's
            // speed, or normal speed, so one folder's speed never leaks into another (D-044).
            tab.apply(PlayerCommand::SetSpeed(r.speed.unwrap_or(1.0)));
            if std::mem::take(&mut tab.open_paused) {
                tab.waiting_at = Some(start.unwrap_or(0.0));
                tab.open_paused_at(&r.path, start);
            } else {
                tab.apply(PlayerCommand::Open {
                    path: r.path,
                    start,
                });
            }
            if let Some(speed) = r.speed
                && self.tabs.get(self.active).is_some_and(|t| t.id == r.tab)
            {
                let ui = self.ui();
                self.note(format!(
                    "{} {}x",
                    ui.global::<crate::Strings>().get_folder_speed(),
                    speed
                ));
            }
        }
    }

    /// The user (keys, the speed menu) or an assistant changed the speed of tab `index`: it
    /// applies now, and is remembered for the video's folder so the next video opened there
    /// starts at it. Normal speed forgets the folder's speed (D-044).
    pub fn change_speed(&self, index: usize, cmd: PlayerCommand) {
        let tab = &self.tabs[index];
        let target = match cmd {
            PlayerCommand::SetSpeed(s) => s,
            PlayerCommand::StepSpeed { faster } => {
                vuna_core::command::step_speed(tab.state.speed, faster)
            }
            other => return tab.apply(other),
        }
        .clamp(0.1, 4.0);
        tab.apply(PlayerCommand::SetSpeed(target));
        if let (Some(lib), Some(dir)) = (&self.library, tab.path.as_deref().and_then(Path::parent))
            && let Err(e) = lib.set_folder_speed(dir, target)
        {
            tracing::warn!("set_folder_speed: {e}");
        }
    }

    /// Once the title and duration are known, store them with the file.
    fn record_details(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        for tab in &mut self.tabs {
            if tab.details_recorded || !tab.state_is_current() {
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

    /// Saves the position of every tab: always when `force`, otherwise every few seconds while
    /// a tab plays (in the background too) and once when its playback pauses.
    pub fn save_position(&mut self, force: bool) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        for tab in self.tabs.iter_mut() {
            let Some(id) = tab.media.clone() else {
                continue;
            };
            if !tab.state_is_current() {
                continue;
            }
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

    /// "Create chapters from scene changes": scan the visible video in the background. Cuts are
    /// saved as scene bookmarks while they stream in. Once per video (D-039).
    pub fn detect_scenes(&mut self) {
        let tab = self.tab();
        let (Some(path), Some(_)) = (tab.path.clone(), tab.media.clone()) else {
            return;
        };
        if tab.scenes.is_some() || tab.scenes_done {
            return;
        }
        let events: Arc<Mutex<Vec<vuna_player::SceneEvent>>> = Arc::default();
        let sink = events.clone();
        let ui = self.ui.clone();
        let detector = match vuna_player::SceneDetector::start(&path, move |e| {
            sink.lock().unwrap().push(e);
            let ui = ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        }) {
            Ok(d) => d,
            Err(e) => {
                tracing::warn!("scene detection: {e}");
                return;
            }
        };
        self.tab_mut().scenes = Some(crate::tab::SceneScan {
            _detector: detector,
            events,
            cuts: Vec::new(),
            progress: 0.0,
            saved_cuts: 0,
        });
        self.sync();
    }

    fn drain_scenes(&mut self) {
        let lib = self.library.clone();
        let mut reload = false;
        for tab in &mut self.tabs {
            let Some(scan) = tab.scenes.as_mut() else {
                continue;
            };
            let events: Vec<vuna_player::SceneEvent> =
                std::mem::take(&mut *scan.events.lock().unwrap());
            let mut done = false;
            for e in events {
                match e {
                    vuna_player::SceneEvent::Cut(t) => scan.cuts.push(t),
                    vuna_player::SceneEvent::Progress(p) => scan.progress = p,
                    vuna_player::SceneEvent::Done => done = true,
                }
            }
            // Save as they arrive so chapters show up while the scan runs.
            if (scan.cuts.len() != scan.saved_cuts || done)
                && let (Some(lib), Some(media)) = (&lib, &tab.media)
            {
                let cuts = crate::tab::chapter_cuts(
                    &scan.cuts,
                    tab.state.duration(),
                    &crate::tab::kept_marks(&tab.bookmarks),
                );
                match lib.replace_scene_bookmarks(media, &cuts) {
                    Ok(_) => {
                        scan.saved_cuts = scan.cuts.len();
                        tab.bookmarks = lib.bookmarks(media).unwrap_or_default();
                        reload = true;
                    }
                    Err(e) => tracing::warn!("replace_scene_bookmarks: {e}"),
                }
            }
            if done {
                tab.scenes = None;
                tab.scenes_done = true;
                if let (Some(lib), Some(media)) = (&lib, &tab.media)
                    && let Err(e) = lib.set_scenes_scanned(media)
                {
                    tracing::warn!("set_scenes_scanned: {e}");
                }
                reload = true;
            }
        }
        let _ = reload;
    }

    /// Progress text for the chapter panel's scene button ("" when idle).
    pub fn scene_status(&self, scanning_word: &str, found_word: &str) -> String {
        match &self.tab().scenes {
            Some(scan) => format!(
                "{scanning_word} {:.0}% · {} {found_word}",
                scan.progress * 100.0,
                crate::tab::chapter_cuts(
                    &scan.cuts,
                    self.tab().state.duration(),
                    &crate::tab::kept_marks(&self.tab().bookmarks)
                )
                .len()
            ),
            None => String::new(),
        }
    }

    /// Right-click "Add a chapter here": adds a bookmark at `time` and returns its row in the
    /// chapter panel, so the caller can open the panel with that row being renamed.
    pub fn add_chapter_at(&mut self, time: f64) -> Option<usize> {
        let lib = self.library.clone()?;
        let id = self.tab().media.clone()?;
        let bookmark = lib.add_bookmark(&id, time, None).ok()?;
        self.reload_bookmarks();
        self.tab()
            .markers()
            .iter()
            .position(|m| m.bookmark == Some(bookmark.id))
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
        let starts: Vec<f64> = self.tab().markers().iter().map(|m| m.time).collect();
        let st = self.state();
        let t = SeekTarget::Chapter(step).resolve(st.position, st.duration(), &starts);
        self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
    }

    /// Rebuilds the Home pages' data on a worker thread, then fills in thumbnails one by one.
    pub fn refresh_history(&self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let slot = self.home.clone();
        let ui = self.ui.clone();
        let page = self.page.clone();
        let sort = self.folder_sort();
        let tree = self.tree_children.clone();
        // Only the newest refresh may write: an older one finishing late would bring back what
        // was just removed.
        let generation = self.home_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let current = self.home_gen.clone();
        let latest = move || current.load(Ordering::Acquire) == generation;
        std::thread::spawn(move || {
            let tick = |ui: &slint::Weak<AppWindow>| {
                let ui = ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.invoke_sync_tick();
                    }
                });
            };
            let mut data = crate::home::HomeData::load(&lib, &page, sort);
            // Whether saved folders have subfolders decides their chevron in the sidebar.
            for (dir, _) in &data.saved {
                if !tree.lock().unwrap().contains_key(dir) {
                    let subs = crate::folder::subfolders(dir);
                    tree.lock().unwrap().insert(dir.clone(), subs);
                }
            }
            let pending: Vec<crate::home::VideoEntry> = data
                .all_entries_mut()
                .filter(|e| e.thumbnail.is_none())
                .map(|e| e.clone())
                .collect();
            {
                let mut home = slot.lock().unwrap();
                if !latest() {
                    return;
                }
                data.version = home.version + 1;
                *home = data;
            }
            tick(&ui);
            // Once per run, after Home is up (it stats every recorded path, slow on a network
            // drive): forget paths recorded for the wrong media (see `Tab::state_is_current`).
            static PRUNED: std::sync::Once = std::sync::Once::new();
            let mut pruned = 0;
            PRUNED.call_once(|| match lib.prune_mismatched_paths() {
                Ok(n) => pruned = n,
                Err(e) => tracing::warn!("prune_mismatched_paths: {e}"),
            });
            if pruned > 0 {
                tracing::info!("forgot {pruned} paths recorded for the wrong media");
                let mut again = crate::home::HomeData::load(&lib, &page, sort);
                let mut home = slot.lock().unwrap();
                if !latest() {
                    return;
                }
                again.version = home.version + 1;
                *home = again;
                drop(home);
                tick(&ui);
            }
            // Thumbnails appear one by one as they are made (cached for next time).
            for mut entry in pending {
                crate::home::complete_entry(&lib, &mut entry);
                {
                    let mut home = slot.lock().unwrap();
                    if !latest() {
                        return; // another refresh took over
                    }
                    for e in home.all_entries_mut().filter(|e| e.path == entry.path) {
                        *e = entry.clone();
                    }
                    home.version += 1;
                }
                tick(&ui);
            }
        });
    }

    /// Sidebar tree: expand or collapse the folder at `row` (its chevron).
    pub fn toggle_tree(&mut self, row: usize) {
        let Some(dir) = self.tree_rows.borrow().get(row).cloned() else {
            return;
        };
        let expand = !self.tree_expanded.contains(&dir);
        self.set_tree_expanded(&dir, expand);
    }

    /// Expands (listing its subfolders on a worker thread) or collapses a sidebar folder.
    pub fn set_tree_expanded(&mut self, dir: &Path, expand: bool) {
        if !expand {
            self.tree_expanded.remove(dir);
        } else if self.tree_expanded.insert(dir.to_path_buf()) {
            // Listed on every expand (cheap), so the tree follows changes on disk.
            let children = self.tree_children.clone();
            let ui = self.ui.clone();
            let dir = dir.to_path_buf();
            std::thread::spawn(move || {
                // One level further too, so leaf folders show no chevron.
                let subs = crate::folder::subfolders(&dir);
                let grand: Vec<_> = subs
                    .iter()
                    .map(|s| (s.clone(), crate::folder::subfolders(s)))
                    .collect();
                let mut map = children.lock().unwrap();
                for (sub, list) in grand {
                    map.insert(sub, list);
                }
                map.insert(dir, subs);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.invoke_sync_tick();
                    }
                });
            });
        }
        self.sync();
    }

    /// The breadcrumb of the folder page being shown (empty on other pages).
    pub fn crumbs(&self) -> Vec<PathBuf> {
        let crate::home::Page::Folder(dir) = &self.page else {
            return Vec::new();
        };
        let saved: Vec<PathBuf> = self
            .home
            .lock()
            .unwrap()
            .saved
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        crate::home::breadcrumb(dir, &saved)
    }

    /// A breadcrumb step on the folder page.
    pub fn open_crumb(&mut self, index: usize) {
        if let Some(dir) = self.crumbs().get(index).cloned() {
            self.show_page(crate::home::Page::Folder(dir));
        }
    }

    /// Alt+Up on a folder page: the folder above, as long as it's inside a sidebar folder.
    pub fn folder_up(&mut self) -> bool {
        let crumbs = self.crumbs();
        if !self.showing_home || crumbs.len() < 2 {
            return false;
        }
        self.show_page(crate::home::Page::Folder(crumbs[crumbs.len() - 2].clone()));
        true
    }

    /// A subfolder tile on the folder page.
    pub fn open_subfolder(&mut self, index: usize) {
        let dir = self
            .home
            .lock()
            .unwrap()
            .page_folders
            .get(index)
            .map(|f| f.path.clone());
        if let Some(dir) = dir {
            self.show_page(crate::home::Page::Folder(dir));
        }
    }

    /// Opens the folder at sidebar tree `row` (a folder page on Home).
    pub fn open_tree_row(&mut self, row: usize) {
        let dir = self.tree_rows.borrow().get(row).cloned();
        if let Some(dir) = dir {
            self.show_page(crate::home::Page::Folder(dir));
        }
    }

    /// Navigates the browse tab in front to `page` (sidebar, "See all"), like a link in a
    /// browser. While a video tab shows, the browse tab seen last is navigated and brought
    /// forward.
    pub fn show_page(&mut self, page: crate::home::Page) {
        self.stop_preview();
        self.preview_left_at.clear();
        if !matches!(page, crate::home::Page::Search(..)) {
            self.leave_search();
        }
        self.navigate_front(page);
        if !self.showing_home {
            self.go_home();
        } else {
            self.refresh_history();
        }
    }

    /// The video behind a Home click: `section` -1 = recent cards, -2 = the page's grid,
    /// otherwise a folder section on Home.
    pub fn home_video(&self, section: i32, index: usize) -> Option<PathBuf> {
        self.home_entry(section, index).map(|e| e.path)
    }

    /// A card on Home: `section` -1 is "recently watched", -2 the page's grid, -3 the queue
    /// (Library page), -4 "next episodes", 0.. a folder. The side panel's rows count too: -10
    /// is the videos in the same folder, -12 the queue.
    pub fn home_entry(&self, section: i32, index: usize) -> Option<crate::home::VideoEntry> {
        if matches!(section, -3 | -10 | -12) {
            let path = if section == -10 {
                self.siblings().0.get(index).cloned()?
            } else {
                self.queue.get(index).cloned()?
            };
            return Some(
                self.sibling_thumbs
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| crate::home::VideoEntry::bare(&path)),
            );
        }
        let home = self.home.lock().unwrap();
        let list = match section {
            -1 => &home.recent,
            -2 => &home.page_videos,
            -4 => &home.next_up,
            s => &home.folders.get(usize::try_from(s).ok()?)?.videos,
        };
        list.get(index).cloned()
    }

    /// This window's part of the MCP status: its tabs, `active` meaning in front here (the
    /// board decides which window counts, see `StatusBoard::merged`).
    fn publish_status(&self) {
        let status = AppStatus {
            // The tabs holding a video, as the strip shows them. The empty tab kept after the
            // last video closed (or moved to another window) still has mpv's last state.
            tabs: self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, t)| t.loaded)
                .map(|(i, t)| {
                    let mut state = t.state.clone();
                    if let Some(media) = state.media.as_mut() {
                        media.id = t.media.clone();
                    }
                    TabStatus {
                        tab: t.id,
                        window: self.window,
                        active: i == self.active && !self.showing_home,
                        state,
                    }
                })
                .collect(),
            browse_tabs: self
                .browse_locations()
                .into_iter()
                .map(|(tab, active, kind, location)| vuna_core::BrowseTabStatus {
                    tab,
                    window: self.window,
                    active,
                    kind: kind.into(),
                    location,
                })
                .collect(),
            windows: Vec::new(),
        };
        self.status_board
            .lock()
            .unwrap()
            .publish(self.window, status);
    }

    /// Whether a tab (video or browse) with this id is in this window.
    pub fn has_tab(&self, id: TabId) -> bool {
        self.tabs.iter().any(|t| t.id == id) || self.browse.iter().any(|t| t.id == id)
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
            if tab.is_none() && self.showing_home {
                // From Home, like any other open (D-015): a tab of its own.
                self.open_in_new_tab(&path);
                if let (Some(t), Some(tab)) = (start, self.tabs.get(self.active))
                    && tab.opening.is_some()
                {
                    self.pending_start = Some((tab.id, t));
                }
                return Ok(());
            }
            if index != self.active {
                // Switch properly, so the tab is in front (and woken) before the file opens.
                self.activate_tab(index);
            }
            self.open_at(&path, start);
            return Ok(());
        }
        // Without a tab named, the command is for the video in front; a named tab may play in
        // the background (D-058).
        let has_video = if tab.is_some() {
            self.tabs[index].loaded
        } else {
            self.ui().get_has_media()
        };
        if !has_video {
            return Err("no video is open; use `open` first".into());
        }
        if self.tabs[index].asleep() && index != self.active {
            // A sleeping tab is paused already. Anything else needs its player, which only
            // loads the video when shown (it draws into the window): bring the tab forward.
            if cmd == PlayerCommand::Pause {
                return Ok(());
            }
            self.activate_tab(index);
        }
        let tab = &self.tabs[index];
        match cmd {
            // Bookmarks count as chapters.
            PlayerCommand::Seek(SeekTarget::Chapter(n)) if index == self.active => {
                self.jump_marker(n)
            }
            PlayerCommand::SetSpeed(_) | PlayerCommand::StepSpeed { .. } => {
                self.change_speed(index, cmd)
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
        // Parented to our window and raised when it shows (see `dialog`).
        let (dialog, parent) = crate::dialog::parented(&ui, dialog);
        let future = dialog.pick_file();
        crate::dialog::raise_when_shown(parent);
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

    /// Forget a video from the watch history (x on its card). `section` as in `home_video`.
    pub fn remove_recent(&mut self, section: i32, index: usize) {
        // Previews are named by card index, and the cards after this one move up: a running
        // preview would otherwise carry on under the next card's title.
        self.stop_preview();
        let media = {
            let home = self.home.lock().unwrap();
            let list = if section == -2 {
                &home.page_videos
            } else {
                &home.recent
            };
            list.get(index).and_then(|e| e.media.clone())
        };
        if let (Some(media), Some(lib)) = (media, self.library.clone()) {
            if let Err(e) = lib.remove_from_history(&media) {
                tracing::warn!("remove_from_history: {e}");
            }
            {
                let mut home = self.home.lock().unwrap();
                home.recent.retain(|r| r.media.as_ref() != Some(&media));
                home.page_videos
                    .retain(|r| r.media.as_ref() != Some(&media));
                home.version += 1;
            }
            // Remove just that row, so the other cards keep their instances and slide into the
            // gap (replacing the whole model would rebuild them in place).
            use slint::Model as _;
            let ui = self.ui();
            let model = if section == -2 {
                ui.get_page_videos()
            } else {
                ui.get_recent_items()
            };
            if let Some(vec) = model
                .as_any()
                .downcast_ref::<slint::VecModel<crate::RecentItem>>()
                && index < vec.row_count()
            {
                vec.remove(index);
            }
            self.sync();
            self.refresh_history();
        }
    }

    /// History page: forget every watched video (bookmarks and favorites stay).
    pub fn clear_history(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        if let Err(e) = lib.clear_history() {
            tracing::warn!("clear_history: {e}");
        }
        self.refresh_history();
    }

    /// x on a folder section: stop suggesting it on Home.
    pub fn hide_home_folder(&mut self, section: usize) {
        let dir = self
            .home
            .lock()
            .unwrap()
            .folders
            .get(section)
            .map(|f| f.path.clone());
        if let (Some(dir), Some(lib)) = (dir, self.library.clone()) {
            if let Err(e) = lib.hide_folder(&dir) {
                tracing::warn!("hide_folder: {e}");
            }
            {
                let mut home = self.home.lock().unwrap();
                home.folders.retain(|f| f.path != dir);
                home.version += 1;
            }
            self.sync();
        }
    }

    /// "Open folder": pick a folder, keep it in the sidebar, show it.
    pub fn add_folder_dialog(&self) {
        let dialog = rfd::AsyncFileDialog::new();
        let ui = self.ui();
        let (dialog, parent) = crate::dialog::parented(&ui, dialog);
        let future = dialog.pick_folder();
        crate::dialog::raise_when_shown(parent);
        let queue = self.folder_queue.clone();
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            if let Some(dir) = pollster::block_on(future) {
                *queue.lock().unwrap() = Some(dir.path().to_path_buf());
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.invoke_folder_picked();
                    }
                });
            }
        });
    }

    /// The folder chosen in `add_folder_dialog` (or "Add to sidebar" on a folder page).
    pub fn save_folder(&mut self, dir: &Path) {
        if let Some(lib) = &self.library
            && let Err(e) = lib.save_folder(dir)
        {
            tracing::warn!("save_folder: {e}");
        }
        self.show_page(crate::home::Page::Folder(dir.to_path_buf()));
    }

    /// "Use this moment as the thumbnail" for the visible video.
    pub fn set_thumbnail_at(&mut self, time: f64) -> bool {
        let (Some(lib), Some(media)) = (self.library.clone(), self.tab().media.clone()) else {
            return false;
        };
        match lib.set_thumbnail_time(&media, Some(time)) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("set_thumbnail_time: {e}");
                false
            }
        }
    }

    /// Copies a file's full path to the clipboard (Ctrl+Shift+C, right-click menus).
    pub fn copy_path(&self, path: &Path) {
        let ui = self.ui();
        let text = path.to_string_lossy().into_owned();
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => self.note(ui.global::<crate::Strings>().get_path_copied()),
            Err(e) => tracing::warn!("clipboard: {e}"),
        }
    }

    /// Copies the frame now on screen to the clipboard as an image (full source resolution,
    /// subtitles included, no OSD). The grab and the copy run on a worker thread, so playback
    /// never waits; the note appears when it is done.
    pub fn copy_frame(&self) {
        let Some(player) = self.tab().player() else {
            return;
        };
        let ui = self.ui.clone();
        player.grab_frame(move |grabbed| {
            let copied = grabbed
                .map_err(|e| e.to_string())
                .and_then(|f| crate::clipboard::set_image(f.width, f.height, f.rgba));
            if let Err(e) = &copied {
                tracing::warn!("copy frame: {e}");
            }
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui.upgrade() else { return };
                let strings = ui.global::<crate::Strings>();
                ui.set_bezel_icon(slint::Image::default());
                ui.set_bezel_text(if copied.is_ok() {
                    strings.get_frame_copied()
                } else {
                    strings.get_frame_copy_failed()
                });
                ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
            });
        });
    }

    /// Shows a file in the system file manager (Explorer, Finder, Files), selected.
    pub fn reveal(&self, path: &Path) {
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            if let Err(e) = opener::reveal(&path) {
                tracing::warn!("reveal {}: {e}", path.display());
            }
        });
    }

    /// Before quitting: save every tab.
    pub fn shutdown(&mut self) {
        self.save_position(true);
    }

    /// Ctrl+W / ⌘W, like a browser: closes the tab in front (the permanent Home stays).
    pub fn close_tab(&mut self) {
        self.close_front_tab();
    }

    pub fn close_tab_at(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let was_active = index == self.active;
        let old_active = self.active;
        // The tab in front before this one comes back (by id: the indexes are about to move).
        let back = (was_active && !self.showing_home)
            .then(|| self.previous_tab_id(crate::browse::TabRef::Video(index)))
            .flatten();
        self.active = index;
        self.save_position(true);
        if let Some(path) = self.tabs[index].path.clone() {
            let position = self.tabs[index].state.position;
            self.closed_tabs.push((path, position));
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
        if self.tabs.len() > 1 {
            let tab = self.tabs.remove(index);
            tab.apply(PlayerCommand::Stop);
            self.graveyard.push((Instant::now(), tab));
            // A frame after the animation, so that the tab is retired even when nothing moves.
            let ui = self.ui.clone();
            slint::Timer::single_shot(RETIRE_AFTER + Duration::from_millis(20), move || {
                if let Some(ui) = ui.upgrade() {
                    ui.window().request_redraw();
                }
            });
            self.active = if old_active > index {
                old_active - 1
            } else if was_active {
                index.min(self.tabs.len() - 1)
            } else {
                old_active
            };
            if was_active && !self.showing_home {
                match back.and_then(|id| self.tab_ref_by_id(id)) {
                    Some(crate::browse::TabRef::Browse(i)) => self.show_browse(i),
                    Some(crate::browse::TabRef::Video(i)) => {
                        self.active = i;
                        self.after_tab_switch();
                    }
                    None => self.after_tab_switch(),
                }
            } else {
                self.sync();
            }
        } else {
            // The last video: keep an empty tab and go back to the browse tabs.
            self.tab_mut().reset_media();
            self.apply(PlayerCommand::Stop);
            self.go_home();
        }
    }

    /// Disposes of closed tabs; call with the window's GL context current. Tabs closed less than
    /// `RETIRE_AFTER` ago wait unless `all` (the window is going away).
    pub fn retire_closed_tabs(&mut self, all: bool) {
        if self.graveyard.is_empty() {
            return;
        }
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.graveyard)
            .into_iter()
            .partition(|(closed, _)| all || closed.elapsed() >= RETIRE_AFTER);
        self.graveyard = wait;
        for (_, tab) in due {
            if all {
                drop(tab);
            } else {
                tab.retire();
            }
        }
    }

    /// Ctrl+Shift+T: reopen the most recently closed tab where it was left (like Chrome).
    pub fn reopen_closed_tab(&mut self) {
        while let Some((path, position)) = self.closed_tabs.pop() {
            if !path.is_file() {
                continue;
            }
            self.open_in_new_tab(&path);
            // open_in_new_tab resumes from the library; the closed tab's spot wins.
            if let Some(tab) = self.tabs.get_mut(self.active)
                && tab.opening.as_deref() == Some(path.as_path())
            {
                self.pending_start = Some((tab.id, position));
            }
            return;
        }
    }

    /// Back to the browse tabs: the one seen last comes forward. The visible video plays on.
    pub fn go_home(&mut self) {
        self.enter_browse(self.active_browse);
    }

    /// Opens `path` in a tab and shows it (D-012): a tab already showing that file is reused,
    /// otherwise an empty tab, otherwise a new one.
    pub fn open_in_new_tab(&mut self, path: &Path) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            self.open(path);
            return;
        }
        let wanted = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.loaded && t.path.as_deref() == Some(wanted.as_path()))
        {
            // Opened in the background and never shown: asked for now, it plays (the open that
            // waits for the tab's first frame is replaced by one that isn't paused).
            if let Some(start) = self.tabs[i].waiting_at.take() {
                self.tabs[i].apply(PlayerCommand::Open {
                    path: wanted.clone(),
                    start: Some(start),
                });
            }
            self.activate_tab(i);
            // A video that was watched to the end starts over, like YouTube.
            if self.tabs[i].state.eof {
                self.apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
                self.apply(PlayerCommand::Play);
            }
            return;
        }
        if let Some(i) = self.tabs.iter().position(|t| !t.loaded) {
            if i != self.active && !self.showing_home {
                self.leave_video();
            }
            self.active = i;
            self.open(&wanted);
            self.after_tab_switch();
            return;
        }
        let id = self.ids.next();
        match Tab::new(id, self.ui.clone(), self.dirty.clone()) {
            Ok(tab) => {
                if !self.showing_home {
                    self.leave_video();
                }
                self.tabs.push(tab);
                self.active = self.tabs.len() - 1;
                self.open(&wanted);
                self.after_tab_switch();
            }
            Err(e) => tracing::warn!("new tab: {e}"),
        }
    }

    pub fn activate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        if index == self.active && !self.showing_home {
            return;
        }
        if self.showing_home {
            self.save_browse_scroll();
        } else {
            self.leave_video();
        }
        self.active = index;
        self.showing_home = false;
        self.after_tab_switch();
    }

    /// Indices of tabs holding a video, in strip order.
    pub fn open_tab_indices(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| self.tabs[i].loaded)
            .collect()
    }

    /// Index of the tab with this id, if it is still open and holds a video (a strip entry).
    pub fn open_tab_by_id(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id && t.loaded)
    }

    /// A tab going to the background keeps playing (D-058: the sound of a video goes on while
    /// another tab is browsed), only its position is saved. Playing tabs are saved again every
    /// few seconds by `save_position`, whichever tab is in front.
    pub(super) fn leave_video(&mut self) {
        self.save_position(true);
    }

    fn after_tab_switch(&mut self) {
        self.clear_skip_cue();
        let ui = self.ui();
        ui.set_has_media(self.tab().loaded && !self.showing_home);
        ui.set_thumbnail_ready(false);
        self.subtitles_lifted = !self.subtitles_lifted; // re-apply for the new tab
        self.mark_shown();
        self.sync();
        ui.window().request_redraw();
        self.poke();
    }

    /// Renames a video file from inside vuna. Tabs showing it keep playing; the library, the
    /// folder list and Home follow the new name. On Windows an open file can't be renamed, so
    /// those tabs briefly close the file and reopen it at the same position.
    /// [`App::rename_file`], telling the user in the center of the window when it can't be done.
    /// True when the file was renamed.
    pub fn rename_file_or_explain(&mut self, old: &Path, new_name: &str) -> bool {
        match self.rename_file(old, new_name) {
            Ok(_) => true,
            Err(e) => {
                let ui = self.ui();
                let strings = ui.global::<crate::Strings>();
                let message = match e {
                    RenameError::Invalid => strings.get_name_invalid().to_string(),
                    RenameError::Exists => strings.get_name_exists().to_string(),
                    RenameError::Io(e) => e,
                };
                self.note(message);
                false
            }
        }
    }

    pub fn rename_file(&mut self, old: &Path, new_name: &str) -> Result<PathBuf, RenameError> {
        let new_name = renamed_file_name(old, new_name, cfg!(windows))?;
        let new = old.with_file_name(&new_name);
        if new == old {
            return Ok(new);
        }
        if new.exists() {
            return Err(RenameError::Exists);
        }
        let holders: Vec<usize> = (0..self.tabs.len())
            .filter(|&i| self.tabs[i].path.as_deref() == Some(old))
            .collect();
        // Everything of ours that may hold the file open lets go first: the seek-bar preview
        // and a scene scan (and, on Windows, where open files can't be renamed, the player).
        for &i in &holders {
            self.tabs[i].reset_thumbnails();
            self.tabs[i].scenes = None;
        }
        let reopen = cfg!(windows);
        let mut resume = Vec::new();
        if reopen {
            // A sleeping tab has no player holding the file; it wakes with the new name.
            for &i in holders.iter().filter(|&&i| !self.tabs[i].asleep()) {
                let st = &self.tabs[i].state;
                resume.push((i, st.position, st.paused));
                self.tabs[i].apply(PlayerCommand::Stop);
            }
        }
        if let Err(e) = std::fs::rename(old, &new) {
            // Put the stopped tabs back where they were.
            for &(i, position, paused) in &resume {
                self.tabs[i].apply(PlayerCommand::Open {
                    path: old.to_path_buf(),
                    start: Some(position),
                });
                if paused {
                    self.tabs[i].apply(PlayerCommand::Pause);
                }
            }
            return Err(RenameError::Io(e.to_string()));
        }
        for &i in &holders {
            let tab = &mut self.tabs[i];
            tab.path = Some(new.clone());
            tab.reset_thumbnails();
            tab.title_override = new.file_stem().map(|s| s.to_string_lossy().into_owned());
        }
        for (i, position, paused) in resume {
            self.tabs[i].mpv_path = Some(new.clone());
            self.tabs[i].apply(PlayerCommand::Open {
                path: new.clone(),
                start: Some(position),
            });
            if paused {
                self.tabs[i].apply(PlayerCommand::Pause);
            }
        }
        if let Some(lib) = &self.library
            && let Err(e) = lib.rename_path(old, &new)
        {
            tracing::warn!("rename_path: {e}");
        }
        // A playlist being played through keeps the file under its new name.
        for tab in &mut self.tabs {
            if let Some(ctx) = &mut tab.context {
                for p in ctx.paths.iter_mut().filter(|p| *p == old) {
                    *p = new.clone();
                }
            }
        }
        // Re-list the folder and refresh Home.
        *self.folder.lock().unwrap() = None;
        self.refresh_history();
        self.sync();
        Ok(new)
    }

    /// Renames the bookmark behind chapter-panel row `index` (chapters from the file can't be).
    /// Renames bookmark `id` of the visible video (an empty title goes back to the default).
    pub fn rename_bookmark(&mut self, id: i64, title: &str) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let title = title.trim();
        let title = (!title.is_empty()).then_some(title);
        if let Err(e) = lib.update_bookmark(id, title, None) {
            tracing::warn!("update_bookmark: {e}");
            return;
        }
        self.reload_bookmarks();
    }

    pub fn remove_bookmark(&mut self, id: i64) {
        if let Some(lib) = self.library.clone()
            && let Err(e) = lib.delete_bookmark(id)
        {
            tracing::warn!("delete_bookmark: {e}");
        }
        self.reload_bookmarks();
    }

    /// The mark in the chapter list: stars a bookmark (a yellow star; a starred scene survives
    /// another scene scan) or unstars it.
    pub fn toggle_bookmark_favorite(&mut self, id: i64) {
        let Some(favorite) = self
            .tab()
            .bookmarks
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.favorite)
        else {
            return;
        };
        if let Some(lib) = self.library.clone()
            && let Err(e) = lib.set_bookmark_favorite(id, !favorite)
        {
            tracing::warn!("set_bookmark_favorite: {e}");
        }
        self.reload_bookmarks();
    }

    pub fn reload_bookmarks(&mut self) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        let tab = self.tab_mut();
        if let Some(id) = tab.media.clone() {
            tab.bookmarks = lib.bookmarks(&id).unwrap_or_default();
        }
        self.sync();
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

    /// A short note at the top of the video or page, with no big icon in the middle: for
    /// what vuna did (added to a playlist, copied, renamed) rather than playback feedback.
    pub fn note(&self, text: impl Into<SharedString>) {
        self.flash(Image::default(), text);
    }

    /// The cue for a skip of `step` seconds (negative goes back): chevrons and the running total
    /// at the edge of the video on that side. Skips in a row in the same direction add up; the
    /// other direction starts over on its own side (YouTube does the same).
    pub fn skip_cue(&mut self, step: f64) {
        let (total, at) = self.jump_streak;
        let total = if at.elapsed() < SKIP_STREAK && total * step > 0.0 {
            total + step
        } else {
            step
        };
        self.jump_streak = (total, Instant::now());
        let ui = self.ui();
        let text = ui
            .global::<crate::Strings>()
            .invoke_seconds(total.abs().round() as i32);
        if step > 0.0 {
            ui.set_skip_left_label("".into());
            ui.set_skip_right_label(text);
            ui.set_skip_right_seq(ui.get_skip_right_seq().wrapping_add(1));
        } else {
            ui.set_skip_right_label("".into());
            ui.set_skip_left_label(text);
            ui.set_skip_left_seq(ui.get_skip_left_seq().wrapping_add(1));
        }
    }

    /// Switches the skip cue off (another tab came to the front).
    pub fn clear_skip_cue(&mut self) {
        let ui = self.ui();
        ui.set_skip_left_label("".into());
        ui.set_skip_right_label("".into());
        self.jump_streak = (0.0, Instant::now());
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
        if ui.get_is_maximized() != maximized {
            ui.set_is_maximized(maximized);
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
            self.tab().set_bottom_inset(covered);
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
            self.tab().scrub(fraction as f64 * self.duration());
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

/// The file name for renaming `old` to what the user typed. The row shows the name without its
/// extension, so the original extension is kept unless the typed name already ends in a video
/// or subtitle extension ("Ep.1 Pilot" keeps ".mp4"; "Ep.1.mkv" is taken as typed).
pub fn renamed_file_name(old: &Path, typed: &str, windows: bool) -> Result<String, RenameError> {
    let typed = typed.trim();
    if typed.is_empty() || typed == "." || typed == ".." || typed.contains(['/', '\\']) {
        return Err(RenameError::Invalid);
    }
    if windows && typed.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Err(RenameError::Invalid);
    }
    let Some(ext) = old.extension().and_then(|e| e.to_str()) else {
        return Ok(typed.to_owned());
    };
    let has_media_extension = Path::new(typed)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            crate::VIDEO_EXTENSIONS
                .iter()
                .chain(SUBTITLE_EXTENSIONS)
                .any(|v| v.eq_ignore_ascii_case(e))
        });
    Ok(if has_media_extension {
        typed.to_owned()
    } else {
        format!("{typed}.{ext}")
    })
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
        scenes_done: false,
        speed: None,
    };
    let Some(lib) = library else {
        return ready;
    };
    ready.speed = ready
        .path
        .parent()
        .and_then(|dir| lib.folder_speed(dir).ok().flatten());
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
    ready.scenes_done = lib.scenes_scanned(&id).unwrap_or(false);
    ready.media = Some(id);
    ready
}

#[derive(Debug)]
pub enum RenameError {
    Invalid,
    Exists,
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(old: &str, typed: &str) -> Result<String, RenameError> {
        renamed_file_name(Path::new(old), typed, false)
    }

    #[test]
    fn rename_keeps_the_extension_unless_a_media_one_is_typed() {
        assert_eq!(name("/v/ep1.mp4", "Ep.1 Pilot").unwrap(), "Ep.1 Pilot.mp4");
        assert_eq!(name("/v/ep1.mp4", "lesson 1.2").unwrap(), "lesson 1.2.mp4");
        assert_eq!(name("/v/ep1.mp4", "  Intro  ").unwrap(), "Intro.mp4");
        assert_eq!(name("/v/ep1.mp4", "Intro.mp4").unwrap(), "Intro.mp4");
        assert_eq!(name("/v/ep1.mp4", "Intro.MKV").unwrap(), "Intro.MKV");
        assert_eq!(
            name("/v/ep1.en.srt", "Intro.ja.srt").unwrap(),
            "Intro.ja.srt"
        );
        assert_eq!(name("/v/noext", "New name").unwrap(), "New name");
    }

    #[test]
    fn rename_rejects_paths_and_empty_names() {
        for bad in ["", "   ", ".", "..", "a/b", "a\\b"] {
            assert!(
                matches!(name("/v/a.mp4", bad), Err(RenameError::Invalid)),
                "{bad:?}"
            );
        }
        assert!(matches!(
            renamed_file_name(Path::new("C:/v/a.mp4"), "a:b", true),
            Err(RenameError::Invalid)
        ));
        assert!(renamed_file_name(Path::new("/v/a.mp4"), "a:b", false).is_ok());
    }
}
