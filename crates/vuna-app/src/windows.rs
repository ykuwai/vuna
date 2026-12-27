//! Every window of the app (D-062), like a browser's: each has its own tabs, side panel and
//! queue (`App`), and they share the library, the settings, the tab ids and the MCP server
//! (`Shared`). The registry lives on the UI thread.
//!
//! Opening and closing are always deferred to the next turn of the event loop: they are asked
//! for from inside a window's callbacks, while its `App` is borrowed, and a window must not be
//! dropped from inside its own callback.

use crate::app::App;
use crate::edit_host::Closing;
use crate::home::Page;
use crate::instance::Handoff;
use crate::mcp_host::{Request, StatusBoard};
use crate::prefs::Prefs;
use crate::sync::MutexExt;
use crate::tab::PlaylistContext;
use crate::{AppWindow, window};
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_core::TabId;
use vuna_library::Library;

pub use vuna_core::WindowId;

/// Tab ids come from one counter for all windows: MCP names tabs by id.
#[derive(Clone)]
pub struct TabIds(Rc<Cell<TabId>>);

impl Default for TabIds {
    fn default() -> Self {
        TabIds(Rc::new(Cell::new(1)))
    }
}

impl TabIds {
    pub fn next(&self) -> TabId {
        let id = self.0.get();
        self.0.set(id + 1);
        id
    }
}

/// Why the MCP server did not start, told in every window's settings.
#[derive(Clone, Debug)]
pub enum McpProblem {
    PortInUse(u16),
    Other(String),
}

/// What the windows share. UI thread only.
pub struct Shared {
    /// `None` if the database could not be opened; vuna then just doesn't remember things.
    pub library: Option<Arc<Library>>,
    /// The one copy of the settings: every window reads and saves this one, so none saves a
    /// stale copy over another's change.
    pub prefs: Rc<RefCell<Prefs>>,
    pub ids: TabIds,
    /// Each window's part of the MCP `get_status`.
    pub status: Arc<Mutex<StatusBoard>>,
    /// MCP requests waiting for the UI thread (see `drain_mcp`).
    pub mcp_queue: Arc<Mutex<Vec<Request>>>,
    /// Settings → AI assistant.
    pub mcp_enabled: Arc<AtomicBool>,
    pub mcp_problem: RefCell<Option<McpProblem>>,
    /// Files handed over by later launches, and whether they asked for a new window.
    pub handoff: Arc<Mutex<Vec<Handoff>>>,
}

impl Shared {
    /// What the windows start out sharing. Whether the MCP server answers comes from the
    /// settings (Settings → AI assistant switches it later).
    pub fn new(prefs: Prefs, library: Option<Arc<Library>>) -> Self {
        Shared {
            library,
            mcp_enabled: Arc::new(AtomicBool::new(!prefs.mcp_disabled)),
            prefs: Rc::new(RefCell::new(prefs)),
            ids: TabIds::default(),
            status: Arc::default(),
            mcp_queue: Arc::default(),
            mcp_problem: RefCell::default(),
            handoff: Arc::default(),
        }
    }
}

/// A video tab moving to another window: it opens there where it was, as it was.
#[derive(Debug, Clone)]
pub struct MovedVideo {
    pub path: PathBuf,
    /// `None`: where the library says (the video had ended, or was still opening).
    pub position: Option<f64>,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    /// The playlist it was played from (D-060).
    pub context: Option<PlaylistContext>,
    /// Where the list goes on after the queued video that was playing (D-209).
    pub detour: Option<crate::tab::Detour>,
    /// A photo tab: the photos it was going through (D-119).
    pub photos: Option<std::sync::Arc<Vec<PathBuf>>>,
}

/// A tab moving to a window that is open already (D-089).
pub enum Moved {
    Video(Box<MovedVideo>),
    Page(Page),
}

/// What a new window starts with.
pub enum Start {
    /// Home, like a new browser window.
    Home,
    /// Files from the command line or "Open with" of the first window: Home, and the first file
    /// plays in a tab of its own, the rest are queued.
    Files(Vec<PathBuf>),
    /// Files of a later launch with `--new-window`: a window of videos only, with no Home tab
    /// (D-088).
    FilesAlone(Vec<PathBuf>),
    /// A folder given on the command line: Home, which goes on to the folder's page, as if its
    /// card had been clicked. The folder is not saved to the sidebar.
    Folder(PathBuf),
    /// A video tab moved from another window: a window of that video only (D-088).
    Video(Box<MovedVideo>),
    /// A browse tab moved from another window: its leftmost tab shows the page.
    Page(Page),
}

impl Start {
    /// Whether the window starts with a Home tab. A video-only window has none (D-088).
    pub fn has_home(&self) -> bool {
        match self {
            Start::Home | Start::Files(_) | Start::Folder(_) | Start::Page(_) => true,
            Start::FilesAlone(_) | Start::Video(_) => false,
        }
    }
}

