//! One open video: its player, its video renderer, its seek-bar thumbnails.

mod sleep;

pub use sleep::{Remains, SleepCandidate, tabs_to_sleep};

use crate::AppWindow;
use crate::chapter_thumbs::ChapterThumbs;
use slint::Image;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;
use vuna_core::{Bookmark, FavoriteScene, MediaId, PlayerCommand, PlayerState, TabId};
use vuna_player::{GetProcAddress, Player, Thumbnail, Thumbnailer, VideoRenderer};
use vuna_volumes::VolumeId;

pub struct Tab {
    pub id: TabId,
    /// `None` while the tab sleeps: its mpv was closed to save memory (see `sleep`).
    player: Option<Arc<Player>>,
    /// For making the player again when the tab wakes.
    ui: slint::Weak<AppWindow>,
    dirty: Arc<AtomicBool>,
    /// Last snapshot of `player.state()`, refreshed on the UI thread. While the tab sleeps or
    /// wakes, it keeps showing how the tab was left.
    pub state: PlayerState,
    /// The A-B repeat and the delays, kept with `state`.
    pub sync: vuna_core::sync::SyncInfo,
    /// Set while the file is being loaded again after sleeping.
    waking: Option<sleep::Waking>,
    /// Commands given while waking, run once the file is back.
    queued: RefCell<Vec<PlayerCommand>>,
    /// Subtitle files added to this video by hand (loaded again when the tab wakes).
    added_subtitles: Vec<PathBuf>,
    /// When the tab was last shown (the app's counter); the longest unseen sleep first.
    pub last_shown: u64,
    /// Where the tab sits in the strip: set when a video is first opened in it (D-058).
    pub seq: u64,
    /// Created lazily inside the rendering notifier, where the window's GL context is current.
    renderer: Option<VideoRenderer>,
    /// The tab's video is on screen. A tab playing in the background (D-058) gets new frames
    /// from mpv all the time; only a visible one asks the window to redraw for them.
    visible: Arc<AtomicBool>,
    thumbnailer: Option<(PathBuf, Thumbnailer)>,
    /// Latest requested thumbnail time (f64 bits); frames for older requests are dropped.
    wanted_thumb: Arc<AtomicU64>,
    /// This player is a page layer's (the photo viewer's): its seek bar's preview is shown only
    /// while that layer is up, and is made from the file mpv plays, not from the library's
    /// record of it.
    pub thumbs_to_overlay: bool,
    /// Start frames of the chapter list, made in the background while the list is open.
    chapter_thumbs: RefCell<Option<ChapterThumbs>>,

    /// A video has been opened in this tab (it shows the player, not the start screen).
    pub loaded: bool,
    /// The file being opened while its fingerprint is computed.
    pub opening: Option<PathBuf>,
    /// Keep a new video covered until its first frame has been rendered.
    pub video_fade_pending: bool,
    /// The file this tab shows (kept after opening, for labels before mpv reports a title).
    pub path: Option<PathBuf>,
    /// Set when the file was renamed in vuna while open (mpv still reports the old name).
    pub title_override: Option<String>,
    /// A running scene scan ("create chapters"); dropping it cancels.
    pub scenes: Option<SceneScan>,
    /// Scene detection already ran to the end on this video: it is offered once (D-039).
    pub scenes_done: bool,
    /// How the last scene scan of this tab's video ended (shown in the chapter panel).
    pub scenes_outcome: SceneOutcome,
    /// How many chapters the last scene scan of this session added.
    pub scenes_made: Option<usize>,
    /// Content fingerprint of the open file (library key).
    pub media: Option<MediaId>,
    /// The chapters kept in the library (the user's and the ones scene detection found).
    pub bookmarks: Vec<Bookmark>,
    /// The scenes the user marked as favorites: a list apart from the chapters.
    pub favorite_scenes: Vec<FavoriteScene>,
    /// This viewing was counted as a play (`vuna_core::watched::play_counts`), once.
    pub session_started: bool,
    /// Seconds of this viewing actually played (the position going on while playing, not
    /// seeks), and the position it was last added at, with when.
    pub played: f64,
    pub played_from: Option<(f64, Instant)>,
    pub last_saved: Instant,
    pub saved_while_paused: bool,
    /// Title and duration have been written to the library for this file.
    pub details_recorded: bool,
    /// The video has been put in the history (`vuna_core::watched`).
    pub in_history: bool,
    /// Whether the end of this file was already acted on (queue, autoplay), until playback leaves
    /// the end.
    pub end: crate::app::video_session::VideoSession,
    /// Opened in the background (D-058): the file is handed to mpv paused.
    pub open_paused: bool,
    /// Where a tab opened in the background waits, until mpv loads it (its resume point).
    pub waiting_at: Option<f64>,
    /// The path last handed to mpv (differs from `path` after a rename that didn't reopen). Set
    /// it with [`Tab::set_mpv_path`].
    pub mpv_path: Option<PathBuf>,
    /// The name in vuna of the file mpv has open, when it was renamed since mpv opened it: mpv
    /// goes on with the file and keeps naming it as it opened it (see [`Tab::state_file`]).
    pub mpv_renamed: Option<PathBuf>,
    /// The playlist this video was started from. While it is set, the side panel lists the
    /// playlist instead of the folder and autoplay goes on in the playlist (D-060).
    pub context: Option<PlaylistContext>,
    /// Set while a video from the queue plays: where the list goes on after the queued videos.
    pub detour: Option<Detour>,
    /// Autoplay is choosing this tab's next video: the tab stays awake until it is played.
    pub autoplay_pending: bool,
    /// The removable volume this tab's file is on was pulled out (its id and label). The tab
    /// sleeps and neither wakes nor opens anything until the volume is back (D-084).
    pub source_gone: Option<(VolumeId, String)>,
    /// The tab shows photos instead of a video (D-119): the folder's list, the place in it, the
    /// zoom. Such a tab has no mpv and nothing of a video's state; `path` is the photo on screen.
    pub photo: Option<Box<crate::viewer::Session>>,
    /// mpv could not open the file it was given, and which kind of trouble it was. The path is
    /// the file it is about, so a later open of another file leaves it behind.
    pub failure: Option<(PathBuf, crate::failure::Kind)>,
    /// A device plays this video: the commands for the player go to it (see `cast`).
    pub cast: crate::cast::Hook,
    /// How the picture is zoomed (the wheel, see `App::video_wheel`): the zoom and the move of it.
    pub view_zoom: std::cell::Cell<(f64, f64, f64)>,
    /// What the song or spoken audio this tab plays says of itself (D-083), once the open has
    /// read it. Whether the tab plays audio at all is [`Tab::is_audio`], known from the start.
    pub audio: Option<Box<crate::music::track::Track>>,
    /// Whether `path` is music or spoken audio, decided once per path (see [`Tab::is_audio`]).
    audio_kind: std::cell::RefCell<Option<(PathBuf, bool)>>,
}

