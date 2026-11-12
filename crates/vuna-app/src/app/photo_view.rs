//! The photo viewer in the window (D-119): a tab that shows photos instead of a video, with the
//! folder's list, previous and next, zoom and pan, animations, and the few things to do with a
//! photo (copy it, show it in its folder, open it with another app).
//!
//! The tab is an ordinary `Tab` whose `photo` holds a `viewer::Session`; it has no mpv and no
//! video state, and the window draws nothing of the video while it is in front (`PhotoState.active`
//! in Slint). The session says where things are, the engine decodes, this file connects them to
//! the window: it opens photos in tabs, runs the keys and the pointer, and writes what the session
//! knows into the Slint global `PhotoState` on every sync.

use super::video_layer::{Fate, Return};
use super::*;
use crate::PhotoState;
use crate::codes::Section;
use crate::folder::{MediaKind, file_name, natural_cmp};
use crate::home::Page;
use crate::viewer::geometry::{Mode, STEP, Size};
use crate::viewer::load::FailKind;
use crate::viewer::opening::{self, Lifecycle, Place};
use crate::viewer::session::{Env, Session};
use crate::viewer::swipe::{self, Swipe};
use crate::viewer::{self, position_text};

/// How a wheel notch maps to zoom steps: the pointer's scroll in logical pixels per step. A mouse
/// wheel sends 120 for each notch (measured under X11); a touchpad sends many small ones that
/// add up the same way.
const WHEEL_PER_STEP: f32 = 120.0;
/// A single wheel event never zooms by more than this many steps.
const WHEEL_MAX_STEPS: f32 = 3.0;
/// The arrow keys move a zoomed photo by this fraction of the viewer.
const PAN_KEY: f32 = 0.2;
/// How long the zoom stays said over the picture.
const FLASH: Duration = Duration::from_millis(1100);

/// Whether `path` is shown by the photo viewer (by its name, like everything about kinds).
pub fn is_photo(path: &Path) -> bool {
    MediaKind::of(path) == Some(MediaKind::Image)
}

/// The photos of `dir` in natural name order.
fn photos_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| is_photo(p))
        .collect();
    files.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    files
}

/// The list a photo is gone through in: the one it was opened from if it is in it, else its
/// folder's photos.
fn photo_list(path: &Path, from: Option<Arc<Vec<PathBuf>>>) -> Arc<Vec<PathBuf>> {
    match from.filter(|l| l.iter().any(|p| p == path)) {
        Some(l) => l,
        None => {
            let mut files = path.parent().map(photos_in).unwrap_or_default();
            if !files.iter().any(|p| p == path) {
                files.push(path.to_path_buf());
            }
            Arc::new(files)
        }
    }
}

/// Where a photo opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// In front: in the tab already showing that folder's photos, or a tab of its own.
    Front,
    /// A tab of its own, in front (a tab that came from another window).
    New,
    /// A tab of its own, behind the one in front (a middle click or Ctrl+click).
    Background,
    /// In this tab, whatever it holds.
    Tab(usize),
}

/// The viewer floating over the page in front (no tab, no mpv): its own session, owned by an id
/// of its own so that what it asked the engine for can be told apart from any tab's. It lives
/// while the page it was opened over is in front and is never saved or restored.
pub(super) struct Overlay {
    id: u32,
    /// The browse tab and page it floats over; it goes away when either is no longer in front.
    pub(super) host: (TabId, Page),
    pub(super) life: Lifecycle,
    pub(super) session: Session,
    /// It is a layer of the browse tab's history (a video opened as the next page of the tab):
    /// it stays while the entry in front has a layer, and Back closes it.
    pub(super) layered: bool,
    /// Where the video the overlay opened with starts, when not at its saved position.
    pub(super) start: Option<(PathBuf, f64)>,
    /// What its list is called in the side panel when the list is not a folder's (a row of Home,
    /// the favorites): empty when the list names itself.
    pub(super) list_name: String,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.session.let_go(viewer::engine(), self.id);
    }
}

/// What the window remembers of what it last showed of a photo tab, so that the pictures are only
/// handed to Slint when they changed (comparing two textures would read all of their pixels).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Presented {
    tab: TabId,
    rev: u64,
}

impl App {
    /// A photo tab is in front: the viewer shows, and the video's controls and keys do not.
    pub fn photo_mode(&self) -> bool {
        self.has_media() && self.tab().is_photo()
    }

    /// The viewer is on screen, as an overlay or as the tab in front: its keys and pointer apply.
    pub fn viewer_front(&self) -> bool {
        self.overlay_open() || self.photo_mode()
    }

    /// What Esc does for the viewer, or nothing when it is not about a photo (see
    /// `opening::escape`).
    pub fn viewer_escape(&self) -> Option<opening::Escape> {
        let front = opening::Front {
            overlay: self.overlay_open(),
            fullscreen: crate::app::chrome_fullscreen(&self.ui()),
            photo_tab: self.photo_mode(),
            other_tabs: self.photo_mode()
                && !crate::browse::closing_empties_window(
                    &self.browse,
                    &self.video_shown(),
                    crate::browse::TabRef::Video(self.active),
                ),
            slideshow: self.slideshow_on(),
            panel: self.photo_side_open(),
        };
        match opening::escape(front) {
            opening::Escape::Pass => None,
            step => Some(step),
        }
    }

    /// An overlay is open and takes input (not one that is fading out).
    pub fn overlay_open(&self) -> bool {
        self.live_overlay().is_some()
    }

    /// An overlay is on screen, fading out or not: it owns the screen and the keyboard.
    pub fn overlay_exists(&self) -> bool {
        self.photo_overlay.is_some()
    }

    /// An overlay is on screen and fading out: input is ignored until it is gone.
    pub fn overlay_closing(&self) -> bool {
        self.photo_overlay
            .as_ref()
            .is_some_and(|o| o.life.is_closing())
    }