/// What the paths of a launch (the command line, "Open with", a later launch) ask for.
#[derive(Debug, PartialEq)]
pub enum Launch {
    Home,
    Files(Vec<PathBuf>),
    Folder(PathBuf),
}

impl Launch {
    /// Files win: when any path is not a folder (a video, a subtitle, or something that does not
    /// exist), the folders among them are ignored and the files open as always. Only with no
    /// file at all, the first folder opens as a page. No paths means Home.
    pub fn of(paths: Vec<PathBuf>, is_dir: impl Fn(&Path) -> bool) -> Launch {
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| is_dir(p));
        if !files.is_empty() {
            Launch::Files(files)
        } else if let Some(dir) = dirs.into_iter().next() {
            Launch::Folder(dir)
        } else {
            Launch::Home
        }
    }

    /// The paths as the file system sees them.
    pub fn from_paths(paths: Vec<PathBuf>) -> Launch {
        Launch::of(paths, |p| p.is_dir())
    }

    /// The start of a new window. `alone` is a window made by a later launch (`--new-window`),
    /// whose files get no Home tab (D-088).
    pub fn start(self, alone: bool) -> Start {
        match self {
            Launch::Home => Start::Home,
            Launch::Files(paths) if alone => Start::FilesAlone(paths),
            Launch::Files(paths) => Start::Files(paths),
            Launch::Folder(dir) => Start::Folder(dir),
        }
    }
}

impl From<Moved> for Start {
    fn from(moved: Moved) -> Start {
        match moved {
            Moved::Video(video) => Start::Video(video),
            Moved::Page(page) => Start::Page(page),
        }
    }
}

/// Where a new window goes.
#[derive(Clone, Copy, Debug)]
pub enum Placement {
    /// Where the system puts it, at the default size (the first window).
    Default,
    /// A little below and to the right of window `from`, the same size.
    Cascade(WindowId),
    /// With its top left corner at screen position (x, y) in physical pixels, the size of
    /// window `from` (a tab dragged out of `from`).
    At { from: WindowId, x: i32, y: i32 },
}

/// One open window.
pub struct Entry {
    pub id: WindowId,
    pub ui: AppWindow,
    pub app: Rc<RefCell<App>>,
    /// Timers that run as long as the window is open.
    pub timers: Vec<slint::Timer>,
}

/// The windows in the order they were last used, most recent last.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Recent(Vec<WindowId>);

impl Recent {
    pub fn touch(&mut self, id: WindowId) {
        self.0.retain(|w| *w != id);
        self.0.push(id);
    }

    pub fn remove(&mut self, id: WindowId) {
        self.0.retain(|w| *w != id);
    }

    pub fn latest(&self) -> Option<WindowId> {
        self.0.last().copied()
    }

    /// How recently `id` was used: higher is later, a window never used is 0.
    pub fn rank(&self, id: WindowId) -> usize {
        self.0.iter().position(|w| *w == id).map_or(0, |i| i + 1)
    }
}

#[derive(Default)]
struct Registry {
    shared: Option<Rc<Shared>>,
    entries: Vec<Rc<Entry>>,
    recent: Recent,
    next_id: WindowId,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
    /// The window a running drag out of the app (D-046) started from: only its events feed
    /// the drag.
    static DRAG_SOURCE: Cell<Option<WindowId>> = const { Cell::new(None) };
}

pub fn init(shared: Rc<Shared>) {
    REGISTRY.with(|r| r.borrow_mut().shared = Some(shared));
}

pub fn shared() -> Rc<Shared> {
    REGISTRY.with(|r| r.borrow().shared.clone().expect("windows::init"))
}

/// The open windows (a snapshot: the registry is not borrowed while they are used).
fn entries() -> Vec<Rc<Entry>> {
    REGISTRY.with(|r| r.borrow().entries.clone())
}

fn entry(id: WindowId) -> Option<Rc<Entry>> {
    REGISTRY.with(|r| r.borrow().entries.iter().find(|e| e.id == id).cloned())
}

pub fn count() -> usize {
    REGISTRY.with(|r| r.borrow().entries.len())
}

pub fn is_open(id: WindowId) -> bool {
    entry(id).is_some()
}

/// The UI of window `id`, if it is open.
pub fn ui(id: WindowId) -> Option<AppWindow> {
    entry(id).map(|e| e.ui.clone_strong())
}

/// The other open windows for a tab's "move to another window", in the order they opened: the
/// window's number (its place in that order, from 1), its id and the title of its tab in front.
/// Read from the window's UI, so no window's `App` is borrowed.
pub fn others(than: WindowId) -> Vec<(usize, WindowId, String)> {
    use slint::Model;
    let mut open = entries();
    open.sort_by_key(|e| e.id);
    open.iter()
        .enumerate()
        .filter(|(_, e)| e.id != than)
        .map(|(n, e)| {
            let title =
                e.ui.get_tab_items()
                    .iter()
                    .find(|t| t.active && !t.closing)
                    .map(|t| t.title.to_string())
                    .unwrap_or_default();
            (n + 1, e.id, title)
        })
        .collect()
}

