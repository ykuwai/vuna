//! One open video: its player, its video renderer, its seek-bar thumbnails.

mod sleep;

pub use sleep::{Remains, SleepCandidate, tabs_to_sleep};

use crate::AppWindow;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use vuna_core::{Bookmark, MediaId, PlayerCommand, PlayerState, TabId};
use vuna_player::{GetProcAddress, Player, Thumbnail, Thumbnailer, VideoRenderer};

pub struct Tab {
    #[allow(dead_code)] // read by the MCP host (next step)
    pub id: TabId,
    /// `None` while the tab sleeps: its mpv was closed to save memory (see `sleep`).
    player: Option<Arc<Player>>,
    /// For making the player again when the tab wakes.
    ui: slint::Weak<AppWindow>,
    dirty: Arc<AtomicBool>,
    /// Last snapshot of `player.state()`, refreshed on the UI thread. While the tab sleeps or
    /// wakes, it keeps showing how the tab was left.
    pub state: PlayerState,
    /// Set while the file is being loaded again after sleeping.
    waking: Option<sleep::Waking>,
    /// Commands given while waking, run once the file is back.
    queued: RefCell<Vec<PlayerCommand>>,
    /// Subtitle files added to this video by hand (loaded again when the tab wakes).
    added_subtitles: Vec<PathBuf>,
    /// When the tab was last shown (the app's counter); the longest unseen sleep first.
    pub last_shown: u64,
    /// Created lazily inside the rendering notifier, where the window's GL context is current.
    renderer: Option<VideoRenderer>,
    thumbnailer: Option<(PathBuf, Thumbnailer)>,
    /// Latest requested thumbnail time (f64 bits); frames for older requests are dropped.
    wanted_thumb: Arc<AtomicU64>,

    /// A video has been opened in this tab (it shows the player, not the start screen).
    pub loaded: bool,
    /// The file being opened while its fingerprint is computed.
    pub opening: Option<PathBuf>,
    /// The file this tab shows (kept after opening, for labels before mpv reports a title).
    pub path: Option<PathBuf>,
    /// Set when the file was renamed in vuna while open (mpv still reports the old name).
    pub title_override: Option<String>,
    /// A running scene scan ("create chapters"); dropping it cancels.
    pub scenes: Option<SceneScan>,
    /// Content fingerprint of the open file (library key).
    pub media: Option<MediaId>,
    pub bookmarks: Vec<Bookmark>,
    /// The first position save of a viewing counts it as a new play.
    pub session_started: bool,
    pub last_saved: Instant,
    pub saved_while_paused: bool,
    /// Title and duration have been written to the library for this file.
    pub details_recorded: bool,
    /// The end of this file was already acted on (queue), until playback leaves the end.
    pub end_handled: bool,
    /// The path last handed to mpv (differs from `path` after a rename that didn't reopen).
    pub mpv_path: Option<PathBuf>,
}

impl Tab {
    /// `dirty` is shared by all tabs: the first state change schedules one UI refresh.
    pub fn new(
        id: TabId,
        ui: slint::Weak<AppWindow>,
        dirty: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let player = new_player(&ui, &dirty)?;
        Ok(Tab {
            id,
            player: Some(Arc::new(player)),
            ui,
            dirty,
            state: PlayerState::default(),
            waking: None,
            queued: RefCell::default(),
            added_subtitles: Vec::new(),
            last_shown: 0,
            renderer: None,
            thumbnailer: None,
            wanted_thumb: Arc::new(AtomicU64::new(0)),
            loaded: false,
            opening: None,
            path: None,
            title_override: None,
            scenes: None,
            media: None,
            bookmarks: Vec::new(),
            session_started: false,
            last_saved: Instant::now(),
            saved_while_paused: false,
            details_recorded: false,
            end_handled: false,
            mpv_path: None,
        })
    }

    /// Runs a command, or keeps it until the file is back when the tab sleeps or wakes (mpv
    /// drops a seek that comes before the file is loaded). Opening another file or stopping
    /// needs no wait (a stop left waiting would undo the open that follows it on a rename).
    pub fn apply(&self, cmd: PlayerCommand) {
        let now = matches!(cmd, PlayerCommand::Open { .. } | PlayerCommand::Stop);
        match &self.player {
            Some(p) if self.waking.is_none() || now => p.apply(cmd),
            _ => self.queued.borrow_mut().push(cmd),
        }
    }

