//! Window-level state: the open tabs and everything about the controls that isn't per video.

mod actions;
mod audio;
mod autoplay;
mod bookmarks;
pub(crate) mod cast;
mod chrome;
pub(crate) use chrome::chrome_fullscreen;
mod devices;
mod dragout;
mod drop;
pub mod duplicates;
mod endhold;
pub mod filters;
mod flat;
pub(crate) mod folder_access;
pub(crate) mod folder_tools;
pub(crate) mod frames;
mod holdplay;
mod hover;
mod keyfeedback;
mod language;
mod lineup;
mod listshuffle;
mod live;
mod lyrics_hunt;
mod memory;
mod menu;
mod mixes;
mod moves;
mod music_player;
pub use music_player::MusicKeys;
pub use play_page::{Mini, notes_changed, wire as wire_play_page};
pub(crate) mod notify;
mod open;
mod overlay_video;
mod pages;
mod palette;
mod panel_order;
mod paste;
mod photo_favorite;
mod photo_info;
mod photo_panel;
mod photo_view;
mod photos;
mod pip;
mod play_chapters;
mod play_page;
mod playlists;
mod queue;
mod rename;
// For the video editor's export sheet (a file name typed there is checked as a rename's is).
#[cfg_attr(not(feature = "edit"), allow(unused_imports))]
pub(crate) use rename::renamed_file_name;
mod rename_edit;
mod resume;
mod saveframe;
pub(crate) mod scroll;
mod search;
pub(crate) mod selection;
mod shortcuts;
mod sibling_thumbs;
mod sleep;
mod slideshow;
pub(crate) mod song_tags;
pub(crate) mod speech;
mod tabcard;
mod tabs;
pub(crate) mod tags;
pub(crate) mod tilefocus;
mod upnext;
mod video_layer;
pub(crate) mod video_session;
mod videozoom;
mod viewer_video;

pub use drop::DropEvent;
pub use memory::limit_malloc_arenas;
pub(crate) use menu::MenuKind;
use open::OpenReady;
pub use photos::TREE_KINDS;

use crate::codes::Section;
use crate::feedback::{Feedback, Input, KeyFeedback, feedback_allowed};
use crate::folder::canonical;
use crate::sync::MutexExt;
use crate::tab::Tab;
use crate::{AppWindow, view, viewer};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, Image, Model as _, SharedString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{
    AppStatus, Bookmark, Clock, MediaId, PlayerCommand, PlayerState, SeekTarget, TabId, TabStatus,
    WindowId,
};
use vuna_library::Library;

/// Controls stay up this long after the last pointer or key activity while playing.
pub const CONTROLS_TIMEOUT: Duration = Duration::from_secs(3);
/// How long after a key switched full screen pointer reports are taken for the window moving.
const POINTER_SETTLE: Duration = Duration::from_millis(600);

/// Height of the controls over the video, used to lift subtitles above them.
const CONTROLS_HEIGHT: f32 = 72.0;

pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "sup"];

/// A folder and the videos in it.
type FolderListing = (PathBuf, Vec<PathBuf>);

/// Skips closer together than this add up in the skip cue (it stays for a little less, then fades).
const SKIP_STREAK: Duration = Duration::from_millis(1200);

/// How often the position is saved while playing.
const SAVE_EVERY: Duration = Duration::from_secs(5);

/// Where the player in front lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// `tabs[i]`.
    Tab(usize),
    /// The video playing over a page.
    Overlay,
    /// The music player's song (D-083). Never in front: the music has methods of its own.
    Music,
}

/// What holds a player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    Strip,
    Overlay,
    Music,
}

/// The slot in front: the overlay's while it plays a video, else the active tab's.
fn front_of(overlay_live: bool, active: usize, tabs: usize) -> Option<Slot> {
    if overlay_live {
        Some(Slot::Overlay)
    } else {
        (active < tabs).then_some(Slot::Tab(active))
    }
}

/// One window's state (D-062): its tabs, its side panel, its queue. What all windows share
/// (the library, the settings, tab ids, the MCP status) comes from `windows::Shared`.
pub struct App {
    pub ui: slint::Weak<AppWindow>,
    /// Which window this is.
    pub window: WindowId,
    /// Always at least one tab.
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    /// Tab ids, unique across all windows.
    ids: crate::windows::TabIds,
    /// Next number for a tab's place in the strip (0 is the Home a window starts with).
    strip_seq: u64,
    /// The picture made for the card under a tab (see `tabcard`), and its request counter.
    tab_card_frame: Option<tabcard::CardFrame>,
    tab_card_generation: Arc<AtomicU64>,
    /// Shared "a player changed" flag, see `Tab::new`.
    dirty: Arc<AtomicBool>,