    pub(super) fn live_overlay(&self) -> Option<&Overlay> {
        self.photo_overlay
            .as_ref()
            .filter(|o| o.life.accepts_input())
    }

    /// The window became the active one.
    pub fn note_window_activated(&self) {
        self.window_activated.set(Some(Instant::now()));
    }

    /// The photo on the overlay, for the MCP status.
    pub(super) fn overlay_status(&self) -> Option<vuna_core::PhotoStatus> {
        let s = &self.live_overlay()?.session;
        Some(vuna_core::PhotoStatus {
            path: s.path()?.to_path_buf(),
            index: s.index,
            count: s.len(),
            zoom: s.percent,
            video: s.on_video(),
            slideshow: self.slideshow_status(self.live_overlay()?.id),
        })
    }

    /// The id the viewer in front asks the engine under: the overlay's (while it takes input), or
    /// the photo tab's.
    pub(super) fn viewer_owner(&self) -> Option<u32> {
        if let Some(o) = &self.photo_overlay {
            return o.life.accepts_input().then_some(o.id);
        }
        self.photo_mode().then(|| self.tab().id)
    }

    // ---- opening ----

    /// The click hook of the folder pages (D-119): a card that is a photo opens in the viewer, in
    /// the order of the page it was clicked on. Returns whether it was a photo.
    pub(super) fn open_photo_card(&mut self, section: Section, index: usize) -> bool {
        let Some(entry) = self.home_entry(section, index) else {
            return false;
        };
        if entry.kind != crate::photo::EntryKind::Photo {
            return false;
        }
        let place = opening::place_for_click(
            self.photo_opening(),
            self.background_click(),
            self.showing_home,
        );
        // The overlay goes through the page's videos too; a tab only through its photos.
        let list = (section == Section::PageGrid).then(|| {
            if place == Place::Overlay {
                self.page_media_list()
            } else {
                self.page_photo_list()
            }
        });
        // The card's picture is on screen at once while the photo is decoded.
        let preview = self
            .view
            .photos
            .borrow_mut()
            .image_of(&entry.path)
            .map(|image| (image, (entry.photo.width, entry.photo.height)));
        match place {
            Place::Overlay => self.open_overlay(&entry.path, list, preview, false),
            Place::FrontTab => self.open_photo_with(&entry.path, list, Target::Front, preview),
            Place::BackgroundTab => {
                self.open_photo_with(&entry.path, list, Target::Background, preview)
            }
        }
        true
    }

    /// A tile's "Open": the same as a click on it.
    pub(super) fn open_photo_tile(&mut self, section: Section, path: &Path) {
        let index = self.with_home(|h| {
            let list = match section {
                Section::Recent => &h.recent,
                Section::PageGrid => &h.page_videos,
                Section::NextUp => &h.next_up,
                Section::Folder(n) => &h.folders.get(n)?.videos,
                _ => return None,
            };
            list.iter().position(|e| e.path == path)
        });
        if let Some(index) = index {
            self.open_photo_card(section, index);
        }
    }

    /// The photos of the page being shown, in the page's order.
    pub(super) fn page_photo_list(&self) -> Arc<Vec<PathBuf>> {
        Arc::new(self.with_home(|h| {
            h.page_videos
                .iter()
                .filter(|e| e.kind == crate::photo::EntryKind::Photo)
                .map(|e| e.path.clone())
                .collect::<Vec<_>>()
        }))
    }

    /// The photos and the videos of the page being shown, in the page's order (the videos
    /// folded away as "not interested" only while their fold is open).
    pub(super) fn page_media_list(&self) -> Arc<Vec<PathBuf>> {
        let shown = self.with_home(|h| self.pick_visible(h));
        Arc::new(self.with_home(|h| {
            h.page_videos
                .iter()
                .take(shown)
                .map(|e| e.path.clone())
                .collect::<Vec<_>>()
        }))
    }

    /// Opens `path` over the page in front, with `list` (the photos the page is about) to go
    /// through: the duplicates page's pictures.
    pub(super) fn open_photo_over_page(&mut self, path: &Path, list: Vec<PathBuf>) {
        self.open_overlay(path, Some(Arc::new(list)), None, false);
    }

    /// Opens the photo over the page in front: the page keeps its place, and closing the overlay
    /// shows it as it was.
    pub(super) fn open_overlay(
        &mut self,
        path: &Path,
        list: Option<Arc<Vec<PathBuf>>>,
        preview: Option<(slint::Image, (u32, u32))>,
        layered: bool,
    ) {
        if self.refuse_unopenable(path) {
            return;
        }
        let Some(host) = self.browse.get(self.active_browse).map(|t| t.id) else {
            return;
        };
        // A window has one player for its overlays: a layer playing out of sight in another tab
        // stops now, as if it had been closed there (Forward in that tab opens it again). A
        // photo's overlay too, as its list may reach a video.
        self.discard_hidden_overlay();
        let list = photo_list(path, list);
        let at = list.iter().position(|p| p == path).unwrap_or(0);
        // The cards under the overlay do not play.
        self.stop_preview();
        let mut session = Session::new(list, at, Instant::now());
        if let Some((thumb, size)) = preview {
            session.set_preview(thumb, size);
        }
        // One that is still fading out is replaced: the new photo fades in from where it is.
        self.photo_overlay = Some(Overlay {
            id: self.ids.next(),
            host: (host, self.page.clone()),
            life: if layered {
                Lifecycle::instant(Instant::now())
            } else {
                Lifecycle::new(Instant::now())
            },
            session,
            layered,
            start: None,
            list_name: String::new(),
        });
        self.overlay_timer.stop();
        self.photo_presented.set(Presented::default());
        self.overlay_changed();
        self.poke();
        self.photo_sync();
    }