    /// Adds a subtitle file to the video and shows it.
    pub fn add_subtitle(&mut self, path: &std::path::Path) {
        self.added_subtitles.push(path.to_path_buf());
        match (&self.player, &mut self.waking) {
            (Some(p), None) => p.add_subtitle(path),
            // Loaded with the others once the file is back.
            (_, Some(waking)) => waking.subtitles.push((path.to_path_buf(), true)),
            (None, None) => {}
        }
    }

    /// See `Player::set_bottom_inset`.
    pub fn set_bottom_inset(&self, fraction: f64) {
        if let Some(p) = &self.player {
            p.set_bottom_inset(fraction);
        }
    }

    /// See `Player::scrub`.
    pub fn scrub(&self, seconds: f64) {
        if let Some(p) = &self.player
            && self.waking.is_none()
        {
            p.scrub(seconds);
        }
    }

    pub fn duration(&self) -> f64 {
        self.state.duration()
    }

    /// Draws the current frame, creating the renderer on first use.
    pub fn render(
        &mut self,
        gl: GetProcAddress<'_>,
        ui: &slint::Weak<AppWindow>,
        width: u32,
        height: u32,
    ) {
        self.render_into(gl, ui, 0, width, height, true);
    }

    /// Draws into framebuffer `fbo` (0 = window). See `VideoRenderer::render_flipped`.
    pub fn render_into(
        &mut self,
        gl: GetProcAddress<'_>,
        ui: &slint::Weak<AppWindow>,
        fbo: i32,
        width: u32,
        height: u32,
        flip_y: bool,
    ) {
        let Some(player) = &self.player else {
            return;
        };
        if self.renderer.is_none() {
            let redraw = ui.clone();
            match VideoRenderer::new(player, gl, move || {
                let redraw = redraw.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = redraw.upgrade() {
                        ui.window().request_redraw();
                    }
                });
            }) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    tracing::error!("video renderer: {e}");
                    return;
                }
            }
        }
        if let Some(r) = &self.renderer {
            r.render_flipped(fbo, width, height, flip_y);
        }
    }

    /// Must run while the GL context is current (rendering teardown).
    pub fn drop_renderer(&mut self) {
        self.renderer = None;
    }

    pub fn request_thumbnail(&mut self, time: f64, ui: &slint::Weak<AppWindow>) {
        self.ensure_thumbnailer(ui);
        if let Some((_, t)) = &self.thumbnailer {
            self.wanted_thumb.store(time.to_bits(), Ordering::Release);
            t.request(time);
        }
    }

    pub fn reset_thumbnails(&mut self) {
        self.thumbnailer = None;
    }

    /// Forget everything about the previous file.
    pub fn reset_media(&mut self) {
        self.reset_thumbnails();
        self.loaded = false;
        self.path = None;
        self.title_override = None;
        self.scenes = None;
        self.opening = None;
        self.media = None;
        self.bookmarks.clear();
        self.session_started = false;
        self.saved_while_paused = false;
        self.details_recorded = false;
        self.added_subtitles.clear();
        // A new file replaces the one being brought back.
        self.waking = None;
        self.queued.borrow_mut().clear();
    }

    /// Short label for the tab strip.
    /// mpv's state is about the file this tab holds. Right after a new file is chosen in the
    /// same tab, the state still describes the previous one for a moment: nothing about the new
    /// media may be recorded from it then.
    pub fn state_is_current(&self) -> bool {
        self.state
            .media
            .as_ref()
            .is_some_and(|m| self.mpv_path.as_ref() == Some(&m.path))
    }

    pub fn label(&self) -> String {
        if let Some(t) = &self.title_override {
            return t.clone();
        }
        match (&self.state.media, &self.path) {
            (Some(m), _) if !m.title.is_empty() => m.title.clone(),
            (_, Some(p)) => crate::folder::file_name(p),
            _ => "vuna".into(),
        }
    }

    /// Chapter starts and bookmarks, sorted by time.
    pub fn markers(&self) -> Vec<Marker> {
        let mut m: Vec<Marker> = self
            .state
            .chapters
            .iter()
            .map(|c| Marker {
                time: c.time,
                title: c.title.clone(),
                bookmark: None,
                scene: false,
                mine: false,
            })
            .chain(self.bookmarks.iter().map(|b| Marker {
                time: b.time,
                title: b.title.clone(),
                bookmark: Some(b.id),
                scene: b.kind == vuna_core::BookmarkKind::Scene,
                mine: b.kind == vuna_core::BookmarkKind::User || b.favorite,
            }))
            .collect();
        m.sort_by(|a, b| a.time.total_cmp(&b.time));
        m
    }

    fn ensure_thumbnailer(&mut self, ui: &slint::Weak<AppWindow>) {
        let Some(path) = self.state.media.as_ref().map(|m| m.path.clone()) else {
            return;
        };
        if path.as_os_str().is_empty() || self.thumbnailer.as_ref().is_some_and(|(p, _)| *p == path)
        {
            return;
        }
        let weak = ui.clone();
        let wanted = self.wanted_thumb.clone();
        let on_ready = move |thumb: Thumbnail| {
            if thumb.requested.to_bits() != wanted.load(Ordering::Acquire) {
                return;
            }
            let weak = weak.clone();
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &thumb.rgba,
                thumb.width,
                thumb.height,
            );
            let aspect = thumb.width as f32 / thumb.height.max(1) as f32;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_thumbnail(Image::from_rgba8(buffer));
                    ui.set_thumbnail_aspect(aspect);
                    ui.set_thumbnail_ready(true);
                }
            });
        };
        match Thumbnailer::new(&path, 320, on_ready) {
            Ok(t) => self.thumbnailer = Some((path, t)),
            Err(e) => tracing::warn!("thumbnails unavailable: {e}"),
        }
    }
}