/// A window's client area, where its strip is measured from, rather than the frame: its position
/// and size in physical screen pixels.
pub fn client_area(ui: &AppWindow) -> ((i32, i32), (u32, u32)) {
    let window = ui.window();
    window
        .with_winit_window(|w: &winit::window::Window| {
            w.inner_position().ok().map(|p| (p, w.inner_size()))
        })
        .flatten()
        .map(|(p, s)| ((p.x, p.y), (s.width, s.height)))
        .unwrap_or_else(|| {
            let (p, s) = (window.position(), window.size());
            ((p.x, p.y), (s.width, s.height))
        })
}

/// The windows a tab could be let go over, the front one first (the one used last, as the
/// stacking order isn't known). Minimized windows are left out.
pub fn drop_candidates() -> Vec<crate::tabdrag::Candidate> {
    use crate::tabdrag::{Candidate, Rect};
    let mut open = entries();
    let recent = REGISTRY.with(|r| r.borrow().recent.clone());
    open.sort_by_key(|e| std::cmp::Reverse(recent.rank(e.id)));
    open.iter()
        .filter_map(|e| {
            let window = e.ui.window();
            if window.is_minimized() {
                return None;
            }
            let (pos, size) = client_area(&e.ui);
            let scale = f64::from(window.scale_factor());
            let (x, y) = (f64::from(pos.0), f64::from(pos.1));
            // Each window is measured by its own layout: a strip along the top, or a column.
            let line = crate::tabdrive::line_of(&e.ui);
            let strip_h = f64::from(e.ui.get_strip_h()) * scale;
            let strip = if crate::app::chrome_fullscreen(&e.ui) {
                Rect::default()
            } else if line.vertical {
                Rect::new(
                    x,
                    y + strip_h,
                    f64::from(e.ui.get_tab_col_shown()) * scale,
                    (f64::from(size.1) - strip_h).max(0.0),
                )
            } else {
                Rect::new(x, y, f64::from(e.ui.get_strip_right()) * scale, strip_h)
            };
            Some(Candidate {
                id: e.id,
                outer: Rect::new(x, y, f64::from(size.0), f64::from(size.1)),
                strip,
                vertical: line.vertical,
                tabs_start: line.start * scale,
                slot: line.pitch * scale,
                tabs: usize::try_from(e.ui.get_tab_count()).unwrap_or(0),
            })
        })
        .collect()
}

/// Runs `f` on every window's UI: for the settings of the app (theme, autoplay, AI control),
/// which every window shows. Never borrows any window's `App`.
pub fn each_ui(f: impl Fn(&AppWindow)) {
    for e in entries() {
        f(&e.ui);
    }
}

/// Runs `f` on every window's `App` that isn't busy (the one whose callback is running is
/// borrowed already and is skipped: the caller handles it).
pub fn each_other_app(f: impl Fn(&mut App)) {
    for e in entries() {
        if let Ok(mut app) = e.app.try_borrow_mut() {
            f(&mut app);
        }
    }
}

/// The window used last: MCP commands without a tab and later launches go there.
pub fn last_active() -> Option<Rc<Entry>> {
    let (latest, first) = REGISTRY.with(|r| {
        let r = r.borrow();
        (r.recent.latest(), r.entries.first().map(|e| e.id))
    });
    latest.or(first).and_then(entry)
}

/// Window `id` got the keyboard focus. True when another window of the app was the one used
/// last (what it changed, this one may not show yet).
pub fn activated(id: WindowId) -> bool {
    tracing::debug!("window {id} focused");
    let before = REGISTRY.with(|r| {
        let mut r = r.borrow_mut();
        let before = r.recent.latest();
        r.recent.touch(id);
        before
    });
    shared().status.locked().set_last_active(id);
    before.is_some_and(|w| w != id)
}

/// Opens a new window on the next turn of the event loop.
pub fn request_open(start: Start, placement: Placement) {
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Err(e) = open(start, placement) {
            tracing::warn!("new window: {e}");
        }
    });
}