    /// Tells Slint whether an overlay is open and gives the keyboard to the window's key scope.
    fn overlay_changed(&self) {
        let ui = self.ui();
        let st = ui.global::<PhotoState>();
        st.set_overlay(self.overlay_exists());
        st.set_overlay_open(self.overlay_open());
        let (fade_in, fade_out) = self
            .photo_overlay
            .as_ref()
            .map_or((opening::FADE_IN, opening::FADE_OUT), |o| {
                o.life.fade_lengths()
            });
        st.set_overlay_layer(self.photo_overlay.as_ref().is_some_and(|o| o.layered));
        st.set_overlay_in(fade_in.as_millis() as i32);
        st.set_overlay_out(fade_out.as_millis() as i32);
        st.set_focus_serial(st.get_focus_serial().wrapping_add(1));
    }

    /// Starts the fade-out of the overlay; the session lives on until it is over (see
    /// [`App::overlay_tick`]). False when there is no overlay or it is already closing, so no
    /// route closes it twice.
    pub(super) fn begin_close_overlay(&mut self) -> bool {
        let now = Instant::now();
        let Some(overlay) = self.photo_overlay.as_mut() else {
            return false;
        };
        if !overlay.life.close(now) {
            return false;
        }
        // The sound stops with the click, not after the fade.
        self.overlay_video_stop();
        let Some(overlay) = self.photo_overlay.as_mut() else {
            return false;
        };
        let after = overlay.life.release_in(now).unwrap_or_default();
        self.leave_video_layer();
        self.overlay_changed();
        self.release_overlay_in(after);
        if after.is_zero() {
            // A page of its own goes at once.
            self.overlay_tick();
        }
        true
    }

    /// Asks for a `sync` after `after`, when the fade-out may be over.
    fn release_overlay_in(&self, after: Duration) {
        let weak = self.ui.clone();
        self.overlay_timer
            .start(slint::TimerMode::SingleShot, after, move || {
                super::notify::tick(&weak)
            });
    }

    /// In `sync`: lets go of an overlay whose fade-out is over, and gives the keyboard back.
    fn overlay_tick(&mut self) {
        let now = Instant::now();
        let due = self.photo_overlay.as_ref().is_some_and(|o| {
            o.life.phase(now) == opening::Phase::Closing && o.life.release_due(now)
        });
        if !due {
            // A timer may fire a hair early: look again when the fade is really over.
            let rest = self
                .photo_overlay
                .as_ref()
                .and_then(|o| o.life.release_in(now))
                .filter(|r| !r.is_zero());
            if let Some(rest) = rest {
                self.release_overlay_in(rest.max(Duration::from_millis(1)));
            }
            return;
        }
        self.overlay_timer.stop();
        drop(self.photo_overlay.take());
        self.photo_presented.set(Presented::default());
        self.overlay_changed();
        self.photo_timer.stop();
        self.poke();
    }

    /// Esc, the close button, a click beside the picture: back to the page, as it was, after
    /// a short fade. Returns whether there was an overlay.
    pub fn close_overlay(&mut self) -> bool {
        if self.photo_overlay.is_none() {
            return false;
        }
        if self.begin_close_overlay() {
            self.poke();
            self.sync();
        }
        true
    }

    /// The overlay's button: the photo moves to a tab of its own, in front, and the page it floated
    /// over is left as it was.
    pub fn overlay_to_tab(&mut self) {
        if self.viewer_play_video() {
            return;
        }
        let Some(o) = self.live_overlay() else { return };
        let shown = o.session.path().map(|p| {
            let photos: Vec<PathBuf> = o
                .session
                .list
                .iter()
                .filter(|p| is_photo(p))
                .cloned()
                .collect();
            (p.to_path_buf(), Arc::new(photos))
        });
        if let Some((path, list)) = shown
            && self.begin_close_overlay()
        {
            self.open_photo(&path, Some(list), Target::New);
        }
    }

    /// An overlay belongs to the page it was opened over: when another page is in front, or a
    /// photo's overlay finds another tab in front, it fades out and is put away. One that is a
    /// layer of the tab's history also goes when the entry in front has no layer (Back was
    /// pressed); when only its tab went behind another, it is hidden instead and its video
    /// plays on (see `video_layer::overlay_fate`).
    fn close_stale_overlay(&mut self) {
        let here = self.browse.get(self.active_browse).map(|t| t.id);
        let layer_here = self
            .browse
            .get(self.active_browse)
            .is_some_and(|t| t.layer().is_some());
        let Some(fate) = self.photo_overlay.as_ref().map(|o| {
            super::video_layer::overlay_fate(super::video_layer::Over {
                page_in_front: self.showing_home,
                same_tab: Some(o.host.0) == here,
                same_page: o.host.1 == self.page,
                layered: o.layered,
                layer_in_front: layer_here,
            })
        }) else {
            return;
        };
        match fate {
            Fate::Keep => {}
            Fate::Hide => self.hide_overlay(),
            Fate::Close => {
                self.begin_close_overlay();
            }
        }
    }

    /// The layer's tab went behind another: the overlay is put out of sight as it is, its video
    /// playing on, and its entry stays in the tab's history. One that is fading out finishes.
    fn hide_overlay(&mut self) {
        if !self
            .photo_overlay
            .as_ref()
            .is_some_and(|o| o.life.accepts_input())
        {
            return;
        }
        let Some(mut o) = self.photo_overlay.take() else {
            return;
        };
        // Its pictures are let go of, as a photo tab's in the background; they are asked for
        // again when it shows.
        o.session.let_go(viewer::engine(), o.id);
        // Only one layer is hidden at a time: opening this one ended any other (see
        // `open_overlay`), and the player is this one's now, so nothing is stopped here.
        if let Some(old) = self.hidden_overlay.replace(o) {
            self.step_back_from_layer(old.host.0, &old.host.1);
        }
        self.overlay_timer.stop();
        // Nothing of it is drawn while it is away (a slideshow it ran stops: its viewer is not
        // in front, see `slideshow_step`).
        self.photo_timer.stop();
        self.photo_presented.set(Presented::default());
        self.overlay_video_hide();
        self.overlay_changed();
        self.poke();
    }