impl Drop for Tab {
    /// A photo tab that goes, in whatever way, stops what its decoding was asked for.
    fn drop(&mut self) {
        if let Some(photo) = self.photo.as_mut() {
            photo.let_go(crate::viewer::engine(), self.id);
        }
    }
}

/// Where the list a tab goes through came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListSource {
    /// A saved playlist (its id); the side panel can reorder it.
    Playlist(i64),
    /// The results page of a search, as they stood when a video was opened from it.
    Search,
    /// The page of a mix list suggestion, as it stood when a video was opened from it.
    Mix,
    /// A folder page that lists the folders below it too (D-132), as it stood when a video was
    /// opened from it. The name is the folder's.
    Subfolders,
    /// Any other list of videos as it stood when one was opened from it (the favorites, the
    /// history, a mix list suggestion, a row of Home, "Play all"). The name is the page's or the
    /// row's.
    Page,
}

/// A list being played through in a tab: a playlist's videos in its own order (without the
/// files that were missing when it started), or the videos of a search results page in the
/// order shown, as a snapshot. `name` is the playlist's name or the query text.
#[derive(Clone, Debug)]
pub struct PlaylistContext {
    pub source: ListSource,
    pub name: String,
    pub paths: Vec<PathBuf>,
    /// The order `paths` had before the side panel sorted them (empty while none is in effect).
    pub original: Vec<PathBuf>,
    /// The order the side panel put `paths` in, if any.
    pub sort: Option<crate::home::FolderSort>,
}

/// Where a tab's list is picked up again after videos from the queue have played (D-209): the
/// last video of the list that played, and the videos taken from the queue since, which the
/// list goes past if it holds them too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detour {
    pub anchor: PathBuf,
    pub played: Vec<PathBuf>,
}

impl PlaylistContext {
    /// The videos of a page as it stood, in the order shown.
    pub fn of_snapshot(source: ListSource, name: &str, paths: Vec<PathBuf>) -> Self {
        PlaylistContext {
            source,
            name: name.to_owned(),
            paths,
            original: Vec::new(),
            sort: None,
        }
    }

    /// Puts the list in `sort`'s order (`None` brings back the order it was made in). `order`
    /// returns the new order of the paths it is given, from the order they are in now.
    pub fn arrange(
        &mut self,
        sort: Option<crate::home::FolderSort>,
        order: impl FnOnce(Vec<PathBuf>, crate::home::FolderSort) -> Vec<PathBuf>,
    ) {
        if self.sort.is_none() {
            self.original = self.paths.clone();
        }
        let base = self.original.clone();
        self.paths = match sort {
            Some(sort) => order(base, sort),
            None => std::mem::take(&mut self.original),
        };
        self.sort = sort;
        if sort.is_none() {
            self.original.clear();
        }
    }

    /// The file `old` was renamed to `new`.
    pub fn renamed(&mut self, old: &std::path::Path, new: &std::path::Path) {
        for p in self
            .paths
            .iter_mut()
            .chain(self.original.iter_mut())
            .filter(|p| *p == old)
        {
            *p = new.to_path_buf();
        }
    }
}

impl Tab {
    /// The video of the tab's list that the list follows: the one playing, or while a queued
    /// video plays, the one the queue interrupted.
    pub fn anchor(&self) -> Option<&std::path::Path> {
        self.detour
            .as_ref()
            .map(|d| d.anchor.as_path())
            .or(self.path.as_deref())
    }

    /// The playlist or search the tab goes through, for the MCP status. Only while the video
    /// shown is in it (otherwise the tab follows its folder).
    pub fn list_status(&self) -> Option<vuna_core::ListStatus> {
        let ctx = self.context.as_ref()?;
        let current = self.anchor()?;
        let index = ctx.paths.iter().position(|p| p == current)?;
        Some(vuna_core::ListStatus {
            kind: match ctx.source {
                ListSource::Playlist(_) | ListSource::Mix => vuna_core::ListKind::Playlist,
                ListSource::Search => vuna_core::ListKind::Search,
                ListSource::Subfolders => vuna_core::ListKind::Folder,
                ListSource::Page => vuna_core::ListKind::Page,
            },
            name: ctx.name.clone(),
            index,
            count: ctx.paths.len(),
        })
    }

    /// `dirty` is shared by all tabs: the first state change schedules one UI refresh.
    pub fn new(
        id: TabId,
        ui: slint::Weak<AppWindow>,
        dirty: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let player = new_player(&ui, &dirty)?;
        Ok(Self::with_player(id, ui, dirty, Some(Arc::new(player))))
    }