/// Opens a window now. Not from inside a window's callback (see `request_open`).
pub fn open(start: Start, placement: Placement) -> Result<WindowId, slint::PlatformError> {
    let shared = shared();
    let id = REGISTRY.with(|r| {
        let mut r = r.borrow_mut();
        r.next_id += 1;
        r.next_id
    });
    let entry = Rc::new(window::build(&shared, id, start.has_home())?);
    place(&entry.ui, placement);
    REGISTRY.with(|r| {
        let mut r = r.borrow_mut();
        r.entries.push(entry.clone());
        r.recent.touch(id);
    });
    shared.status.locked().set_last_active(id);
    entry.ui.show()?;
    window::ready(&entry);
    {
        let mut app = entry.app.borrow_mut();
        match start {
            Start::Home => app.sync(),
            Start::Files(paths) => {
                app.sync();
                app.open_many(&paths);
            }
            Start::Folder(dir) => {
                app.sync();
                app.show_page(Page::Folder(dir));
            }
            Start::FilesAlone(paths) => {
                app.sync();
                app.open_many(&paths);
                // Nothing could be opened (a missing file, an unplugged drive): a Home rather
                // than a window with no tab at all.
                app.ensure_not_empty();
            }
            Start::Video(video) => app.adopt_video(*video, None),
            Start::Page(page) => app.adopt_page(page),
        }
    }
    tracing::info!("window {id} opened ({} open)", count());
    Ok(id)
}

/// Moves a tab from window `from` into the open window `target`, at `index` of its strip (the
/// end when `None`), on the next turn of the event loop (the caller's window is borrowed), and
/// brings that window to the front. A target that is gone or busy by then gets the tab in a new
/// window instead, so it is never lost.
pub fn request_merge(target: WindowId, moved: Moved, index: Option<usize>, from: WindowId) {
    slint::Timer::single_shot(Duration::ZERO, move || merge(target, moved, index, from));
}

fn merge(target: WindowId, moved: Moved, index: Option<usize>, from: WindowId) {
    let target_entry = entry(target);
    let app = target_entry
        .as_ref()
        .and_then(|e| e.app.try_borrow_mut().ok());
    let (Some(entry), Some(mut app)) = (target_entry.as_ref(), app) else {
        tracing::warn!("window {target} is gone or busy; the tab opens in a new window");
        crate::tabdrive::set_gap(target, None);
        if let Err(e) = open(moved.into(), Placement::Cascade(from)) {
            tracing::warn!("new window: {e}");
        }
        return;
    };
    match moved {
        Moved::Video(video) => app.adopt_video(*video, index),
        Moved::Page(page) => app.adopt_page_tab(page, index),
    }
    drop(app);
    // The gap the drag opened for it closes as the tab grows into it.
    crate::tabdrive::set_gap(target, None);
    raise(&entry.ui);
}

/// Where a window opened from another goes: `step` (physical pixels) down and to the right of
/// `pos`, the same size, unless the other fills the screen (maximized or full screen): then the
/// new one keeps its default size.
pub fn cascade(
    pos: (i32, i32),
    size: (u32, u32),
    filled: bool,
    step: i32,
) -> ((i32, i32), Option<(u32, u32)>) {
    ((pos.0 + step, pos.1 + step), (!filled).then_some(size))
}

/// The default size of a window (`app.slint`), in logical pixels.
#[cfg(any(windows, test))]
const DEFAULT_SIZE: (f64, f64) = (1280.0, 720.0);

/// Where the first window goes on a screen that is small for the default size: centered, at most
/// nine tenths of the screen without its taskbar (`x`, `y`, width and height in physical pixels).
/// `None` when there is room enough: the system places the window then, some way from the corner.
#[cfg(any(windows, test))]
fn fit(area: (i32, i32, i32, i32), scale: f64) -> Option<((i32, i32), (u32, u32))> {
    let (x, y, width, height) = area;
    let (w, h) = (DEFAULT_SIZE.0 * scale, DEFAULT_SIZE.1 * scale);
    let (across, down) = (f64::from(width), f64::from(height));
    if width <= 0 || height <= 0 || (w <= across * 0.8 && h <= down * 0.8) {
        return None;
    }
    let (w, h) = (w.min(across * 0.9) as i32, h.min(down * 0.9) as i32);
    Some((
        (x + (width - w) / 2, y + (height - h) / 2),
        (w as u32, h as u32),
    ))
}

/// Windows places a new window some way from the corner, whether it still fits there or not: on
/// a screen 1280 points wide the buttons that maximize and close it were out of sight.
#[cfg(windows)]
fn place_first(ui: &AppWindow) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    // SAFETY: plain queries; the structures are ours and outlive the calls.
    let (area, scale) = unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let (mut dpi, mut dpi_y) = (0, 0);
        if GetMonitorInfoW(monitor, &mut info) == 0
            || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) != 0
        {
            return;
        }
        let work = info.rcWork;
        (
            (
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
            ),
            f64::from(dpi) / 96.0,
        )
    };
    if let Some(((x, y), (w, h))) = fit(area, scale) {
        ui.window().set_size(slint::PhysicalSize::new(w, h));
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }
}