    last_activity: Instant,
    /// Skips pressed in a row: seconds jumped so far (signed) and when, so the skip cue counts up
    /// "10 seconds", "20 seconds"... like YouTube.
    jump_streak: (f64, Instant),
    /// Wakes the sync when the waits of a held video are over, so its hint can change.
    end_hint_timer: slint::Timer,
    /// Writes the remembered volume to the settings a moment after the last change.
    audio_timer: slint::Timer,
    pub(crate) last_key: Instant,
    /// Where the action running now came from (D-097): `Keyboard` only while `keys::handle` runs.
    pub(crate) input: crate::feedback::Input,
    /// The user's most recent input, which the control bar follows while a video is paused.
    pub(crate) last_input: crate::feedback::Input,
    /// The window's count of key releases when the last forward press at a video's end was
    /// taken; a press with the same count came from a key that is still down (see `endhold`).
    end_press_mark: i32,
    /// A `.` held over a video of the viewer, and the window's count of key releases at its last
    /// press (see `holdplay`).
    play_hold: Option<holdplay::PlayHold>,
    play_hold_ups: Option<i32>,
    play_hold_timer: slint::Timer,
    /// Whether the last press of the previous button restarted the video (`vuna_core::previous`).
    previous_memo: std::cell::RefCell<vuna_core::PreviousMemo>,
    /// The music player's now-playing view (D-083).
    pub(crate) now_playing: crate::music::nowplaying::NowPlayingState,
    /// The app-wide music player (D-083, `app/music_player.rs`).
    pub(crate) music: crate::music::player::MusicPlayer,
    /// The play page and the mini player (`app/play_page.rs`).
    pub(crate) play: play_page::PlayPage,
    /// The Music page's lists, covers and choices (D-083).
    pub(crate) music_page: crate::music::page::PageState,
    /// The hold the ring beside the end hint last swept for, and the counter the window sees.
    end_ring_key: Option<(TabId, u64, u64)>,
    end_ring_seq: i32,
    /// The shortcut sheet's pending edit: a key being waited for, or one that was refused or
    /// is taken by another action (D-102).
    pub(crate) key_edit: shortcuts::KeyEdit,
    /// When a key last switched full screen: the pointer reports that follow are the window's.
    fullscreen_key_at: Option<Instant>,
    /// macOS: when this window asked the OS for its own full screen Space (for `f`, the menu...),
    /// None when it is in the Space for another reason (the green button) or not in it.
    fullscreen_requested_at: Option<Instant>,
    pub(crate) pointer_inside: bool,
    /// Pointer activity that counts for the cursor in full screen: a move past a few pixels, a
    /// click or the wheel. Keys never touch it, so they cannot bring the cursor back.
    pub(crate) pointer_woke: Instant,
    /// Where the pointer was when it last counted as moving (logical).
    pub(crate) pointer_anchor: Option<(f32, f32)>,
    /// Where the pointer is in the window (logical), while it is inside.
    pub(crate) pointer: std::rc::Rc<std::cell::Cell<Option<slint::LogicalPosition>>>,
    pub(crate) last_click: Option<Instant>,
    /// Clicks are ignored until then, right after a double click: the window switching to
    /// full screen can deliver one more release event.
    pub(crate) ignore_clicks_until: Instant,
    /// The press on the seek bar that is on (the main bar or the photo overlay's).
    pub(crate) scrub: crate::scrub::Gesture,
    subtitles_lifted: bool,
    /// Videos in the current video's folder (listed on a worker thread).
    folder: Arc<Mutex<Option<FolderListing>>>,
    /// `None` if the database could not be opened; vuna then just doesn't remember things.
    pub(crate) library: Option<Arc<Library>>,
    pending_opens: Arc<Mutex<Vec<OpenReady>>>,
    /// Lyrics and lyrics candidates found online for the songs of this window's tabs
    /// (`music::online`, `music::hunt`).
    pending_lyrics: crate::music::online::Sink,
    /// Videos autoplay chose for tabs whose video ended, waiting for the UI thread.
    pending_autoplay: Arc<Mutex<Vec<autoplay::Next>>>,
    /// Start position to force for a tab's pending open (Ctrl+Shift+T).
    pub(crate) pending_start: Option<(TabId, f64)>,
    /// Video tabs that came from the play page, with the list and its name the page went
    /// through: going back to the page (`tab_to_page`) takes them up again.
    pub(crate) page_origin: std::collections::HashMap<TabId, (Arc<Vec<PathBuf>>, String)>,
    /// A menu row's "Continue from" / "Play from the beginning" while its open is being made.
    resume_override: Option<(PathBuf, f64)>,
    /// A song is opened in a tab of the strip, not in the music player: its editor is wanted
    /// (only while [`App::open_audio_for_edit`] runs).
    audio_into_tab: bool,
    /// A video that moved from the viewer over a page to a tab of its own to be edited: the
    /// editor opens once the tab has the video, or the wish is dropped after a while.
    edit_after_open: Option<(TabId, Instant)>,
    /// Start-screen data (recent videos, last folder), built on a worker thread.
    pub(crate) home: Arc<Mutex<crate::home::HomeData>>,
    /// Which Home page is showing (Home, History, a folder): always the page of the browse tab
    /// in front (or the one that was in front last, while a video tab shows). Change it with
    /// `navigate_front_with` or `replace_page`, which keep the browse tab's history in step.
    pub(crate) page: crate::home::Page,
    /// Browse tabs (D-056), in the order they were made. Home is an ordinary one (D-088): a
    /// window opened for a video has none, and the "+" button, Ctrl+T, Alt+Home and search
    /// make one when asked. Empty means `showing_home` is false.
    browse: Vec<crate::browse::BrowseTab>,
    /// The browse tab in front, or the one that was in front last while a video tab shows.
    /// Meaningless (0) while `browse` is empty.
    pub(crate) active_browse: usize,
    /// Snapshots for the MCP server's `get_status`: this window's part is refreshed on every
    /// sync.
    status_board: Arc<Mutex<crate::mcp_host::StatusBoard>>,
    /// Recently closed tabs (path, position), newest last, for Ctrl+Shift+T.
    closed_tabs: Vec<(PathBuf, f64)>,
    /// What the view last showed (see `view::Cache`).
    pub(crate) view: view::Cache,
    /// A browse tab is in front, instead of a video tab.
    pub(crate) showing_home: bool,
    /// Sidebar folder tree: expanded folders, and subfolder listings (made on a worker thread).
    pub(crate) tree_expanded: std::collections::HashSet<PathBuf>,
    /// The kinds the tree's listings were judged for (see `photos::rescope_tree`).
    tree_kinds: std::cell::Cell<crate::folder::MediaKinds>,
    /// Makes the thumbnails of the photo cards on the folder page (see `app/photos.rs`).
    pub(crate) photo_thumbs: crate::photo::thumbs::PhotoThumbs,
    /// The photo viewer (see `app/photo_view.rs`): its size as Slint reports it, what of the
    /// photo tab in front was last handed to Slint, and the timer that wakes it for an
    /// animation, a fade or a delayed piece.
    photo_viewport: std::cell::Cell<(f32, f32)>,
    photo_presented: std::cell::Cell<photo_view::Presented>,
    photo_timer: slint::Timer,
    /// Lets go of the overlay's session when its fade-out is over.
    overlay_timer: slint::Timer,
    /// The viewer's slideshow (see `app/slideshow.rs`).
    slides: slideshow::Slides,
    /// When the window last became the active one (a click that only focuses it is not for the
    /// viewer).
    window_activated: std::cell::Cell<Option<Instant>>,
    /// The viewer floating over the page in front, if one is open (see `Overlay`).
    photo_overlay: Option<photo_view::Overlay>,
    /// The player of the videos the overlay goes through (see `app/overlay_video.rs`), and the
    /// video on screen before it exists, with since when.
    overlay_video: Option<overlay_video::OverlayVideo>,
    overlay_seen: Option<(PathBuf, Instant)>,
    /// The list of the folder's photos beside the viewer (see `app/photo_panel.rs`).
    photo_panel: photo_panel::PanelState,
    /// The info panel beside the viewer (see `app/photo_info.rs`).
    photo_info: photo_info::InfoState,
    /// Whether the photo on screen is a favorite (see `app/photo_favorite.rs`).
    photo_favorite: photo_favorite::State,
    /// What the viewer's threads call when a picture is ready: asks this window for a refresh.
    photo_wake: viewer::Wake,
    /// The folder whose photos are being scanned for the page, so a scan that the page has left
    /// stops (see `photo::scan`).
    photo_scan_dir: Arc<Mutex<Option<PathBuf>>>,
    /// The scan the page keeps going is for the tree below the folder (it includes its
    /// subfolders), not for the folder alone.
    photo_scan_flat: Arc<AtomicBool>,
    /// Videos to play after the current one (per window, not saved; like YouTube's queue).
    pub(crate) queue: std::collections::VecDeque<PathBuf>,
    /// Files waiting for a thumbnail (queue rows), and whether the worker is running.
    thumb_jobs: Arc<Mutex<std::collections::VecDeque<PathBuf>>>,
    thumb_worker: Arc<AtomicBool>,
    /// The request the same-folder panel's pictures are made for (see `app/sibling_thumbs.rs`),
    /// and what was last asked for.
    thumb_requests: Arc<sibling_thumbs::Requests>,
    thumbs_asked: sibling_thumbs::Asked,
    /// Settings (shared with main.rs, so neither side saves a stale copy over the other).
    pub(crate) prefs: std::rc::Rc<std::cell::RefCell<crate::prefs::Prefs>>,
    /// The search box and its results page (see `app/search.rs`).
    search: search::SearchState,
    /// What the file watcher's changes do to this window (see `app/live.rs`).
    live: live::State,
    /// The command palette's rows while it is open (see `app/palette.rs`).
    palette: palette::Palette,
    /// Bumped by every `refresh_history`; see there.
    home_gen: Arc<AtomicU64>,
    /// How the reading of the page stands, for the live updates (see `pages::PageReading`).
    page_reading: Arc<pages::PageReading>,
    /// When the page on show was opened.
    page_shown_at: Option<Instant>,
    /// Which suggestions Home and the mix list page pick from their pool (see `app/mixes.rs`).
    mix_rotation: mixes::Rotation,
    /// The page whose list is in a random order of its own (see `app/listshuffle.rs`).
    list_shuffle: listshuffle::ListShuffle,
    /// What the open right-click menu belongs to.
    menu_target: Option<menu::Target>,
    /// What text typed into the menu is for (new playlist, rename).
    menu_input: Option<menu::Input>,
    /// The title of a card or row being renamed in place (see `app/rename_edit.rs`).
    inline_rename: std::cell::RefCell<Option<rename_edit::InlineRename>>,
    /// The cards picked on the page in front (see `app/selection.rs`).
    selection: selection::State,
    /// The keyboard focus on the cards of the page in front (see `app/tilefocus.rs`).
    tiles: tilefocus::State,
    /// Hover previews on Home cards (created on first hover).
    pub(crate) preview: Option<crate::preview::Preview>,
    /// Where each card's preview was left, so hovering it again carries on from there (the
    /// user may have moved it with the card's bar). Forgotten when the page changes.
    preview_left_at: std::collections::HashMap<PathBuf, f64>,
    pub(crate) tree_children: Arc<Mutex<crate::folder::media_tree::TreeChildren>>,
    /// Thumbnails, durations and progress for the "same folder" list, by file.
    pub(crate) sibling_thumbs:
        Arc<Mutex<std::collections::HashMap<PathBuf, crate::home::VideoEntry>>>,
    /// The folder listing is in an order the user gave by dragging (D-060).
    folder_custom: Arc<AtomicBool>,
    /// The file for which the folder was last re-listed (see `refresh_folder`).
    folder_relisted_for: Option<PathBuf>,
    /// A video marked "not interested" that the folder listing kept only because it was
    /// playing; once another one plays, the folder is listed again without it (D-034).
    folder_kept: Arc<Mutex<Option<PathBuf>>>,
    /// A folder picked in the "Open folder" dialog, waiting for the UI thread.
    pub(crate) folder_queue: Arc<Mutex<Option<PathBuf>>>,
    /// Files picked in this window's file dialog, waiting for the UI thread (`open_dialog`).
    pub(crate) open_queue: Arc<Mutex<Vec<PathBuf>>>,
    /// Closed tabs (and when they closed) wait here: their mpv render contexts must be freed
    /// while the window's GL context is current, which stalls the UI thread for a moment, so
    /// it waits until the tab strip's close animation has played (see `retire_closed_tabs`).
    graveyard: Vec<(Instant, Tab)>,
    /// Players and renderers of tabs that fell asleep, freed on the next frame like `graveyard`.
    pub(crate) retired: Vec<crate::tab::Remains>,
    /// Counts tab switches; `Tab::last_shown` holds its value when the tab was last shown.
    shown_clock: u64,
    /// Files and folders being dragged onto the window, and the drop in progress.
    drop: drop::DropState,
    /// The duplicates page (see `app/duplicates.rs`).
    dupes: duplicates::State,
    /// How far into the log of volume changes this window has applied (see `app/devices.rs`).
    device_cursor: usize,
    /// The volume list's generation this window's pages were last built for.
    volume_generation: u64,
    /// The window is the small picture in picture one, and what it waits for (see `app/pip.rs`).
    pip: Option<pip::Pip>,
    pip_pending: Option<pip::Pending>,
    /// Play on another device (see `app/cast.rs`).
    cast: cast::Cast,
    /// "Make subtitles" (see `app/speech.rs`).
    speech: speech::Speech,
    /// The video editor of this window (phase E4, `edit_host`).
    pub(crate) video_edit: crate::edit_host::VideoEditSlot,
    /// The photo editor and the sheet that saves at another size (phases E1 to E3).
    pub(crate) photo_edit: crate::edit_host::PhotoEditSlot,
}