    /// In every photo sync: a hidden layer shows again when its tab is in front on the entry it
    /// was left on, and is let go of (its video stopping) when the tab closed or moved on.
    pub(super) fn settle_hidden_overlay(&mut self) {
        let Some(o) = self.hidden_overlay.as_ref() else {
            return;
        };
        let host = self.browse.iter().find(|t| t.id == o.host.0);
        let fate = super::video_layer::hidden_fate(super::video_layer::Away {
            host_open: host.is_some(),
            host_in_front: self.showing_home
                && self.browse.get(self.active_browse).map(|t| t.id) == Some(o.host.0),
            same_page: o.host.1 == self.page,
            layer_in_front: host.is_some_and(|t| t.layer().is_some()),
        });
        match fate {
            Return::StayHidden => {}
            Return::Discard => self.discard_hidden_overlay(),
            Return::Show => {
                let Some(o) = self.hidden_overlay.take() else {
                    return;
                };
                // The cards under the overlay do not play.
                self.stop_preview();
                // One still fading out over the page is replaced, as when an overlay opens.
                self.photo_overlay = Some(o);
                self.overlay_timer.stop();
                self.photo_presented.set(Presented::default());
                self.overlay_changed();
                self.poke();
            }
        }
    }

    /// The hidden layer goes for good: its video stops where it is (the position saved, the
    /// card updated) and, if its tab still has the layer's entry in front, the tab steps back
    /// from it as Esc would, so Forward can bring it back.
    pub(super) fn discard_hidden_overlay(&mut self) {
        let Some(o) = self.hidden_overlay.take() else {
            return;
        };
        self.stop_overlay_player(o.layered);
        if o.layered {
            self.step_back_from_layer(o.host.0, &o.host.1);
        }
        self.poke();
    }

    /// Opens the photo at `path`. `list` is the photos it is one of, in order (the page it was
    /// opened from); without one the folder is read.
    pub(super) fn open_photo(
        &mut self,
        path: &Path,
        list: Option<Arc<Vec<PathBuf>>>,
        target: Target,
    ) {
        self.open_photo_with(path, list, target, None);
    }

    /// [`App::open_photo`] with the thumbnail the page holds for the photo and the photo's size.
    fn open_photo_with(
        &mut self,
        path: &Path,
        list: Option<Arc<Vec<PathBuf>>>,
        target: Target,
        preview: Option<(slint::Image, (u32, u32))>,
    ) {
        // A file that is not there or on a volume that is out says so instead of an empty tab.
        if self.refuse_unopenable(path) {
            return;
        }
        let list = photo_list(path, list);
        let at = list.iter().position(|p| p == path).unwrap_or(0);
        let dir = path.parent().map(Path::to_path_buf);
        let index = match target {
            Target::Tab(i) if i < self.tabs.len() => i,
            // The tab already looking at this folder's photos takes the new one.
            Target::Front => self
                .tabs
                .iter()
                .position(|t| {
                    t.photo
                        .as_ref()
                        .is_some_and(|s| s.path().and_then(Path::parent) == dir.as_deref())
                })
                .or_else(|| self.empty_or_new_photo_tab())
                .unwrap_or(self.active),
            _ => match self.empty_or_new_photo_tab() {
                Some(i) => i,
                None => return,
            },
        };
        let background = target == Target::Background;
        if !background {
            if self.showing_home {
                self.save_browse_scroll();
            } else {
                self.save_position(true);
            }
            self.stop_preview();
            self.preview_left_at.clear();
        }
        let seq = (!self.tabs[index].loaded).then(|| self.next_strip_seq());
        let (held, entries, queued, running) = viewer::engine().stats();
        tracing::info!(
            "photo viewer: {} opened; {} photos in the list, cache {} MB in {entries} pictures, {queued} jobs waiting, {running} running",
            path.display(),
            list.len(),
            held >> 20
        );
        let tab = &mut self.tabs[index];
        // A video in this tab stops (nothing else of it is kept).
        tab.apply(PlayerCommand::Stop);
        tab.reset_media();
        if let Some(seq) = seq {
            tab.seq = seq;
        }
        tab.loaded = true;
        tab.path = Some(path.to_path_buf());
        let mut session = Session::new(list, at, Instant::now());
        if let Some((thumb, size)) = preview {
            session.set_preview(thumb, size);
        }
        tab.photo = Some(Box::new(session));
        if background {
            self.note_opened_in_new_tab();
            self.sync();
            return;
        }
        self.active = index;
        self.showing_home = false;
        let ui = self.ui();
        ui.set_has_media(true);
        ui.global::<PhotoState>().set_active(true);
        self.after_tab_switch();
        self.poke();
    }

    /// A tab without a video, or a new one made without an mpv.
    fn empty_or_new_photo_tab(&mut self) -> Option<usize> {
        if let Some(i) = self.tabs.iter().position(|t| !t.loaded) {
            return Some(i);
        }
        self.tabs.push(Tab::new_photo(
            self.ids.next(),
            self.ui.clone(),
            self.dirty.clone(),
        ));
        Some(self.tabs.len() - 1)
    }

    // ---- going through the folder ----

    /// ←, →, Page Up, Page Down and the arrows on the picture: `delta` photos on, or back.
    pub fn photo_step(&mut self, delta: isize) {
        self.photo_step_moved(delta);
    }

    /// [`Self::photo_step`], saying whether there was another photo to go to.
    pub(super) fn photo_step_moved(&mut self, delta: isize) -> bool {
        let now = Instant::now();
        let fade = self.switch_fade();
        let moved = self
            .with_photo(|s, _| s.go_by(delta, now, fade))
            .unwrap_or(false);
        self.photo_moved(moved);
        moved
    }