fn place(ui: &AppWindow, placement: Placement) {
    let (from, at) = match placement {
        Placement::Default => {
            #[cfg(windows)]
            place_first(ui);
            return;
        }
        Placement::Cascade(from) => (from, None),
        Placement::At { from, x, y } => (from, Some((x, y))),
    };
    let Some(source) = entry(from) else { return };
    let window = source.ui.window();
    let filled = window.is_maximized() || window.is_fullscreen();
    let pos = window.position();
    let size = window.size();
    // 32 logical pixels, like most desktops cascade new windows.
    let step = (32.0 * window.scale_factor()).round() as i32;
    let (cascaded, size) = cascade((pos.x, pos.y), (size.width, size.height), filled, step);
    let (x, y) = at.unwrap_or(cascaded);
    if let Some((w, h)) = size {
        ui.window().set_size(slint::PhysicalSize::new(w, h));
    }
    ui.window().set_position(slint::PhysicalPosition::new(x, y));
}

/// Closes window `id` on the next turn of the event loop, as an event of its own. Not as a
/// timer: Slint collects every timer that has expired before it runs the first, so a timer of
/// the closing window (the 100 ms controls tick) that is due in the same turn would still run
/// once after the window is gone. An event never runs inside such a batch.
pub fn request_close(id: WindowId) {
    if slint::invoke_from_event_loop(move || close(id)).is_err() {
        tracing::warn!("window {id}: the event loop is gone; not closed");
    }
}

/// What closing a window does to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Other windows stay open; only this one goes.
    CloseOnlyThis,
    /// It is the last window and closing it ends the app.
    QuitApp,
    /// It is the last window, and the app stays up with no window (only its menu bar on macOS);
    /// a Dock click or a menu item brings a window back.
    KeepAppAlive,
}

/// What closing the last window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastWindow {
    Quits,
    KeepsAppAlive,
}

/// Closing the last window ends the app, except on macOS, where an app lives on in the menu bar
/// until it is quit (Cmd+Q).
pub const LAST_WINDOW: LastWindow = if cfg!(target_os = "macos") {
    LastWindow::KeepsAppAlive
} else {
    LastWindow::Quits
};

/// What closing window `closing` does, given the open windows. `None` when it is not open
/// (closed already, or never was).
pub fn decide_close(open: &[WindowId], closing: WindowId, last: LastWindow) -> Option<CloseAction> {
    if !open.contains(&closing) {
        return None;
    }
    Some(if !open.iter().all(|w| *w == closing) {
        CloseAction::CloseOnlyThis
    } else if last == LastWindow::KeepsAppAlive {
        CloseAction::KeepAppAlive
    } else {
        CloseAction::QuitApp
    })
}

/// What a click on the Dock icon (or any other "reopen" request) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopen {
    /// Windows are open: the one used last comes to the front, out of the Dock if minimized.
    RaiseLatest,
    /// None is open: a new one on Home (the last window's tabs are not remembered).
    OpenHome,
}

pub fn decide_reopen(open_windows: usize) -> Reopen {
    if open_windows > 0 {
        Reopen::RaiseLatest
    } else {
        Reopen::OpenHome
    }
}

/// Closes window `id`: its videos stop (their positions saved), its GL resources go while its
/// context is current, and its players shut down on threads of their own. The last window
/// quits the app. A window exporting a video asks first (closing stops the export).
pub fn close(id: WindowId) {
    // The small picture in picture window turns back into the window it was instead of closing.
    let turned_back = entry(id).is_some_and(|e| {
        e.app
            .try_borrow_mut()
            .is_ok_and(|mut app| app.pip_close_requested())
    });
    if turned_back {
        return;
    }
    close_window(id, true);
}

fn close_window(id: WindowId, ask: bool) {
    let Some(entry) = entry(id) else {
        return;
    };
    let open: Vec<WindowId> = entries().iter().map(|e| e.id).collect();
    let Some(action) = decide_close(&open, id, LAST_WINDOW) else {
        return;
    };
    if ask
        && entry
            .app
            .try_borrow_mut()
            .is_ok_and(|mut app| app.video_edit_hold_close(Closing::Window))
    {
        raise(&entry.ui);
        return;
    }
    // The registry's handle and ours: nobody else may hold it while it is torn down (can't
    // happen outside a callback, which is why closing is deferred). Else it stays open.
    if Rc::strong_count(&entry) > 2 {
        tracing::warn!("window {id} still in use; not closed");
        return;
    }
    let latest = REGISTRY.with(|r| {
        let mut r = r.borrow_mut();
        r.entries.retain(|e| e.id != id);
        r.recent.remove(id);
        r.recent.latest()
    });
    {
        // The window used before this one takes the commands without a tab, here and in
        // `drain_mcp` alike.
        let shared = shared();
        let mut board = shared.status.locked();
        board.remove(id);
        if let Some(latest) = latest {
            board.set_last_active(latest);
        }
    }
    crate::dupes::get().forget_window(id);
    crate::tabdrag::forget(id);
    crate::tabdrive::window_closed(id);
    let Ok(entry) = Rc::try_unwrap(entry) else {
        return;
    };
    let Entry {
        ui, app, timers, ..
    } = entry;
    drop(timers);
    match app.try_borrow_mut() {
        Ok(mut app) => app.close_window(),
        Err(_) => tracing::warn!("window {id}: busy while closing"),
    }
    let _ = ui.hide();
    // The last handle: the component and its renderer go, and the rendering notifier gets
    // `RenderingTeardown` with the window's GL context current (the tabs' render contexts
    // are freed there).
    drop(ui);
    if let Ok(mut app) = app.try_borrow_mut() {
        app.retire_all_tabs();
    }
    drop(app);
    let left = count();
    tracing::info!("window {id} closed ({left} open)");
    match action {
        CloseAction::QuitApp => {
            let _ = slint::quit_event_loop();
        }
        // Everything of the window is gone (players stopped, GL resources freed). What is left
        // is the process, its menu bar and idle background work.
        CloseAction::KeepAppAlive => tracing::info!("no window left; vuna stays up"),
        CloseAction::CloseOnlyThis => {}
    }
}