    /// A tab for photos: no mpv is made for it (D-119).
    pub fn new_photo(id: TabId, ui: slint::Weak<AppWindow>, dirty: Arc<AtomicBool>) -> Self {
        Self::with_player(id, ui, dirty, None)
    }

    fn with_player(
        id: TabId,
        ui: slint::Weak<AppWindow>,
        dirty: Arc<AtomicBool>,
        player: Option<Arc<Player>>,
    ) -> Self {
        Tab {
            id,
            player,
            ui,
            dirty,
            state: PlayerState::default(),
            sync: Default::default(),
            waking: None,
            queued: RefCell::default(),
            added_subtitles: Vec::new(),
            last_shown: 0,
            seq: 0,
            renderer: None,
            visible: Arc::new(AtomicBool::new(false)),
            thumbnailer: None,
            wanted_thumb: Arc::new(AtomicU64::new(0)),
            thumbs_to_overlay: false,
            chapter_thumbs: RefCell::new(None),
            loaded: false,
            opening: None,
            video_fade_pending: false,
            path: None,
            title_override: None,
            scenes: None,
            scenes_done: false,
            scenes_outcome: SceneOutcome::None,
            scenes_made: None,
            media: None,
            bookmarks: Vec::new(),
            favorite_scenes: Vec::new(),
            session_started: false,
            played: 0.0,
            played_from: None,
            last_saved: Instant::now(),
            saved_while_paused: false,
            details_recorded: false,
            in_history: false,
            end: Default::default(),
            open_paused: false,
            waiting_at: None,
            mpv_path: None,
            mpv_renamed: None,
            context: None,
            detour: None,
            autoplay_pending: false,
            source_gone: None,
            photo: None,
            failure: None,
            cast: Default::default(),
            view_zoom: std::cell::Cell::new((1.0, 0.0, 0.0)),
            audio: None,
            audio_kind: std::cell::RefCell::new(None),
        }
    }

    /// The tab plays music or spoken audio (D-083): it shows the now-playing view and not a
    /// picture. Decided by the file's kind, never by mpv's tracks (it calls a cover a video).
    ///
    /// Asked at every sync of the window, so the kind is worked out once per path (the open
    /// does it, see `App::start_open_in`) and kept: telling a `.mod` file's kind reads its first
    /// bytes. A rename to another extension is a new path, worked out again.
    pub fn is_audio(&self) -> bool {
        if self.photo.is_some() {
            return false;
        }
        let Some(path) = self.path.as_deref() else {
            return false;
        };
        if let Some((known, audio)) = self.audio_kind.borrow().as_ref()
            && known == path
        {
            return *audio;
        }
        let audio = crate::folder::MediaKind::of(path) == Some(crate::folder::MediaKind::Audio);
        self.audio_kind.replace(Some((path.to_path_buf(), audio)));
        audio
    }

    /// Tells the player whether the files it loads from now on are audio for the now-playing
    /// view (see `Player::set_audio_view`). Call before every load.
    pub fn sync_audio_view(&self) {
        if let Some(p) = &self.player {
            p.set_audio_view(self.is_audio());
        }
    }

    /// Runs a command, or keeps it until the file is back when the tab sleeps or wakes (mpv
    /// drops a seek that comes before the file is loaded). Opening another file or stopping
    /// needs no wait (a stop left waiting would undo the open that follows it on a rename).
    pub fn apply(&self, cmd: PlayerCommand) {
        // Nothing to run it on, and keys pressed meanwhile must not pile up for the wake. A
        // photo tab has no player at all: a command for a video is not for it.
        if self.source_gone.is_some() || self.photo.is_some() {
            return;
        }
        let starts: Vec<f64> = self.state.chapters.iter().map(|c| c.time).collect();
        let cmd = match self.cast.handle(cmd, &starts) {
            crate::cast::Handled::Consumed => return,
            crate::cast::Handled::OpenPaused(path, start) => {
                self.open_paused_at(&path, start);
                return;
            }
            crate::cast::Handled::Local(cmd) => cmd,
        };
        self.apply_local(cmd)
    }

    /// As `apply`, but for the PC's own player whatever a device is playing (what the cast does
    /// to keep it paused, and to take it back to where the device was).
    pub fn apply_local(&self, cmd: PlayerCommand) {
        if self.source_gone.is_some() || self.photo.is_some() {
            return;
        }
        let now = matches!(cmd, PlayerCommand::Open { .. } | PlayerCommand::Stop);
        match &self.player {
            Some(p) if self.waking.is_none() || now => p.apply(cmd),
            _ => self.queued.borrow_mut().push(cmd),
        }
    }

    /// The player, when a video is loaded in it (not asleep, not idle).
    pub fn player(&self) -> Option<&Arc<Player>> {
        self.player
            .as_ref()
            .filter(|p| self.waking.is_none() && !p.is_idle())
    }

    /// Loads `path` paused at `start` (a video opened in the background). Like any open, mpv
    /// starts it once the tab has a renderer, that is, once the tab is first shown.
    pub fn open_paused_at(&self, path: &std::path::Path, start: Option<f64>) {
        if let Some(p) = &self.player {
            p.open_with(
                path,
                vuna_player::OpenOptions {
                    start,
                    paused: true,
                    ..Default::default()
                },
            );
        }
    }

    /// Adds a subtitle file in `language` (a code) to the video and shows it.
    pub fn add_subtitle_in(&mut self, path: &std::path::Path, language: Option<&str>) {
        match (language, &self.player, &self.waking) {
            (Some(l), Some(p), None) => {
                self.added_subtitles.push(path.to_path_buf());
                p.add_subtitle_in(path, l);
            }
            _ => self.add_subtitle(path),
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

    /// See `Player::play_external_audio` (the video editor's preview of the edited sound).
    ///
    /// `false` when nothing was sent (no player, or it is waking up): the caller must not count
    /// the sound as playing.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn play_external_audio(
        &self,
        path: Option<&std::path::Path>,
        restore: Option<i64>,
    ) -> bool {
        if let (Some(p), None) = (&self.player, &self.waking) {
            p.play_external_audio(path, restore);
            true
        } else {
            false
        }
    }

    /// See `Player::set_audio_filter`.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn set_audio_filter(&self, filters: &str) {
        if let Some(p) = &self.player {
            p.set_audio_filter(filters);
        }
    }