    /// A click on the left (-1) or the right (1) edge of the viewer: the previous or the next
    /// photo at once. The second click of a double click on the picture does not move again (the
    /// double click zooms, see `swipe::EdgeClicks`), and neither does the click that only brought
    /// the window forward. Beside the picture a double click is two clicks.
    pub fn photo_edge_click(&mut self, edge: i32, on_picture: bool) {
        let since = self.window_activated.get().map(|t| t.elapsed());
        if opening::is_activating_click(since) {
            return;
        }
        let now = Instant::now();
        let go = self
            .with_photo(|s, _| s.edge_clicks.click(edge, on_picture, now))
            .unwrap_or(false);
        if go && self.photo_step_moved(edge as isize) && on_picture {
            self.with_photo(|s, _| s.edge_clicks.moved(edge, now));
        }
    }

    /// A swipe was let go: the picture was carried `dx` (negative to the left) at `velocity`
    /// pixels per second in a viewer `width` wide. When it goes on, the photo is switched here
    /// and now, without the soft fade (the window slides the new picture in from where the
    /// neighbour was); the answer is 1 for the next photo, -1 for the previous one and 0 when the
    /// picture goes back.
    pub fn photo_swipe_end(&mut self, dx: f32, velocity: f32, width: f32) -> i32 {
        let now = Instant::now();
        let Some(swipe) = self.with_photo(|s, _| {
            let swipe = swipe::decide(dx, velocity, width, s.index > 0, s.index + 1 < s.len());
            match swipe {
                Swipe::Next => s.go_slid(s.index + 1, now),
                Swipe::Prev => s.go_slid(s.index - 1, now),
                Swipe::Back => {}
            }
            s.edge_clicks.reset();
            swipe
        }) else {
            return 0;
        };
        self.photo_moved(swipe != Swipe::Back);
        swipe.code()
    }

    /// Home and End: the first or the last photo.
    pub fn photo_edge(&mut self, last: bool) {
        self.photo_step(if last { isize::MAX } else { isize::MIN });
    }

    /// The viewers (the overlay and the photo tabs) follow a photo that was renamed.
    pub(super) fn rename_in_viewers(&mut self, old: &Path, new: &Path) {
        if let Some(o) = self.photo_overlay.as_mut() {
            o.session.renamed(old, new);
        }
        for tab in &mut self.tabs {
            if let Some(s) = tab.photo.as_mut() {
                s.renamed(old, new);
            }
        }
    }

    /// The viewers step past a photo that is gone; one left with nothing to show closes.
    pub(super) fn forget_photo_in_viewers(&mut self, path: &Path) {
        let now = Instant::now();
        let overlay_empty = self
            .photo_overlay
            .as_mut()
            .is_some_and(|o| o.session.forget(path, now));
        if overlay_empty {
            self.close_overlay();
        }
        for i in (0..self.tabs.len()).rev() {
            let Some(session) = self.tabs[i].photo.as_mut() else {
                continue;
            };
            if session.forget(path, now) {
                self.close_tab_at(i);
            } else if let Some(shown) = session.path().map(Path::to_path_buf) {
                self.tabs[i].path = Some(shown);
            }
        }
        self.photo_presented.set(Presented::default());
        self.photo_view_changed();
    }

    /// The photo on screen changed: the tab is named after it and the viewer asks for it.
    pub(super) fn photo_moved(&mut self, moved: bool) {
        if !moved {
            return;
        }
        if self.photo_overlay.is_some() {
            self.poke();
            self.photo_sync();
            return;
        }
        let path = self
            .tabs
            .get(self.active)
            .and_then(|t| t.photo.as_ref())
            .and_then(|s| s.path().map(Path::to_path_buf));
        if let Some(path) = path {
            self.tab_mut().path = Some(path);
        }
        self.poke();
        // The tab strip and the window's title follow the photo too.
        self.sync();
    }

    // ---- the view ----

    /// The wheel: zoom at the pointer. `dy` is the scroll in logical pixels, up is positive.
    pub fn photo_wheel(&mut self, dy: f32, at: (f32, f32)) {
        if dy == 0.0 || !dy.is_finite() {
            return;
        }
        let steps = (dy / WHEEL_PER_STEP).clamp(-WHEEL_MAX_STEPS, WHEEL_MAX_STEPS);
        self.photo_zoom_at(STEP.powf(steps), at);
    }

    /// A pinch on a touch screen or a trackpad (where the system sends one): `ratio` is the
    /// change since the last report.
    pub fn photo_pinch(&mut self, ratio: f32, at: (f32, f32)) {
        self.photo_zoom_at(ratio, at);
    }

    fn photo_zoom_at(&mut self, factor: f32, at: (f32, f32)) {
        if self.viewer_on_video() {
            return;
        }
        let now = Instant::now();
        self.with_photo(|s, env| {
            s.zoom_at(env, factor, at);
            s.glide = true;
            s.flash_until = Some(now + FLASH);
        });
        self.photo_view_changed();
    }

    /// `+` and `-`: one step in or out around the middle of the viewer.
    pub fn photo_zoom_key(&mut self, steps: i32) {
        if self.viewer_on_video() {
            return;
        }
        let now = Instant::now();
        self.with_photo(|s, env| {
            s.zoom_center(env, STEP.powi(steps));
            s.glide = true;
            s.flash_until = Some(now + FLASH);
        });
        self.photo_view_changed();
    }

    /// A drag moves the zoomed picture.
    pub fn photo_drag(&mut self, dx: f32, dy: f32) {
        if self.viewer_on_video() {
            return;
        }
        self.with_photo(|s, env| {
            s.pan_by(env, dx, dy);
            s.glide = false;
        });
        self.photo_view_changed();
    }