/// Quits the app from its menu (Cmd+Q): every window closes the usual way, so positions are
/// saved and players stop, then the event loop ends. Not from inside a window's callback.
/// A window exporting a video asks first, and quitting waits for the answer: then this returns
/// false, and the answer quits or not later.
pub fn quit() -> bool {
    let asking = entries().into_iter().find(|e| {
        e.app
            .try_borrow_mut()
            .is_ok_and(|mut app| app.video_edit_hold_close(Closing::Quit))
    });
    if let Some(e) = asking {
        raise(&e.ui);
        return false;
    }
    quit_now();
    true
}

/// Quits without asking: every export stops as its window closes. Not from inside a window's
/// callback.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn quit_now() {
    // The ids first: a window is closed only when nothing else holds it (see `close`), and the
    // snapshot of the registry would.
    let ids: Vec<WindowId> = entries().iter().map(|e| e.id).collect();
    for id in ids {
        close_window(id, false);
    }
    let _ = slint::quit_event_loop();
}

/// A window to work in: the one used last, or a new one on Home when none is open.
pub fn last_active_or_new() -> Option<Rc<Entry>> {
    if let Some(e) = last_active() {
        return Some(e);
    }
    match open(Start::Home, Placement::Default) {
        Ok(id) => entry(id),
        Err(e) => {
            tracing::warn!("new window: {e}");
            None
        }
    }
}

/// A click on the Dock icon, or the Window menu's main window: shows the app again.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn reopen() {
    let window = match decide_reopen(count()) {
        Reopen::RaiseLatest => last_active(),
        Reopen::OpenHome => last_active_or_new(),
    };
    if let Some(e) = window {
        raise(&e.ui);
    }
}

/// After the event loop: saves every window that is still open (none, normally).
pub fn shutdown() {
    crate::tabdrive::shutdown();
    for e in entries() {
        if let Ok(mut app) = e.app.try_borrow_mut() {
            app.shutdown();
        }
    }
}

/// Runs the MCP requests waiting for the UI thread, each in the window holding the tab it
/// names, or in the window used last.
pub fn drain_mcp() {
    let shared = shared();
    let requests: Vec<Request> = std::mem::take(&mut *shared.mcp_queue.locked());
    for request in requests {
        let target = request
            .tab()
            .and_then(|tab| {
                entries()
                    .into_iter()
                    .find(|e| e.app.try_borrow().is_ok_and(|app| app.has_tab(tab)))
            })
            .or_else(last_active)
            // An app that outlives its last window (macOS) opens one for the request.
            .or_else(|| {
                if LAST_WINDOW == LastWindow::KeepsAppAlive {
                    last_active_or_new()
                } else {
                    None
                }
            });
        match target {
            Some(e) => match e.app.try_borrow_mut() {
                Ok(mut app) => crate::mcp_host::run(&mut app, request),
                Err(_) => request.refuse("vuna is busy; try again"),
            },
            None => request.refuse("vuna has no window open"),
        }
    }
}

/// Files the system asks vuna to open (macOS: Finder's "Open With", a double click, a drop on
/// the Dock icon): the same as files from a later launch. From the UI thread. Only the macOS
/// menu bar calls it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn open_from_system(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    shared().handoff.locked().push(Handoff {
        paths,
        ..Handoff::default()
    });
    let _ = slint::invoke_from_event_loop(handoff);
}

/// Files from a later launch (`vuna file.mp4`): they open in the window used last, or in a new
/// window with `--new-window`, which comes to the front.
pub fn handoff() {
    let batches: Vec<Handoff> = std::mem::take(&mut *shared().handoff.locked());
    for Handoff {
        paths,
        new_window,
        activation,
    } in batches
    {
        let target = if new_window { None } else { last_active() };
        let launch = Launch::from_paths(paths);
        match target {
            Some(e) => {
                if let Ok(mut app) = e.app.try_borrow_mut() {
                    match launch {
                        Launch::Files(paths) => app.open_many(&paths),
                        Launch::Folder(dir) => app.show_page(Page::Folder(dir)),
                        Launch::Home => {}
                    }
                }
                raise(&e.ui);
                activate(&e.ui, activation);
            }
            None => {
                let placement =
                    last_active().map_or(Placement::Default, |e| Placement::Cascade(e.id));
                crate::activation::for_next_window(activation);
                let start = launch.start(true);
                match open(start, placement) {
                    Ok(id) => {
                        if let Some(e) = entry(id) {
                            raise(&e.ui);
                        }
                    }
                    Err(e) => tracing::warn!("new window: {e}"),
                }
            }
        }
    }
}