/// The user's home folder (the real one in the App Sandbox, not the container).
pub(crate) fn home_dir() -> Option<PathBuf> {
    vuna_core::sandbox::real_home()
        .or_else(|| directories::UserDirs::new().map(|d| d.home_dir().to_path_buf()))
}

/// Set once the mismatched paths were pruned (see `refresh_history`).
static PRUNED: std::sync::Once = std::sync::Once::new();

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
        crate::appearance::choose_mode(&self.prefs, mode);
        self.note(ui.global::<crate::Strings>().invoke_theme_note(to_dark));
    }

    /// The state of a new window. `with_home`: it starts on a Home tab; otherwise it has no
    /// browse tab and waits for the video it is opened for (D-088). `dirty` is the window's "a
    /// player changed" flag (see `Tab::new`).
    pub fn new(
        ui: &AppWindow,
        shared: &crate::windows::Shared,
        window: WindowId,
        dirty: Arc<AtomicBool>,
        with_home: bool,
    ) -> Result<Self, String> {
        let ids = shared.ids.clone();
        let first = Tab::new(ids.next(), ui.as_weak(), dirty.clone())?;
        let browse = if with_home {
            vec![crate::browse::BrowseTab::new(
                ids.next(),
                crate::home::Page::Home,
            )]
        } else {
            Vec::new()
        };
        Ok(App {
            ui: ui.as_weak(),
            window,
            tabs: vec![first],
            active: 0,
            browse,
            active_browse: 0,
            ids,
            strip_seq: 1,
            tab_card_frame: None,
            tab_card_generation: Arc::default(),
            dirty,
            last_activity: Instant::now(),
            jump_streak: (0.0, Instant::now()),
            end_hint_timer: slint::Timer::default(),
            audio_timer: slint::Timer::default(),
            last_key: Instant::now() - CONTROLS_TIMEOUT,
            input: Default::default(),
            last_input: Default::default(),
            end_press_mark: 0,
            play_hold: None,
            play_hold_ups: None,
            play_hold_timer: slint::Timer::default(),
            previous_memo: Default::default(),
            play: Default::default(),
            now_playing: Default::default(),
            music: Default::default(),
            music_page: Default::default(),
            end_ring_key: None,
            end_ring_seq: 0,
            key_edit: Default::default(),
            fullscreen_key_at: None,
            fullscreen_requested_at: None,
            pointer_inside: false,
            pointer_woke: Instant::now() - CONTROLS_TIMEOUT,
            pointer_anchor: None,
            pointer: Default::default(),
            last_click: None,
            ignore_clicks_until: Instant::now(),
            scrub: crate::scrub::Gesture::default(),
            subtitles_lifted: false,
            folder: Arc::default(),
            library: shared.library.clone(),
            pending_opens: Arc::default(),
            pending_lyrics: Arc::default(),
            pending_start: None,
            page_origin: Default::default(),
            resume_override: None,
            audio_into_tab: false,
            edit_after_open: None,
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
            tree_kinds: std::cell::Cell::new(crate::folder::MediaKinds::VIDEO),
            photo_thumbs: {
                let weak = ui.as_weak();
                crate::photo::thumbs::PhotoThumbs::new(move || notify::tick(&weak))
            },
            photo_scan_dir: Arc::default(),
            photo_scan_flat: Arc::default(),
            photo_viewport: std::cell::Cell::new((0.0, 0.0)),
            photo_presented: Default::default(),
            photo_timer: slint::Timer::default(),
            overlay_timer: slint::Timer::default(),
            slides: Default::default(),
            window_activated: Default::default(),
            photo_overlay: None,
            overlay_video: None,
            overlay_seen: None,
            photo_panel: {
                let weak = ui.as_weak();
                photo_panel::PanelState::new(move || notify::tick(&weak))
            },
            photo_info: {
                let weak = ui.as_weak();
                photo_info::InfoState::new(move || notify::tick(&weak))
            },
            photo_favorite: photo_favorite::State::default(),
            photo_wake: {
                let weak = ui.as_weak();
                Arc::new(move || notify::tick(&weak))
            },
            tree_children: Arc::default(),
            queue: Default::default(),
            thumb_jobs: Arc::default(),
            thumb_worker: Arc::default(),
            thumb_requests: Arc::default(),
            thumbs_asked: None,
            home_gen: Arc::default(),
            page_reading: Arc::default(),
            page_shown_at: None,
            mix_rotation: mixes::Rotation::new(),
            list_shuffle: Default::default(),
            prefs: shared.prefs.clone(),
            search: Default::default(),
            live: Default::default(),
            palette: Default::default(),
            menu_target: None,
            menu_input: None,
            inline_rename: Default::default(),
            selection: Default::default(),
            tiles: Default::default(),
            preview: None,
            preview_left_at: Default::default(),
            showing_home: with_home,
            closed_tabs: Vec::new(),
            view: Default::default(),
            device_cursor: devices::log_len(),
            volume_generation: crate::volumes::generation(),
            pip: None,
            cast: Default::default(),
            pip_pending: None,
            speech: Default::default(),
            video_edit: Default::default(),
            photo_edit: Default::default(),
        })
    }

    /// The window this `App` belongs to. `App` methods only run from that window's own
    /// callbacks, timers and rendering notifier, none of which fire once the window is gone, so
    /// the upgrade cannot fail there. Code that can outlive the window (worker threads,
    /// `invoke_from_event_loop`) must hold the `Weak` and upgrade it itself instead.
    pub fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window alive")
    }

    /// The window has been closed. Timers collected by Slint in the same turn as the close may
    /// still run once; they must check this first, and never call `ui()` then.
    pub fn window_gone(&self) -> bool {
        self.ui.upgrade().is_none()
    }

    /// Reads the start-screen data while holding its lock; keep `f` short.
    pub fn with_home<R>(&self, f: impl FnOnce(&crate::home::HomeData) -> R) -> R {
        f(&self.home.locked())
    }

    /// Whether folders without media are hidden and single-child chains are shown as one
    /// (Settings, D-081).
    pub fn tidy_folders(&self) -> bool {
        !self.prefs.borrow().tidy_folders_off
    }

    /// The folders in the sidebar, as they were saved.
    pub fn saved_dirs(&self) -> Vec<PathBuf> {
        self.with_home(|h| h.saved.iter().map(|(p, _)| p.clone()).collect())
    }

    /// The folders in the sidebar, canonical, as scans and the library spell them.
    pub fn saved_roots(&self) -> Vec<PathBuf> {
        self.with_home(|h| h.saved.iter().map(|(p, _)| canonical(p)).collect())
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    /// Which player is in front: the overlay's while it plays a video, else the active tab's.
    /// Nothing about the home page is considered here; `has_media` says whether a tab's video
    /// is the one on screen.
    pub fn front_slot(&self) -> Option<Slot> {
        front_of(self.overlay_video_live(), self.active, self.tabs.len())
    }

    /// The player in front, wherever it lives.
    pub fn front_video(&self) -> Option<&Tab> {
        match self.front_slot()? {
            Slot::Tab(i) => self.tabs.get(i),
            Slot::Overlay => self.overlay_video.as_ref().map(|ov| &ov.tab),
            Slot::Music => self.music.tab.as_ref(),
        }
    }

    pub fn front_video_mut(&mut self) -> Option<&mut Tab> {
        match self.front_slot()? {
            Slot::Tab(i) => self.tabs.get_mut(i),
            Slot::Overlay => self.overlay_video.as_mut().map(|ov| &mut ov.tab),
            Slot::Music => self.music.tab.as_mut(),
        }
    }

    /// The player with this id, in the strip, in the overlay or the music player's.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn video_by_id(&self, id: TabId) -> Option<&Tab> {
        self.tabs
            .iter()
            .chain(self.overlay_video.as_ref().map(|ov| &ov.tab))
            .chain(self.music.tab.as_ref())
            .find(|t| t.id == id)
    }

    pub fn video_by_id_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs
            .iter_mut()
            .chain(self.overlay_video.as_mut().map(|ov| &mut ov.tab))
            .chain(self.music.tab.as_mut())
            .find(|t| t.id == id)
    }

    /// Every player, those of the strip first, then the overlay's if it has one, then the music
    /// player's.
    fn each_video_mut(&mut self, mut f: impl FnMut(&mut Tab, HostKind)) {
        for tab in &mut self.tabs {
            f(tab, HostKind::Strip);
        }
        if let Some(ov) = &mut self.overlay_video {
            f(&mut ov.tab, HostKind::Overlay);
        }
        if let Some(tab) = &mut self.music.tab {
            f(tab, HostKind::Music);
        }
    }

    /// The player in front for the playback methods. There is always a tab, so the fallback
    /// to the active one never answers for a missing slot.
    pub fn video(&self) -> &Tab {
        self.front_video().unwrap_or_else(|| self.tab())
    }

    pub fn video_mut(&mut self) -> &mut Tab {
        self.front_video_mut().expect("a tab is always in front")
    }

    /// State of the player in front.
    pub fn video_state(&self) -> &PlayerState {
        &self.video().state
    }

    /// A video tab is in front, so the controls and the player's keys apply.
    pub fn has_media(&self) -> bool {
        self.tab().loaded && !self.showing_home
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

    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn duration(&self) -> f64 {
        self.tab().duration()
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        self.playback_moved(&cmd);
        self.apply_to(Slot::Tab(self.active), cmd)
    }

    /// As `apply`, for the player in front (the overlay's while it plays a video).
    pub fn video_apply(&self, cmd: PlayerCommand) {
        self.playback_moved(&cmd);
        if let Some(slot) = self.front_slot() {
            self.apply_to(slot, cmd)
        }
    }

    fn apply_to(&self, slot: Slot, cmd: PlayerCommand) {
        let tab = match slot {
            Slot::Tab(i) => &self.tabs[i],
            Slot::Overlay => match &self.overlay_video {
                Some(ov) => &ov.tab,
                None => return,
            },
            Slot::Music => {
                self.music_apply(cmd);
                return;
            }
        };
        match cmd {
            // Remembered for the folder (D-044).
            PlayerCommand::SetSpeed(_) | PlayerCommand::StepSpeed { .. } => {
                self.change_speed_of(tab, cmd)
            }
            cmd => {
                if matches!(cmd, PlayerCommand::Seek(_)) {
                    match (slot, &self.overlay_video) {
                        (Slot::Overlay, Some(ov)) => ov.previous.borrow_mut().forget(),
                        _ => self.previous_memo.borrow_mut().forget(),
                    }
                }
                // The volume of a device is not the one the person left on this computer.
                if !tab.cast.is_on() {
                    self.remember_audio(tab, &cmd);
                }
                tab.apply(cmd)
            }
        }
    }

    /// Refresh every tab's state snapshot and the window (after `sync-tick`).
    pub fn sync(&mut self) {
        self.dirty.store(false, Ordering::Release);
        // First, so a volume that came back lets its tab wake in this very sync.
        self.handle_volume_events();
        self.wake_active();
        let front = (!self.showing_home).then_some(self.active);
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            tab.set_visible(Some(i) == front);
            tab.refresh();
            tab.update_failure();
            if tab.state_is_current() {
                tab.waiting_at = None;
            }
        }
        // A mini player under a video or photo tab is put away before anything reads the front.
        self.park_mini();
        self.music_sync();
        self.play_queue_at_end();
        self.sync_end_hint();
        self.sync_resume_offer();
        self.sync_preview();
        self.finish_opens();
        self.finish_lyrics();
        self.record_details();
        self.drain_scenes();
        self.refresh_folder();
        self.sync_live();
        self.rest_tabs();
        self.photo_sync();
        self.open_pending_editor();
        self.video_edit_sync();
        self.photo_edit_sync();
        self.publish_status();
        self.sync_has_devices();
        self.sync_zoomed();
        self.open_search_result_when_ready();
        self.report_open_tabs();
        self.finish_dupe_cleanups();
        self.sync_selection();
        crate::mediakeys::sync(self);
        crate::cliptext::sync(self);
        let lists = (self.view.home_applied.get(), self.view.panel_sig.get());
        self.cast_sync();
        self.speech_sync();
        view::sync(self);
        self.music_hunt_sync();
        crate::music::nowplaying::sync(self);
        crate::music::bar::sync(self);
        self.play_page_sync();
        crate::music::page::sync(self);
        self.sync_dupes();
        // A row playing highlights may be out of sight, or show another video once Home or the
        // side panel was rebuilt.
        self.check_row_preview(lists != (self.view.home_applied.get(), self.view.panel_sig.get()));
    }

    /// Lists the current video's folder on a worker thread when the folder changes.
    fn refresh_folder(&mut self) {
        // The list of a photo tab is its own (see `Session`); the panel lists videos.
        if self.photo_mode() {
            return;
        }
        let Some(dir) = self
            .list_anchor()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        else {
            return;
        };
        let current = self.list_anchor();
        // Up to date if it's this folder and it knows the current file. A file added to the
        // folder later makes it list again, once per file (so an unlisted type can't loop).
        let fresh = self.folder.locked().as_ref().is_some_and(|(d, files)| {
            *d == dir
                && (files.is_empty()
                    || current.as_ref().is_none_or(|c| files.contains(c))
                    || self.folder_relisted_for == current)
        });
        let kept_elsewhere = self
            .folder_kept
            .locked()
            .as_ref()
            .is_some_and(|k| current.as_ref() != Some(k));
        if fresh && !kept_elsewhere {
            self.refresh_sibling_thumbs(&dir, current.as_deref());
            return;
        }
        *self.folder_kept.locked() = None;
        let playing = current.clone();
        self.folder_relisted_for = current;
        // Mark as in progress so we don't list twice.
        *self.folder.locked() = Some((dir.clone(), Vec::new()));
        let sort = self.prefs.borrow().panel_sort(&dir);
        self.spawn_folder_listing(dir, sort, playing);
    }

    /// Lists `dir` on a worker thread into `self.folder` (the custom order or the folder's
    /// sort, without the videos marked not interested (D-034) except the one playing, see
    /// `folder::list_folder`), then fills in the "up next" thumbnails. The list already in
    /// `self.folder` stays until the new one is in, and only lands if the panel is still on
    /// `dir`.
    pub(super) fn spawn_folder_listing(
        &mut self,
        dir: PathBuf,
        sort: crate::home::FolderSort,
        playing: Option<PathBuf>,
    ) {
        let folder = self.folder.clone();
        let library = self.library.clone();
        let kept = self.folder_kept.clone();
        let custom = self.folder_custom.clone();
        let ui = self.ui.clone();
        self.thumbs_asked = Some((dir.clone(), playing.clone()));
        let job = self.thumb_job(&dir, playing.clone());
        crate::spawn::named("vuna-list-folder", move || {
            let list =
                crate::folder::list_folder(library.as_deref(), &dir, sort, playing.as_deref());
            *kept.locked() = list.kept_playing;
            custom.store(list.custom, Ordering::Release);
            let files = list.files;
            {
                let mut slot = folder.locked();
                if slot.as_ref().is_some_and(|(d, _)| *d == dir) {
                    *slot = Some((dir.clone(), files.clone()));
                }
            }
            notify::tick(&ui);
            if let Some(job) = job {
                job.run(&files);
            }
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
        self.with_siblings(|files, index| (files.to_vec(), index))
    }

    /// The video of the tab's list that the list stands at: the one playing, or while a video
    /// from the queue plays, the one the queue interrupted (D-209).
    pub fn list_anchor(&self) -> Option<PathBuf> {
        self.tab()
            .anchor()
            .map(Path::to_path_buf)
            .or_else(|| self.current_path())
    }

    /// Whether the list has a video before the one it stands at (a video from the queue has the
    /// one it interrupted), and one after it: the queue or the rest of the list. Without
    /// copying the list (the controls ask on every refresh).
    pub fn sibling_ends(&self) -> (bool, bool) {
        let detour = self.tab().detour.as_ref();
        let (before, after) = self.with_siblings(|files, index| {
            index.map_or((false, false), |i| {
                let after = i + 1 < files.len()
                    && detour.is_none_or(|d| files[i + 1..].iter().any(|p| !d.played.contains(p)));
                (i > 0, after)
            })
        });
        (before || detour.is_some(), after || !self.queue.is_empty())
    }

    fn with_siblings<R>(&self, f: impl FnOnce(&[PathBuf], Option<usize>) -> R) -> R {
        let anchor = self.list_anchor();
        // Started from a playlist: its videos, in the playlist's own order (D-060).
        if let Some(ctx) = &self.tab().context
            && let Some(i) = anchor
                .as_ref()
                .and_then(|c| ctx.paths.iter().position(|p| p == c))
        {
            return f(&ctx.paths, Some(i));
        }
        let guard = self.folder.locked();
        let files = guard.as_ref().map_or(&[][..], |(_, f)| f.as_slice());
        let index = anchor
            .as_ref()
            .and_then(|c| files.iter().position(|f| f == c));
        f(files, index)
    }

    /// The user (keys, the speed menu) or an assistant changed the speed of tab `index`: it
    /// applies now, and is remembered for the video's folder so the next video opened there
    /// starts at it. Normal speed forgets the folder's speed (D-044).
    pub fn change_speed(&self, index: usize, cmd: PlayerCommand) {
        self.change_speed_of(&self.tabs[index], cmd)
    }

    fn change_speed_of(&self, tab: &Tab, cmd: PlayerCommand) {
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
                        photo: t.photo.as_ref().and_then(|s| {
                            Some(vuna_core::PhotoStatus {
                                path: s.path()?.to_path_buf(),
                                index: s.index,
                                count: s.len(),
                                zoom: s.percent,
                                video: s.on_video(),
                                slideshow: self.slideshow_status(t.id),
                            })
                        }),
                        // A song says so, with what its tags name (D-083).
                        audio: t
                            .is_audio()
                            .then(|| t.audio.as_ref().map(|a| a.status()).unwrap_or_default()),
                        list: t.list_status(),
                        host: vuna_core::TabHost::Strip,
                    }
                })
                .chain(self.mcp_overlay_status())
                .chain(self.mcp_music_status())
                .collect(),
            browse_tabs: self
                .browse_locations()
                .into_iter()
                .map(|(tab, active, kind, location)| vuna_core::BrowseTabStatus {
                    tab,
                    window: self.window,
                    active,
                    kind,
                    location,
                    overlay_photo: if active && !self.video_layer_open() {
                        self.overlay_status()
                    } else {
                        None
                    },
                    selected: if active { self.selection_count() } else { 0 },
                    play_page: if active {
                        self.play_page_status()
                    } else {
                        None
                    },
                })
                .collect(),
            // Only this window's own facts: the board fills in which one is active.
            windows: vec![vuna_core::WindowStatus {
                window: self.window,
                active: false,
                mini_player: self.mini_player_status(),
            }],
        };
        self.status_board.locked().publish(self.window, status);
    }

    /// Whether a tab (video or browse) with this id is in this window.
    pub fn has_tab(&self, id: TabId) -> bool {
        self.tabs.iter().any(|t| t.id == id) || self.browse.iter().any(|t| t.id == id)
    }

    /// "Use this moment as the thumbnail" for the visible video.
    pub fn set_thumbnail_at(&mut self, time: f64) -> bool {
        let (Some(lib), Some(media)) = (self.library.clone(), self.video().media.clone()) else {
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

    /// Shift+T: the scene on screen becomes the thumbnail of the video in front (the play page's,
    /// a tab's, full screen), with a note over the player.
    pub fn thumbnail_here(&mut self) {
        let time = self.video().state.position;
        if self.set_thumbnail_at(time) {
            let note = self.ui().global::<crate::Strings>().get_thumbnail_set();
            self.note(note);
        }
    }

    /// Copies a file's full path to the clipboard (Ctrl+Shift+C, right-click menus).
    pub fn copy_path(&self, path: &Path) {
        let note = self.ui().global::<crate::Strings>().get_path_copied();
        self.copy_text(path.to_string_lossy().into_owned(), note);
    }

    /// Puts `text` on the clipboard and shows `note` when that worked.
    pub fn copy_text(&self, text: String, note: SharedString) {
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => self.note(note),
            Err(e) => tracing::warn!("clipboard: {e}"),
        }
    }

    /// Copies the frame now on screen to the clipboard as an image (full source resolution,
    /// subtitles included, no OSD). The grab and the copy run on a worker thread, so playback
    /// never waits; the note appears when it is done.
    pub fn copy_frame(&self) {
        let Some(player) = self.video().player() else {
            return;
        };
        let ui = self.ui.clone();
        player.grab_frame_with(self.frame_subtitles(), move |grabbed| {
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
        crate::spawn::named("vuna-reveal", move || {
            if let Err(e) = opener::reveal(&path) {
                tracing::warn!("reveal {}: {e}", path.display());
            }
        });
    }

    /// "Show in the file manager" for a video that could not be opened: the file selected, or,
    /// when it is gone, the nearest folder above it that is still there.
    pub fn reveal_failed_video(&self) {
        let Some((path, _)) = self.tab().failure.as_ref() else {
            return;
        };
        self.reveal_file_or_folder(path);
    }

    /// As `reveal_failed_video`, for the overlay's video.
    pub fn reveal_file_or_folder(&self, path: &Path) {
        if path.exists() {
            self.reveal(path);
            return;
        }
        if let Some(dir) = path.ancestors().skip(1).find(|d| d.is_dir()) {
            let dir = dir.to_path_buf();
            crate::spawn::named("vuna-reveal", move || {
                if let Err(e) = opener::open(&dir) {
                    tracing::warn!("open {}: {e}", dir.display());
                }
            });
        }
    }

    /// Before quitting: save every tab, stop a running export.
    pub fn shutdown(&mut self) {
        self.flush_audio();
        self.cast_shutdown();
        self.play_flush_memo();
        self.save_position(true);
        self.video_edit_stop();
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

    /// Back to the browse tabs: the one seen last comes forward. The visible video plays on. A
    /// window without a browse tab gets a Home (D-088).
    pub fn go_home(&mut self) {
        if self.browse.is_empty() {
            self.new_browse_tab();
        } else {
            self.enter_browse(self.active_browse);
        }
    }

    /// Opens `path` in a tab and shows it (D-012): a tab already showing that file is reused,
    /// otherwise an empty tab, otherwise a new one.
    pub fn open_in_new_tab(&mut self, path: &Path) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            self.open(path);
            return;
        }
        // Before a tab is reused or made: a volume that is out says so instead of a black tab.
        if self.refuse_unopenable(path) {
            return;
        }
        // A photo is shown by the viewer, in a tab of its own kind.
        if crate::folder::is_photo_file(path) {
            self.open_photo(path, None, photo_view::Target::Front);
            return;
        }
        // A song plays in the music player, with its folder after it (D-083); only one to edit
        // gets a tab.
        if crate::folder::is_audio_file(path) && !self.audio_into_tab {
            self.music_play_file(path, None);
            return;
        }
        let wanted = canonical(path);
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.loaded && t.path.as_deref() == Some(wanted.as_path()))
        {
            let forced = self.start_override_for(&wanted);
            // Opened in the background and never shown: asked for now, it plays (the open that
            // waits for the tab's first frame is replaced by one that isn't paused), from the
            // start a menu row forced if there is one (no seek racing the load).
            let reopened = if let Some(start) = self.tabs[i].waiting_at.take() {
                self.tabs[i].apply(PlayerCommand::Open {
                    path: wanted.clone(),
                    start: Some(forced.unwrap_or(start)),
                });
                true
            } else {
                false
            };
            self.activate_tab(i);
            // "Continue from 12:34" / "Play from the beginning" on a video already open here:
            // that tab goes there and plays (the open that would have honoured it is not made).
            if let Some(at) = forced {
                self.dismiss_resume_offer();
                if !reopened {
                    self.apply(PlayerCommand::Seek(SeekTarget::Absolute(at)));
                    self.apply(PlayerCommand::Play);
                }
                return;
            }
            // A video that was watched to the end starts over, like YouTube.
            if self.tabs[i].state.eof {
                self.apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
                self.apply(PlayerCommand::Play);
            }
            return;
        }
        let Some(i) = self.empty_or_new_tab() else {
            return;
        };
        if i != self.active && !self.showing_home {
            self.save_position(true);
        }
        self.active = i;
        self.open(&wanted);
        self.after_tab_switch();
    }

    /// The index of a tab holding no video, or of a new one (added at the end). `None` when
    /// a new player can't be made.
    pub(super) fn empty_or_new_tab(&mut self) -> Option<usize> {
        if let Some(i) = self.tabs.iter().position(|t| !t.loaded) {
            return Some(i);
        }
        match Tab::new(self.ids.next(), self.ui.clone(), self.dirty.clone()) {
            Ok(tab) => {
                self.tabs.push(tab);
                Some(self.tabs.len() - 1)
            }
            Err(e) => {
                tracing::warn!("new tab: {e}");
                None
            }
        }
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

    /// Makes the next `update_controls` set the subtitle lift again: the tab now in front has
    /// not been told the current one.
    fn reapply_subtitle_lift(&mut self) {
        self.subtitles_lifted = !self.subtitles_lifted;
    }

    fn after_tab_switch(&mut self) {
        self.clear_skip_cue();
        let ui = self.ui();
        ui.set_has_media(self.has_media());
        ui.global::<crate::PhotoState>()
            .set_active(self.photo_mode());
        ui.global::<crate::VideoView>().set_thumbnail_ready(false);
        self.reapply_subtitle_lift();
        self.mark_shown();
        self.sync();
        ui.window().request_redraw();
        self.poke();
    }
}

pub fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

#[cfg(test)]
mod front_tests {
    use super::*;

    #[test]
    fn without_an_overlay_video_the_active_tab_is_in_front() {
        for active in 0..3 {
            assert_eq!(front_of(false, active, 3), Some(Slot::Tab(active)));
        }
        assert_eq!(front_of(false, 0, 0), None);
    }

    #[test]
    fn an_overlay_video_is_in_front_of_any_tab() {
        for active in 0..3 {
            assert_eq!(front_of(true, active, 3), Some(Slot::Overlay));
        }
    }
}