    /// The arrow keys move a zoomed picture by a fifth of the viewer.
    pub fn photo_pan_key(&mut self, x: f32, y: f32) {
        // With the list open, Up and Down walk it unless the picture is zoomed.
        if y != 0.0 && self.photo_panel_arrow(y > 0.0) {
            return;
        }
        if self.viewer_on_video() {
            return;
        }
        self.with_photo(|s, env| {
            let (w, h) = (env.viewport.w, env.viewport.h);
            s.pan_by(env, -x * w * PAN_KEY, -y * h * PAN_KEY);
            s.glide = true;
        });
        self.photo_view_changed();
    }

    /// A double click on the picture at `at` (viewer coordinates): zooms in about that point, or
    /// shows the whole picture again. When the first click was in an edge zone it has already gone
    /// to the next photo, which this takes back, so that the zoom is of the photo clicked.
    pub fn photo_double_click(&mut self, at: (f32, f32)) {
        let now = Instant::now();
        let back = self
            .with_photo(|s, _| s.edge_clicks.take_back(now))
            .flatten();
        if let Some(edge) = back {
            let moved = self
                .with_photo(|s, _| match s.index.checked_add_signed(-(edge as isize)) {
                    Some(to) => {
                        s.go_slid(to, now);
                        true
                    }
                    None => false,
                })
                .unwrap_or(false);
            self.photo_moved(moved);
        }
        if self.viewer_on_video() {
            // The two clicks paused and resumed the video; the double click is full screen.
            self.toggle_fullscreen();
            return;
        }
        self.with_photo(|s, env| {
            s.double_click_at(env, at);
            s.glide = true;
            s.flash_until = Some(now + FLASH);
        });
        self.photo_view_changed();
    }

    /// The bar's two views and their keys.
    pub fn photo_set_mode(&mut self, mode: i32) {
        if self.viewer_on_video() {
            return;
        }
        let now = Instant::now();
        let mode = match mode {
            1 => Mode::Fill,
            _ => Mode::Fit,
        };
        self.with_photo(|s, _| {
            s.set_mode(mode, now);
            s.glide = true;
            s.flash_until = Some(now + FLASH);
        });
        self.photo_view_changed();
    }

    /// The viewer's size, as Slint reports it.
    pub fn photo_resized(&mut self, w: f32, h: f32) {
        if self.photo_viewport.get() == (w, h) {
            return;
        }
        self.photo_viewport.set((w, h));
        if self.viewer_front() {
            let now = Instant::now();
            self.with_photo(|s, _| {
                s.glide = false;
                s.changed = now;
            });
            self.photo_sync();
        }
    }

    fn photo_view_changed(&mut self) {
        self.poke();
        self.photo_sync();
    }

    /// Space on an animated photo.
    pub fn photo_toggle_play(&mut self) {
        let now = Instant::now();
        if self.with_photo(|s, _| s.toggle_pause(now)).unwrap_or(false) {
            self.poke();
            self.photo_sync();
        }
    }

    // ---- what to do with the photo ----

    /// The path of the photo on screen.
    pub(in crate::app) fn photo_path(&self) -> Option<PathBuf> {
        if self.photo_overlay.is_some() {
            let o = self.live_overlay()?;
            return o.session.path().map(Path::to_path_buf);
        }
        self.tab().photo.as_ref()?.path().map(Path::to_path_buf)
    }

    /// Ctrl+C and the button: the photo as an image on the clipboard, as the picture is (turned
    /// upright, in sRGB). The decode and the copy run on a thread of their own; one of more than
    /// 100 megapixels is shrunk, as the clipboard of most systems cannot hold such an image.
    pub fn photo_copy(&self) {
        if self.viewer_on_video() {
            return;
        }
        if let Some(path) = self.photo_path() {
            self.copy_photo_at(path);
        }
    }

    /// [`App::photo_copy`] for the photo at `path`, from the viewer or from a tile's menu.
    pub(super) fn copy_photo_at(&self, path: PathBuf) {
        let ui = self.ui.clone();
        crate::spawn::named("vuna-photo-copy", move || {
            let _reading = crate::volumes::read_guard(&path);
            let options = vuna_image::DecodeOptions {
                max_size: Some((10_000, 10_000)),
                max_pixels: viewer::load::MAX_PICTURE_PIXELS,
                ..vuna_image::DecodeOptions::default()
            };
            let copied = vuna_image::decode(&path, &options)
                .map_err(|e| e.to_string())
                .and_then(|img| crate::clipboard::set_image(img.width, img.height, img.rgba));
            if let Err(e) = &copied {
                tracing::warn!("copy photo {}: {e}", path.display());
            }
            let _ = slint::invoke_from_event_loop(move || {
                let Some(ui) = ui.upgrade() else { return };
                let st = ui.global::<PhotoState>();
                ui.set_bezel_icon(slint::Image::default());
                ui.set_bezel_text(if copied.is_ok() {
                    st.get_copied()
                } else {
                    st.get_copy_failed()
                });
                ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
            });
        });
    }

    /// Opens the photo with the app the system uses for it. Not a stand-in for the viewer: for a
    /// format vuna cannot show, or when something else is wanted.
    pub fn photo_open_external(&self) {
        let Some(path) = self.photo_path() else {
            return;
        };
        crate::spawn::named("vuna-photo-open", move || {
            if let Err(e) = opener::open(&path) {
                tracing::warn!("open {}: {e}", path.display());
            }
        });
    }

    /// Shows the photo in the file manager, selected.
    pub fn photo_reveal(&self) {
        if let Some(path) = self.photo_path() {
            self.reveal(&path);
        }
    }

    // ---- for the photo editor (`edit_host`) ----