    /// See `Player::set_video_filter`.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn set_video_filter(&self, filters: &str) {
        if let Some(p) = &self.player {
            p.set_video_filter(filters);
        }
    }

    /// Why the player refused `filters` (the last ones asked for), once it has tried them;
    /// `None` while they are on, still waiting, or another filter was asked for since.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn video_filter_refused(&self, filters: &str) -> Option<String> {
        let st = self.player.as_ref()?.video_filter_status();
        (!st.pending && st.wanted == filters)
            .then_some(st.error)
            .flatten()
    }

    /// See `Player::set_composite`.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn set_composite(&self, composite: Option<vuna_player::Composite>) {
        if let Some(p) = &self.player {
            p.set_composite(composite);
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
        if self.cast.scrub(seconds) {
            return;
        }
        if let Some(p) = &self.player
            && self.waking.is_none()
        {
            p.scrub(seconds);
        }
    }

    /// See `Player::scrub_begin`.
    pub fn scrub_begin(&self, seconds: f64) {
        if self.cast.scrub(seconds) {
            return;
        }
        if let Some(p) = &self.player
            && self.waking.is_none()
        {
            p.scrub_begin(seconds);
        }
    }

    /// See `Player::scrub_end`.
    pub fn scrub_end(&self, exact: Option<f64>) {
        if self.cast.scrub_end(exact) {
            return;
        }
        if let Some(p) = &self.player {
            p.scrub_end(exact);
        }
    }

    /// See `Player::scrubbing_while_playing`.
    pub fn scrubbing_while_playing(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| p.scrubbing_while_playing())
    }

    pub fn duration(&self) -> f64 {
        self.state.duration()
    }

    /// The video is playing and has sound (the speaker mark on its tab, like a browser's tab
    /// playing audio). Not while it is being loaded, paused, ended or asleep.
    pub fn is_playing(&self) -> bool {
        self.loaded
            && self.player.is_some()
            && self.waking.is_none()
            && self.opening.is_none()
            && self.state_is_current()
            && !self.state.paused
            && !self.state.eof
            && self
                .state
                .tracks_of(vuna_core::TrackKind::Audio)
                .next()
                .is_some()
    }

    /// Draws the current frame, creating the renderer on first use.
    pub fn render(
        &mut self,
        gl: GetProcAddress<'_>,
        redraw: &crate::app::notify::VideoRedraw,
        width: u32,
        height: u32,
    ) {
        self.render_into(gl, redraw, 0, width, height, true);
    }

    /// Draws into framebuffer `fbo` (0 = window). See `VideoRenderer::render_flipped`.
    pub fn render_into(
        &mut self,
        gl: GetProcAddress<'_>,
        redraw: &crate::app::notify::VideoRedraw,
        fbo: i32,
        width: u32,
        height: u32,
        flip_y: bool,
    ) {
        let Some(player) = &self.player else {
            return;
        };
        if self.renderer.is_none() {
            let redraw = redraw.clone();
            let visible = self.visible.clone();
            match VideoRenderer::new(player, gl, move || {
                if !visible.load(Ordering::Relaxed) {
                    return;
                }
                redraw.request();
            }) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    tracing::error!("video renderer: {e}");
                    return;
                }
            }
        }
        if let Some(r) = &self.renderer {
            let first =
                self.video_fade_pending && self.opening.is_none() && player.first_frame_ready();
            r.render_flipped(fbo, width, height, flip_y);
            if first {
                self.video_fade_pending = false;
                // Rendering must not change Slint properties. Publish after this frame instead.
                let ui = self.ui.clone();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.invoke_sync_tick();
                    }
                });
            }
        }
    }

    /// Tells the tab whether its video is on screen (see `visible`).
    pub fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::Relaxed);
    }

    /// Must run while the GL context is current (rendering teardown).
    pub fn drop_renderer(&mut self) {
        self.renderer = None;
    }

    /// Disposes of a closed tab. Call with the window's GL context current: the render context
    /// is freed here, then mpv and the helper threads are shut down on a thread of their own.
    /// Shutting mpv down takes a few hundred milliseconds, which on the UI thread would freeze
    /// the tab strip's close animation.
    pub fn retire(mut self) {
        self.drop_renderer();
        // A sleeping tab has no player left to close.
        let player = self.player.take();
        let thumbnailer = self.thumbnailer.take();
        let scenes = self.scenes.take().map(|s| s._detector);
        drop(self);
        // Counted, so an eject waits for the files this closes (D-084).
        crate::volumes::spawn_tracked("vuna-retire-tab", move || {
            drop(scenes);
            drop(thumbnailer);
            drop(player);
        });
    }

    /// Disposes of the tab of a window that has closed: its renderer went with the window's GL
    /// context (`RenderingTeardown`), and the rest shuts down as in [`Tab::retire`]. Should the
    /// renderer still be there, it is leaked rather than freed without its GL context, which
    /// mpv doesn't allow.
    pub fn retire_after_teardown(mut self) {
        if let Some(renderer) = self.renderer.take() {
            tracing::warn!(
                "tab {}: render context outlived its window; leaked",
                self.id
            );
            std::mem::forget(renderer);
        }
        self.retire();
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
        *self.chapter_thumbs.get_mut() = None;
    }

    /// The tab shows photos (and holds no video).
    pub fn is_photo(&self) -> bool {
        self.photo.is_some()
    }

    /// Before a video is opened in the tab: the photos it showed are let go, and it gets an mpv
    /// if it was made without one or emptied of its photos. (A tab asleep with a video in it
    /// has none either, and wakes by itself.)
    pub fn prepare_for_video(&mut self) -> Result<(), String> {
        let was_photo = match self.photo.take() {
            Some(mut photo) => {
                photo.let_go(crate::viewer::engine(), self.id);
                true
            }
            None => false,
        };
        if self.player.is_none() && (was_photo || !self.loaded) {
            self.player = Some(Arc::new(new_player(&self.ui, &self.dirty)?));
        }
        Ok(())
    }

    /// Forget everything about the previous file.
    pub fn reset_media(&mut self) {
        if let Some(mut photo) = self.photo.take() {
            photo.let_go(crate::viewer::engine(), self.id);
        }
        self.reset_thumbnails();
        self.loaded = false;
        self.path = None;
        self.title_override = None;
        self.scenes = None;
        self.scenes_done = false;
        self.scenes_outcome = SceneOutcome::None;
        self.scenes_made = None;
        self.opening = None;
        self.video_fade_pending = false;
        self.media = None;
        self.bookmarks.clear();
        self.favorite_scenes.clear();
        self.session_started = false;
        self.played = 0.0;
        self.played_from = None;
        self.saved_while_paused = false;
        self.details_recorded = false;
        self.in_history = false;
        self.added_subtitles.clear();
        self.open_paused = false;
        self.waiting_at = None;
        // A new file replaces the one being brought back.
        self.waking = None;
        self.queued.borrow_mut().clear();
        self.failure = None;
        self.source_gone = None;
        self.audio = None;
    }

    /// The video reached its end just now and nothing has dealt with it yet (autoplay and the
    /// queue call this once per ending; playback leaving the end arms it again). A tab that is
    /// waking, or opening another file, has an old snapshot and never ends.
    pub fn take_ended(&mut self) -> bool {
        if self.is_waking() || self.opening.is_some() {
            return false;
        }
        // A tab shows its frames as soon as it has them: only the viewer's player waits for one.
        self.end.observe(crate::app::video_session::EndView {
            eof: self.state.eof,
            state_current: self.loaded && self.state_is_current(),
            frame_seen: true,
        })
    }

    /// mpv was handed `path` (or let go of its file): a rename of the file before no longer
    /// stands.
    pub fn set_mpv_path(&mut self, path: Option<PathBuf>) {
        self.mpv_path = path;
        self.mpv_renamed = None;
    }

    /// The file mpv has open was renamed in vuna from `old` to `new`, and goes on playing: what
    /// the player says of it is about `new` from now on.
    pub fn mpv_file_renamed(&mut self, old: &std::path::Path, new: &std::path::Path) {
        let now = self.mpv_renamed.as_deref().or(self.mpv_path.as_deref());
        if now == Some(old) {
            self.mpv_renamed = Some(new.to_path_buf());
        }
    }

    /// The file the player's state describes, by the name it has now (what is written to the
    /// library, cast, or read for frames): mpv's own name for it, unless the file was renamed in
    /// vuna since mpv opened it.
    pub fn state_file(&self) -> Option<PathBuf> {
        let media = self.state.media.as_ref()?;
        Some(named_now(
            &media.path,
            self.mpv_path.as_deref(),
            self.mpv_renamed.as_deref(),
        ))
    }

    /// mpv's state is about the file this tab holds. Right after a new file is chosen in the
    /// same tab, the state still describes the previous one for a moment: nothing about the new
    /// media may be recorded from it then.
    pub fn state_is_current(&self) -> bool {
        self.state
            .media
            .as_ref()
            .is_some_and(|m| self.mpv_path.as_ref() == Some(&m.path))
    }

    /// mpv could not open this tab's file. Asked of the player itself, not of `failure` (which
    /// the sync only sets later), so nothing is recorded from the properties a failed load
    /// leaves behind: the previous file's length and its end of file.
    pub fn load_failed(&self) -> bool {
        self.failure.is_some()
            || match (&self.player, &self.mpv_path) {
                (Some(p), Some(path)) => p
                    .load_failure()
                    .is_some_and(|f| std::path::Path::new(&f.path) == path.as_path()),
                _ => false,
            }
    }

    /// Short label for the tab strip. mpv's title only once it is about this tab's file: a tab
    /// reused for another video would otherwise show the previous title for a moment.
    pub fn label(&self) -> String {
        if let Some(t) = &self.title_override {
            return t.clone();
        }
        let current = self.opening.is_none() && self.state_is_current();
        match (&self.state.media, &self.path) {
            (Some(m), _) if current && !m.title.is_empty() => m.title.clone(),
            (_, Some(p)) => crate::folder::file_name(p),
            _ => "vuna".into(),
        }
    }

    /// Adds a bookmark just made in the library, keeping the list sorted by time.
    pub fn insert_bookmark(&mut self, bookmark: Bookmark) {
        self.bookmarks.push(bookmark);
        self.bookmarks.sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    /// The chapters (the file's own, and the library's: the user's and the detected ones),
    /// sorted by time. When there are any, the first one starts at 0:00: a chapter that starts
    /// within the first second is it, and otherwise an implicit one is put in front.
    pub fn markers(&self) -> Vec<Marker> {
        chapter_markers(&self.state.chapters, &self.bookmarks)
    }

    /// Start frames for the chapter list, one per time. `order` holds the indexes into `times`
    /// most urgent first while the list is on screen, and `None` while it is not (the worker
    /// then rests). Frames not made yet come back as `None`.
    pub fn chapter_frames(
        &self,
        wanted: &[crate::chapter_thumbs::Wanted],
        order: Option<&[usize]>,
    ) -> Vec<Option<Image>> {
        let none = || vec![None; wanted.len()];
        let mut slot = self.chapter_thumbs.borrow_mut();
        let (Some(order), Some(media), Some(_)) =
            (order, self.media.as_ref(), self.state.media.as_ref())
        else {
            if let Some(t) = slot.as_ref() {
                t.idle();
            }
            return none();
        };
        let Some(path) = self.state_file() else {
            return none();
        };
        let path = &path;
        if path.as_os_str().is_empty() || !self.state_is_current() || self.file_let_go(path) {
            return none();
        }
        if !slot.as_ref().is_some_and(|t| t.is_for(path)) {
            let ui = self.ui.clone();
            *slot = Some(ChapterThumbs::new(media.clone(), path, move || {
                crate::app::notify::tick(&ui)
            }));
        }
        let Some(thumbs) = slot.as_ref() else {
            return none();
        };
        let urgent: Vec<_> = order
            .iter()
            .filter_map(|&i| wanted.get(i).copied())
            .collect();
        thumbs.want_with(&urgent);
        let times: Vec<f64> = wanted.iter().map(|w| w.time).collect();
        thumbs.images_for(&times)
    }

    fn ensure_thumbnailer(&mut self, ui: &slint::Weak<AppWindow>) {
        let overlay = self.thumbs_to_overlay;
        // The file by the name it has now (a file renamed while it plays keeps playing, its old
        // name is gone).
        let Some(path) = (if overlay {
            self.mpv_renamed.clone().or_else(|| self.mpv_path.clone())
        } else {
            self.state_file()
        }) else {
            return;
        };
        if path.as_os_str().is_empty()
            || self.thumbnailer.as_ref().is_some_and(|(p, _)| *p == path)
            || self.file_let_go(&path)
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
            let (buffer, aspect) = crate::app::frames::pixels(&thumb);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = weak.upgrade() else { return };
                // The bar belongs to the video in front: a picture that comes late for a player
                // that is not in front any more is dropped.
                let st = slint::ComponentHandle::global::<crate::VideoView>(&ui);
                if crate::view::page_layer_up(&ui) == overlay {
                    st.set_thumbnail(Image::from_rgba8(buffer));
                    st.set_thumbnail_aspect(aspect);
                    st.set_thumbnail_ready(true);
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
    let player = Player::new(move || crate::app::notify::tick_if_clean(&dirty, &ui))
        .map_err(|e| e.to_string())?;
    // Every new video starts at the volume the person left (a waking tab sets its own after).
    let audio = crate::audio_memory::current();
    player.apply(PlayerCommand::SetVolume(audio.volume));
    player.apply(PlayerCommand::SetMute(audio.muted));
    Ok(player)
}

/// A chapter that starts within this many seconds of the beginning is the first chapter.
pub const START_WINDOW: f64 = 1.0;

/// The id of the first chapter's row in the side panel while the video has none of its own for it.
pub const IMPLICIT_START: &str = "start";

/// The chapters (the file's own, and the library's: the user's and the detected ones), sorted
/// by time. When there are any, the first one starts at 0:00: a chapter that starts within the
/// first second is it, and otherwise an implicit one is put in front.
pub fn chapter_markers(file: &[vuna_core::Chapter], library: &[Bookmark]) -> Vec<Marker> {
    let mut m: Vec<Marker> = file
        .iter()
        .map(|c| Marker {
            time: c.time,
            title: c.title.clone(),
            bookmark: None,
            implicit: false,
        })
        .chain(library.iter().map(|b| Marker {
            time: b.time,
            title: b.title.clone(),
            bookmark: Some(b.id),
            implicit: false,
        }))
        .collect();
    m.sort_by(|a, b| a.time.total_cmp(&b.time));
    if m.first().is_some_and(|first| first.time >= START_WINDOW) {
        m.insert(
            0,
            Marker {
                time: 0.0,
                title: None,
                bookmark: None,
                implicit: true,
            },
        );
    }
    m
}

/// A chapter: one from the file, one the library keeps (`bookmark` holds its id) or the implicit
/// one at 0:00 that a video with chapters always starts with.
#[derive(Debug, Clone)]
pub struct Marker {
    pub time: f64,
    pub title: Option<String>,
    pub bookmark: Option<i64>,
    /// The first chapter, which only makes the video start at a chapter: it has no row in the
    /// library until it is named.
    pub implicit: bool,
}

impl Marker {
    /// Can be renamed here: the library's chapters, and the first one (named, it gets a row).
    pub fn editable(&self) -> bool {
        self.bookmark.is_some() || self.implicit
    }

    /// Display title: its own, else "Chapter N" (`number` is 1-based).
    pub fn label(&self, chapter_word: &str, number: usize) -> String {
        vuna_core::names::display_title(self.title.as_deref(), chapter_word, number)
    }
}

/// Labels for all markers in order.
pub fn marker_labels(markers: &[Marker], chapter_word: &str) -> Vec<String> {
    markers
        .iter()
        .enumerate()
        .map(|(i, m)| m.label(chapter_word, i + 1))
        .collect()
}

/// Scene cuts worth a chapter. The detector has already merged cuts that are too close (its
/// minimum chapter is at least 3 seconds and a twentieth of the video); this keeps the cuts it
/// found away from the chapters the user made, which stay whatever happens: no cut is kept
/// within a hundredth of the video (3 to 30 seconds) of one of them, or of the end.
/// `duration` 0 (unknown yet) uses the 3-second floor.
pub fn chapter_cuts(cuts: &[f64], duration: f64, fixed: &[f64]) -> Vec<f64> {
    let min_len = (duration / 100.0).clamp(3.0, 30.0);
    let mut sorted: Vec<f64> = cuts.iter().copied().filter(|t| t.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    let mut kept = Vec::new();
    let mut last = 0.0;
    for t in sorted {
        let before_end = duration <= 0.0 || duration - t >= min_len;
        let clear_of_fixed = fixed.iter().all(|f| (t - f).abs() >= min_len);
        let after = fixed
            .iter()
            .copied()
            .filter(|f| *f <= t)
            .fold(last, f64::max);
        if t - after >= min_len && before_end && clear_of_fixed {
            kept.push(t);
            last = t;
        }
    }
    kept
}

/// Times of the chapters a new scene scan keeps: the user's own (added, named or moved).
pub fn kept_marks(bookmarks: &[vuna_core::Bookmark]) -> Vec<f64> {
    bookmarks
        .iter()
        .filter(|b| b.kind == vuna_core::BookmarkKind::User)
        .map(|b| b.time)
        .collect()
}

/// How the last scene scan of a video ended, for the chapter panel (D-100).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneOutcome {
    /// No scan yet, or it produced chapters.
    None = 0,
    /// It stopped before the end of the file: nothing was changed and it can be run again.
    Failed = 1,
    /// It read the whole file and found no scene changes.
    NoChanges = 2,
}

/// What the chapter panel's scene button says. A count appears only for a scan that is over:
/// the detector hands its chapters over when it has read the whole file, so while it runs there
/// is no number to give, only how far it has read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SceneLabel {
    /// Not run yet (the button is offered).
    Offer,
    /// Running, `percent` of the file read.
    Scanning { percent: u8 },
    /// Stopped before the end; can be run again.
    Failed,
    /// Read to the end and found nothing.
    NoChanges,
    /// Ran to the end. `made` is how many chapters this run added, when this run is known.
    Done { made: Option<usize> },
}

/// The label for a tab: `scanning` is the progress (0 to 1) of a scan that is running.
pub fn scene_label(
    scanning: Option<f32>,
    outcome: SceneOutcome,
    done: bool,
    made: Option<usize>,
) -> SceneLabel {
    if let Some(progress) = scanning {
        let percent = (progress.clamp(0.0, 1.0) * 100.0).floor() as u8;
        return SceneLabel::Scanning { percent };
    }
    match outcome {
        SceneOutcome::Failed => SceneLabel::Failed,
        SceneOutcome::NoChanges => SceneLabel::NoChanges,
        SceneOutcome::None if done => SceneLabel::Done {
            made: made.filter(|n| *n > 0),
        },
        SceneOutcome::None => SceneLabel::Offer,
    }
}

/// State of a scene scan: events arrive from the detector thread.
pub struct SceneScan {
    pub _detector: vuna_player::SceneDetector,
    pub events: Arc<std::sync::Mutex<Vec<vuna_player::SceneEvent>>>,
    pub cuts: Vec<f64>,
    pub progress: f32,
    pub saved_cuts: usize,
}

/// The file mpv describes as `described`, by the name it has now: `renamed` when mpv opened it as
/// `opened` and it was renamed since, else as mpv names it.
fn named_now(
    described: &std::path::Path,
    opened: Option<&std::path::Path>,
    renamed: Option<&std::path::Path>,
) -> PathBuf {
    match renamed {
        Some(now) if opened == Some(described) => now.to_path_buf(),
        _ => described.to_path_buf(),
    }
}

#[cfg(test)]
mod rename_tests {
    use super::named_now;
    use std::path::Path;

    #[test]
    fn the_open_file_is_named_as_it_is_called_now() {
        let (old, new) = (Path::new("/v/clip.mp4"), Path::new("/v/Summit.mp4"));
        // Renamed while it plays: the library, cast and the frames get the new name.
        assert_eq!(named_now(old, Some(old), Some(new)), new);
        // Not renamed: mpv's name.
        assert_eq!(named_now(old, Some(old), None), old);
        // The state still describes the file before (another one was just handed): its own
        // name, never the renamed file's.
        let other = Path::new("/v/other.mp4");
        assert_eq!(named_now(other, Some(old), Some(new)), other);
    }
}

#[cfg(test)]
mod chapter_tests {
    use super::{
        Marker, SceneLabel, SceneOutcome, chapter_cuts, chapter_markers, marker_labels, scene_label,
    };
    use vuna_core::{Bookmark, BookmarkKind, MediaId};

    fn bookmark(time: f64) -> Bookmark {
        Bookmark {
            id: 1,
            media: MediaId::v1(1, 1),
            time,
            title: None,
            note: None,
            created_at: 0,
            kind: BookmarkKind::Scene,
            favorite: false,
        }
    }

    #[test]
    fn a_running_scan_shows_progress_and_never_a_count() {
        assert_eq!(
            scene_label(Some(0.0), SceneOutcome::None, false, None),
            SceneLabel::Scanning { percent: 0 }
        );
        assert_eq!(
            scene_label(Some(0.376), SceneOutcome::None, false, Some(0)),
            SceneLabel::Scanning { percent: 37 }
        );
        // A scan run again over an earlier result still just says it is running.
        assert_eq!(
            scene_label(Some(2.0), SceneOutcome::NoChanges, true, Some(5)),
            SceneLabel::Scanning { percent: 100 }
        );
    }

    #[test]
    fn a_scan_that_is_over_says_how_it_ended() {
        assert_eq!(
            scene_label(None, SceneOutcome::None, false, None),
            SceneLabel::Offer
        );
        assert_eq!(
            scene_label(None, SceneOutcome::Failed, false, Some(0)),
            SceneLabel::Failed
        );
        assert_eq!(
            scene_label(None, SceneOutcome::NoChanges, true, Some(0)),
            SceneLabel::NoChanges
        );
        assert_eq!(
            scene_label(None, SceneOutcome::None, true, Some(7)),
            SceneLabel::Done { made: Some(7) }
        );
    }

    #[test]
    fn a_finished_scan_never_claims_zero_chapters() {
        // Finished earlier (the count is not known) or every cut was merged away.
        assert_eq!(
            scene_label(None, SceneOutcome::None, true, None),
            SceneLabel::Done { made: None }
        );
        assert_eq!(
            scene_label(None, SceneOutcome::None, true, Some(0)),
            SceneLabel::Done { made: None }
        );
    }

    #[test]
    fn short_chapters_are_merged() {
        // A one-minute video: at least 3 s per chapter.
        let cuts = [2.0, 6.0, 8.0, 9.5, 15.0, 17.0, 40.0, 57.0];
        assert_eq!(chapter_cuts(&cuts, 60.0, &[]), [6.0, 9.5, 15.0, 40.0, 57.0]);
    }

    #[test]
    fn the_users_chapters_count_as_chapter_starts() {
        // A chapter of the user's at 15 s: no cut within 3 s of it, and the next one counts
        // from it.
        let cuts = [6.0, 12.0, 14.0, 17.0, 18.0, 30.0];
        assert_eq!(chapter_cuts(&cuts, 60.0, &[15.0]), [6.0, 12.0, 18.0, 30.0]);
    }

    #[test]
    fn scales_with_length() {
        // Two hours: 30 s (the cap), not 72.
        let cuts = [20.0, 45.0, 70.0, 120.0];
        assert_eq!(chapter_cuts(&cuts, 7200.0, &[]), [45.0, 120.0]);
        // Unknown duration: the 3 s floor, nothing dropped at the end.
        assert_eq!(chapter_cuts(&[2.0, 6.0, 7.0, 99.0], 0.0, &[]), [6.0, 99.0]);
    }

    #[test]
    fn a_video_with_chapters_always_starts_with_one_at_zero() {
        let tab = |times: &[f64]| {
            let marks: Vec<Bookmark> = times.iter().map(|t| bookmark(*t)).collect();
            chapter_markers(&[], &marks)
        };
        // None at all: no list (the panel says the video has none).
        assert!(tab(&[]).is_empty());
        // The first one at 30 s: an implicit one in front.
        let m = tab(&[30.0, 90.0]);
        assert_eq!(m.len(), 3);
        assert!(m[0].implicit && m[0].time == 0.0 && m[0].bookmark.is_none());
        assert!(!m[1].implicit);
        // One within the first second is the first chapter, with no second one in front.
        let m = tab(&[0.4, 60.0]);
        assert_eq!(m.len(), 2);
        assert!(!m[0].implicit);
        // One at 0 exactly too.
        assert_eq!(tab(&[0.0, 60.0]).len(), 2);
    }

    #[test]
    fn unnamed_chapters_are_numbered() {
        let m = |title: Option<&str>| Marker {
            time: 0.0,
            title: title.map(str::to_owned),
            bookmark: None,
            implicit: false,
        };
        let markers = [m(None), m(Some("Opening")), m(Some("  ")), m(None)];
        assert_eq!(
            marker_labels(&markers, "Chapter"),
            ["Chapter 1", "Opening", "Chapter 3", "Chapter 4"]
        );
    }

    #[test]
    fn the_list_stands_where_the_queue_interrupted_it() {
        use super::{Detour, ListSource, PlaylistContext, Tab};
        use std::path::PathBuf;
        let mut tab = Tab::new_photo(1, slint::Weak::default(), Default::default());
        let list: Vec<PathBuf> = ["/m/a.mp4", "/m/b.mp4", "/m/c.mp4"]
            .map(PathBuf::from)
            .to_vec();
        tab.path = Some(list[0].clone());
        tab.context = Some(PlaylistContext::of_snapshot(
            ListSource::Page,
            "Mix",
            list.clone(),
        ));
        // Playing a file of its list: the list stands there.
        assert_eq!(tab.anchor(), Some(list[0].as_path()));
        let status = tab.list_status().expect("a list");
        assert_eq!(status.kind, vuna_core::ListKind::Page);
        assert_eq!(
            (status.name.as_str(), status.index, status.count),
            ("Mix", 0, 3)
        );
        // A video from the queue plays: the list still stands at the file it left.
        tab.path = Some(PathBuf::from("/other/q.mp4"));
        tab.detour = Some(Detour {
            anchor: list[0].clone(),
            played: vec![PathBuf::from("/other/q.mp4")],
        });
        assert_eq!(tab.anchor(), Some(list[0].as_path()));
    }

    #[test]
    fn a_sorted_list_comes_back_in_the_order_it_was_made_in() {
        use super::{ListSource, PlaylistContext};
        use crate::home::FolderSort;
        use std::path::{Path, PathBuf};
        let paths = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(PathBuf::from).collect() };
        let mut ctx = PlaylistContext::of_snapshot(
            ListSource::Search,
            "q",
            paths(&["/x/c.mp4", "/x/a.mp4", "/x/b.mp4"]),
        );
        let by_name = |mut p: Vec<PathBuf>, _sort: FolderSort| {
            p.sort();
            p
        };
        ctx.arrange(Some(FolderSort::Name), by_name);
        assert_eq!(ctx.paths, paths(&["/x/a.mp4", "/x/b.mp4", "/x/c.mp4"]));
        // Another sort starts from the original order, not from the sorted one.
        ctx.arrange(Some(FolderSort::NameDesc), |p, _sort| {
            assert_eq!(p, paths(&["/x/c.mp4", "/x/a.mp4", "/x/b.mp4"]));
            p
        });
        assert_eq!(ctx.sort, Some(FolderSort::NameDesc));
        // A rename while sorted reaches both orders.
        ctx.renamed(Path::new("/x/a.mp4"), Path::new("/x/z.mp4"));
        ctx.arrange(None, by_name);
        assert_eq!(ctx.paths, paths(&["/x/c.mp4", "/x/z.mp4", "/x/b.mp4"]));
        assert!(ctx.sort.is_none() && ctx.original.is_empty());
    }
}