/// Brings a window to the front (out of the dock or taskbar if it was minimized).
pub fn raise(ui: &AppWindow) {
    ui.window().set_minimized(false);
    ui.window()
        .with_winit_window(|w: &winit::window::Window| w.focus_window());
}

/// Gives an open window the desktop's token of a later launch (Linux, see `activation`).
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn activate(ui: &AppWindow, token: Option<String>) {
    #[cfg(target_os = "linux")]
    if let Some(token) = token {
        use winit::platform::startup_notify::WindowExtStartupNotify;
        let token = winit::window::ActivationToken::from_raw(token);
        ui.window()
            .with_winit_window(|w: &winit::window::Window| w.activate_with_token(token));
    }
}

/// A drag out of the app started from window `id`, or (None) no drag is running.
pub fn set_drag_source(id: Option<WindowId>) {
    DRAG_SOURCE.with(|d| d.set(id));
}

pub fn drag_source() -> Option<WindowId> {
    DRAG_SOURCE.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    /// Folders end in a slash in these tests; nothing touches the disk.
    fn launch(list: &[&str]) -> Launch {
        Launch::of(paths(list), |p| p.to_string_lossy().ends_with('/'))
    }

    #[test]
    fn a_folder_argument_opens_its_page() {
        assert_eq!(launch(&[]), Launch::Home);
        assert_eq!(launch(&["/v/"]), Launch::Folder("/v/".into()));
        // Several folders: the first one.
        assert_eq!(launch(&["/v/", "/w/"]), Launch::Folder("/v/".into()));
    }

    #[test]
    fn files_win_over_folders() {
        assert_eq!(
            launch(&["/v/", "/a.mp4", "/w/", "/b.mkv"]),
            Launch::Files(paths(&["/a.mp4", "/b.mkv"]))
        );
        // A subtitle alone and a missing file still count as files.
        assert_eq!(launch(&["/a.srt"]), Launch::Files(paths(&["/a.srt"])));
        assert_eq!(launch(&["/gone.mp4"]), Launch::Files(paths(&["/gone.mp4"])));
    }

    #[test]
    fn launches_become_starts() {
        assert!(matches!(launch(&[]).start(false), Start::Home));
        assert!(matches!(launch(&[]).start(true), Start::Home));
        assert!(matches!(launch(&["/a.mp4"]).start(false), Start::Files(_)));
        assert!(matches!(
            launch(&["/a.mp4"]).start(true),
            Start::FilesAlone(_)
        ));
        for alone in [false, true] {
            match launch(&["/v/"]).start(alone) {
                Start::Folder(dir) => assert_eq!(dir, PathBuf::from("/v/")),
                _ => panic!("a folder starts a folder page"),
            }
        }
        assert!(Start::Folder("/v/".into()).has_home());
    }

    #[test]
    fn real_folders_are_told_from_files() {
        let dir = std::env::temp_dir().join(format!("vuna-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.mp4");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            Launch::from_paths(vec![dir.clone()]),
            Launch::Folder(dir.clone())
        );
        assert_eq!(
            Launch::from_paths(vec![dir.clone(), file.clone()]),
            Launch::Files(vec![file])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tab_ids_are_unique_across_windows() {
        let ids = TabIds::default();
        let window_a = ids.clone();
        let window_b = ids.clone();
        let got = [
            window_a.next(),
            window_b.next(),
            window_a.next(),
            ids.next(),
        ];
        assert_eq!(got, [1, 2, 3, 4]);
    }

    #[test]
    fn the_window_used_last_wins() {
        let mut recent = Recent::default();
        assert_eq!(recent.latest(), None);
        recent.touch(1);
        recent.touch(2);
        assert_eq!(recent.latest(), Some(2));
        recent.touch(1);
        assert_eq!(recent.latest(), Some(1));
        // Closing the one used last falls back to the one used before it.
        recent.remove(1);
        assert_eq!(recent.latest(), Some(2));
        recent.remove(2);
        assert_eq!(recent.latest(), None);
    }

    #[test]
    fn the_window_used_last_is_in_front() {
        let mut recent = Recent::default();
        recent.touch(2);
        recent.touch(1);
        assert!(recent.rank(1) > recent.rank(2));
        assert!(recent.rank(2) > recent.rank(9));
        assert_eq!(recent.rank(9), 0);
    }

    #[test]
    fn closing_one_of_several_windows_keeps_the_app() {
        for closing in [1, 2, 3] {
            assert_eq!(
                decide_close(&[1, 2, 3], closing, LastWindow::Quits),
                Some(CloseAction::CloseOnlyThis),
                "window {closing}"
            );
        }
        assert_eq!(
            decide_close(&[1, 2], 1, LastWindow::Quits),
            Some(CloseAction::CloseOnlyThis)
        );
    }

    #[test]
    fn closing_the_last_window_quits() {
        assert_eq!(
            decide_close(&[7], 7, LastWindow::Quits),
            Some(CloseAction::QuitApp)
        );
        // Whichever window is left, first or later opened.
        assert_eq!(
            decide_close(&[1], 1, LastWindow::Quits),
            Some(CloseAction::QuitApp)
        );
    }

    #[test]
    fn a_keep_alive_app_outlives_its_last_window_only() {
        let alive = LastWindow::KeepsAppAlive;
        assert_eq!(
            decide_close(&[7], 7, alive),
            Some(CloseAction::KeepAppAlive)
        );
        // With others open nothing differs between the two policies.
        assert_eq!(
            decide_close(&[1, 2], 2, alive),
            Some(CloseAction::CloseOnlyThis)
        );
        assert_eq!(decide_close(&[], 1, alive), None);
        assert_eq!(decide_close(&[1, 2], 3, alive), None);
    }

    #[test]
    fn the_platform_decides_what_the_last_window_does() {
        // macOS keeps the app in the menu bar; Linux and Windows end it, as always.
        assert_eq!(
            LAST_WINDOW,
            if cfg!(target_os = "macos") {
                LastWindow::KeepsAppAlive
            } else {
                LastWindow::Quits
            }
        );
    }

    #[test]
    fn a_dock_click_raises_a_window_or_opens_home() {
        assert_eq!(decide_reopen(0), Reopen::OpenHome);
        assert_eq!(decide_reopen(1), Reopen::RaiseLatest);
        assert_eq!(decide_reopen(4), Reopen::RaiseLatest);
    }

    #[test]
    fn closing_a_window_that_is_not_open_does_nothing() {
        assert_eq!(decide_close(&[], 1, LastWindow::Quits), None);
        assert_eq!(decide_close(&[1, 2], 3, LastWindow::Quits), None);
    }

    #[test]
    fn closing_a_windows_last_tab_closes_it_and_the_last_window_quits() {
        use crate::browse::{TabRef, closing_empties_window};
        // A video-only window: its one video is the last tab.
        assert!(closing_empties_window(&[], &[(0, 1)], TabRef::Video(0)));
        // With another window open only this one goes; alone, the app ends.
        assert_eq!(
            decide_close(&[1, 2], 2, LastWindow::Quits),
            Some(CloseAction::CloseOnlyThis)
        );
        assert_eq!(
            decide_close(&[2], 2, LastWindow::Quits),
            Some(CloseAction::QuitApp)
        );
        // A window that still has a tab does not close at all.
        assert!(!closing_empties_window(
            &[],
            &[(0, 1), (1, 2)],
            TabRef::Video(0)
        ));
    }

    #[test]
    fn only_windows_of_videos_start_without_home() {
        let moved = MovedVideo {
            path: PathBuf::from("a.mp4"),
            position: None,
            paused: false,
            volume: 100.0,
            muted: false,
            context: None,
            detour: None,
            photos: None,
        };
        assert!(Start::Home.has_home());
        assert!(Start::Files(vec![]).has_home());
        assert!(Start::Page(Page::Library).has_home());
        assert!(!Start::FilesAlone(vec![]).has_home());
        assert!(!Start::Video(Box::new(moved)).has_home());
    }

    #[test]
    fn the_first_window_fits_a_small_screen() {
        // 2560×1600 at 200 %, with a taskbar: 1280 points wide, as the window would be.
        let ((x, y), (w, h)) = fit((0, 0, 2560, 1504), 2.0).unwrap();
        assert_eq!((w, h), (2304, 1353));
        assert_eq!((x, y), (128, 75));
        // Wide enough but low: only the height gives way.
        let ((x, y), (w, h)) = fit((0, 40, 1920, 700), 1.0).unwrap();
        assert_eq!((w, h), (1280, 630));
        assert_eq!((x, y), (320, 75));
        // Room enough: left to the system.
        assert_eq!(fit((0, 0, 1920, 1040), 1.0), None);
        assert_eq!(fit((0, 0, 0, 0), 1.0), None);
    }

    #[test]
    fn new_windows_cascade() {
        assert_eq!(
            cascade((100, 50), (1280, 720), false, 32),
            ((132, 82), Some((1280, 720)))
        );
        // From a maximized window: its size would cover the screen, so the default size.
        assert_eq!(cascade((0, 0), (1920, 1080), true, 32), ((32, 32), None));
    }
}