    /// The id the viewer in front works under: the editor covering it belongs to it.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn editor_owner(&self) -> Option<u32> {
        self.viewer_owner()
    }

    /// Whether the viewer with this id is still open (the overlay taking input, or a photo tab).
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn viewer_alive(&self, id: u32) -> bool {
        self.photo_overlay
            .as_ref()
            .is_some_and(|o| o.id == id && o.life.accepts_input())
            || self.tabs.iter().any(|t| t.id == id && t.photo.is_some())
    }

    /// The photo on screen and its size when it can be edited: a still picture that opened.
    pub(crate) fn editable_photo(&self) -> Option<(PathBuf, (u32, u32))> {
        let s = self.front_session()?;
        if s.on_video() || s.is_animated() || (s.failure.is_some() && s.shown.is_none()) {
            return None;
        }
        Some((self.photo_path()?, s.display_size().unwrap_or((1, 1))))
    }

    /// An edit of the photo on screen was saved as `path`: the viewer goes to it.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn photo_adopt(&mut self, path: &Path) {
        let now = Instant::now();
        let moved = self.with_photo(|s, _| s.adopt(path, now)).unwrap_or(false);
        self.photo_moved(moved);
    }

    /// The photo on screen was replaced on disk: it is read again.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn photo_reload(&mut self) {
        let now = Instant::now();
        self.with_photo(|s, _| s.reload(now));
        self.photo_presented.set(Presented::default());
        self.photo_view_changed();
    }

    // ---- the window follows the session ----

    /// Runs `f` on the session of the tab in front, with what it needs to know about the window.
    pub(super) fn with_photo<R>(&mut self, f: impl FnOnce(&mut Session, &Env) -> R) -> Option<R> {
        if self.showing_home && self.photo_overlay.is_none() {
            return None;
        }
        let ui = self.ui.upgrade()?;
        let scale = ui.window().scale_factor();
        let (w, h) = self.photo_viewport.get();
        let wake = self.photo_wake.clone();
        if let Some(o) = self.photo_overlay.as_mut() {
            if !o.life.accepts_input() {
                return None;
            }
            let env = Env {
                viewport: Size::new(w, h),
                scale,
                now: Instant::now(),
                owner: o.id,
                wake: &wake,
                engine: viewer::engine(),
            };
            return Some(f(&mut o.session, &env));
        }
        let tab = self.tabs.get_mut(self.active)?;
        let owner = tab.id;
        let session = tab.photo.as_deref_mut()?;
        let env = Env {
            viewport: Size::new(w, h),
            scale,
            now: Instant::now(),
            owner,
            wake: &wake,
            engine: viewer::engine(),
        };
        Some(f(session, &env))
    }

    /// In `sync`, and after anything the user did to the photo: takes what the engine finished,
    /// asks it for what is missing, moves an animation on and writes the result into the window.
    /// A photo tab that is not in front lets go of its pictures.
    pub(super) fn photo_sync(&mut self) {
        self.overlay_tick();
        self.settle_hidden_overlay();
        self.close_stale_overlay();
        self.follow_video_layer();
        self.slideshow_step();
        self.fill_poster();
        self.overlay_video_sync();
        let front = (!self.showing_home).then_some(self.active);
        let overlay = self.photo_overlay.is_some();
        if !overlay && self.tabs.iter().all(|t| !t.is_photo()) {
            // Nothing of a photo anywhere: no engine is started for a player of videos.
            return;
        }
        let engine = viewer::engine();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let id = tab.id;
            if let Some(photo) = tab.photo.as_mut()
                && Some(i) != front
            {
                photo.let_go(engine, id);
            }
        }
        let Some(ui) = self.ui.upgrade() else { return };
        let state = ui.global::<PhotoState>();
        let in_front = front.is_some_and(|i| self.tabs[i].is_photo());
        if state.get_active() != in_front {
            state.set_active(in_front);
        }
        if !in_front && !overlay {
            self.photo_timer.stop();
            return;
        }
        let viewport = self.photo_viewport.get();
        let wake = if let Some(o) = self.photo_overlay.as_mut() {
            let gone = o.session.path().is_some_and(crate::volumes::is_released);
            drive(
                &ui,
                &mut o.session,
                o.id,
                gone,
                viewport,
                &self.photo_wake,
                &self.photo_presented,
            )
        } else {
            let tab = &mut self.tabs[self.active];
            let (id, gone) = (
                tab.id,
                tab.path.as_deref().is_some_and(|p| tab.file_let_go(p)),
            );
            let Some(session) = tab.photo.as_deref_mut() else {
                return;
            };
            let wake = drive(
                &ui,
                session,
                id,
                gone,
                viewport,
                &self.photo_wake,
                &self.photo_presented,
            );
            // The tab is named after the photo on screen.
            if let Some(path) = session.path().map(Path::to_path_buf)
                && tab.path.as_deref() != Some(path.as_path())
            {
                tab.path = Some(path);
            }
            wake
        };
        self.sync_photo_panel();
        self.sync_photo_info();
        self.sync_photo_favorite();
        // A slideshow's dissolve is drawn frame by frame without the rest of the window's sync.
        let dissolving = self.front_session().is_some_and(Session::cross_fading);
        match wake {
            Some(after) => {
                let weak = self.ui.clone();
                self.photo_timer
                    .start(slint::TimerMode::SingleShot, after, move || {
                        if dissolving {
                            super::slideshow::frame(&weak);
                        } else {
                            super::notify::tick(&weak);
                        }
                    });
            }
            None => self.photo_timer.stop(),
        }
    }
}

/// Takes what the engine finished for a session, asks it for what is missing, moves an animation
/// on and writes the result into the window. Returns when it wants to be called again.
fn drive(
    ui: &AppWindow,
    session: &mut Session,
    owner: u32,
    gone: bool,
    viewport: (f32, f32),
    wake: &viewer::Wake,
    presented: &std::cell::Cell<Presented>,
) -> Option<Duration> {
    let env = Env {
        viewport: Size::new(viewport.0, viewport.1),
        scale: ui.window().scale_factor(),
        now: Instant::now(),
        owner,
        wake,
        engine: viewer::engine(),
    };
    let after = if gone {
        // Its volume is out: nothing is read until it is back.
        session.volume_out(&env)
    } else {
        session.update(&env)
    };
    session.tick_animation(env.now);
    session.end_fade(env.now);
    let shown = Presented {
        tab: owner,
        rev: session.rev,
    };
    session.percent = session.layout(&env).percent;
    let pictures = presented.get() != shown;
    presented.set(shown);
    present(ui, session, &env, pictures);
    after
}