/// An mpv for a tab. `dirty` is shared by all tabs: the first state change schedules one UI
/// refresh.
fn new_player(ui: &slint::Weak<AppWindow>, dirty: &Arc<AtomicBool>) -> Result<Player, String> {
    let (ui, dirty) = (ui.clone(), dirty.clone());
    Player::new(move || {
        if !dirty.swap(true, Ordering::AcqRel) {
            let ui = ui.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        }
    })
    .map_err(|e| e.to_string())
}

/// A chapter from the file, or a bookmark (user or scene) when `bookmark` holds its id.
#[derive(Debug, Clone)]
pub struct Marker {
    pub time: f64,
    pub title: Option<String>,
    pub bookmark: Option<i64>,
    /// Found by scene detection (shown as "Scene N" until renamed).
    pub scene: bool,
    /// The user's own: added by them, or a scene they starred. Drawn stronger than plain scenes.
    pub mine: bool,
}

impl Marker {
    /// Display title: its own, else "Bookmark" / "Scene N" (`scene_number` is 1-based).
    pub fn label(&self, bookmark_word: &str, scene_word: &str, scene_number: usize) -> String {
        match (&self.title, self.bookmark, self.scene) {
            (Some(t), _, _) if !t.is_empty() => t.clone(),
            (_, Some(_), true) => format!("{scene_word} {scene_number}"),
            (_, Some(_), false) => bookmark_word.to_owned(),
            _ => String::new(),
        }
    }
}

/// Labels for all markers in order (scene numbering counts scene markers only).
pub fn marker_labels(markers: &[Marker], bookmark_word: &str, scene_word: &str) -> Vec<String> {
    let mut scene = 0;
    markers
        .iter()
        .map(|m| {
            if m.scene {
                scene += 1;
            }
            m.label(bookmark_word, scene_word, scene)
        })
        .collect()
}

/// State of a scene scan: events arrive from the detector thread.
pub struct SceneScan {
    pub _detector: vuna_player::SceneDetector,
    pub events: Arc<std::sync::Mutex<Vec<vuna_player::SceneEvent>>>,
    pub cuts: Vec<f64>,
    pub progress: f32,
    pub saved_cuts: usize,
}