/// Writes what the session shows into the Slint global.
fn present(ui: &AppWindow, s: &Session, env: &Env, pictures: bool) {
    let st = ui.global::<PhotoState>();
    let layout = s.layout(env);
    // How the rectangles move is set before they change.
    st.set_glide(s.glide);
    if pictures {
        let picture = if s.on_video() {
            s.poster
                .as_ref()
                .filter(|_| s.shows_poster())
                .map(|p| p.image.clone())
        } else {
            s.shown
                .as_ref()
                .map(|p| p.image.clone())
                .or_else(|| s.placeholder.clone())
        };
        st.set_has_image(picture.is_some());
        st.set_image(picture.unwrap_or_default());
        match &s.fading {
            Some(f) => {
                st.set_old_image(f.image.clone());
                st.set_has_old(true);
            }
            None => {
                st.set_has_old(false);
                st.set_old_image(slint::Image::default());
            }
        }
        match &s.detail {
            Some(d) => {
                st.set_detail(d.image.clone());
                st.set_has_detail(true);
            }
            None => {
                st.set_has_detail(false);
                st.set_detail(slint::Image::default());
            }
        }
        // The photos beside this one, for a swipe to bring in.
        match &s.neighbors[0] {
            Some(n) => {
                st.set_prev_image(n.image.clone());
                st.set_has_prev_image(true);
            }
            None => {
                st.set_has_prev_image(false);
                st.set_prev_image(slint::Image::default());
            }
        }
        match &s.neighbors[1] {
            Some(n) => {
                st.set_next_image(n.image.clone());
                st.set_has_next_image(true);
            }
            None => {
                st.set_has_next_image(false);
                st.set_next_image(slint::Image::default());
            }
        }
    }
    if let Some(r) = layout.neighbors[0] {
        st.set_prev_x(r.x);
        st.set_prev_y(r.y);
        st.set_prev_w(r.w);
        st.set_prev_h(r.h);
    }
    if let Some(r) = layout.neighbors[1] {
        st.set_next_x(r.x);
        st.set_next_y(r.y);
        st.set_next_w(r.w);
        st.set_next_h(r.h);
    }
    let (x, y) = (layout.main.x, layout.main.y);
    st.set_x(x);
    st.set_y(y);
    st.set_w(layout.main.w);
    st.set_h(layout.main.h);
    super::slideshow::present_dissolve(ui, &layout);
    st.set_pixelated(layout.pixelated);
    match layout.fade {
        Some((rect, opacity)) => {
            st.set_old_x(rect.x);
            st.set_old_y(rect.y);
            st.set_old_w(rect.w);
            st.set_old_h(rect.h);
            st.set_old_opacity(opacity);
        }
        None => st.set_old_opacity(0.0),
    }
    if let Some(r) = layout.detail {
        st.set_detail_x(r.x);
        st.set_detail_y(r.y);
        st.set_detail_w(r.w);
        st.set_detail_h(r.h);
    }
    st.set_busy(s.spinner(env.now));
    st.set_video(s.on_video());
    let failed = s.failure.is_some() && s.shown.is_none();
    st.set_failed(failed);
    if let Some(f) = s.failure.as_ref().filter(|_| failed) {
        st.set_fail_kind(match f.kind {
            FailKind::Unsupported => 0,
            FailKind::Damaged => 1,
            FailKind::Unreadable => 2,
            FailKind::TooLarge => 3,
        });
        st.set_fail_detail(f.detail.as_str().into());
    }
    let name = s.path().map(file_name).unwrap_or_default();
    if st.get_file_name() != name.as_str() {
        st.set_file_name(name.into());
    }
    st.set_position(position_text(s.index, s.len()).into());
    st.set_mode(layout.mode);
    st.set_zoom_text(format!("{}%", layout.percent).into());
    st.set_can_prev(s.index > 0);
    st.set_can_next(s.index + 1 < s.len());
    st.set_can_pan(layout.can_pan);
    st.set_animated(s.is_animated());
    let flashing = s.flash_until.is_some_and(|t| t > env.now);
    if flashing {
        st.set_flash_text(format!("{}%", layout.percent).into());
    }
    st.set_flash_visible(flashing);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photos_are_told_by_their_names() {
        assert!(is_photo(Path::new("/a/b.jpg")));
        assert!(is_photo(Path::new("/a/B.PNG")));
        assert!(is_photo(Path::new("/a/anim.gif")));
        assert!(!is_photo(Path::new("/a/clip.mp4")));
        assert!(!is_photo(Path::new("/a/notes.txt")));
        // macOS's records beside files on exFAT are not photos.
        assert!(!is_photo(Path::new("/a/._b.jpg")));
    }

    #[test]
    fn a_folder_is_read_for_its_photos_in_natural_order() {
        let dir = tempfile::tempdir().expect("dir");
        for name in [
            "img10.jpg",
            "img2.jpg",
            "img1.png",
            "clip.mp4",
            "notes.txt",
            "._img3.jpg",
        ] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        std::fs::create_dir(dir.path().join("sub.jpg")).expect("dir");
        let names: Vec<String> = photos_in(dir.path()).iter().map(|p| file_name(p)).collect();
        assert_eq!(names, ["img1.png", "img2.jpg", "img10.jpg"]);
        // A folder that cannot be read gives nothing, and no error.
        assert!(photos_in(&dir.path().join("gone")).is_empty());
    }
}
