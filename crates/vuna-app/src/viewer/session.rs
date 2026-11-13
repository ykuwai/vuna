//! What one photo tab holds: the folder's list of photos, where it is in it, the view (zoom and
//! pan), what is on screen and what it is waiting for. It talks to the engine (which pictures it
//! wants, what has been decoded) and leaves putting things in the window to `app/photo_view.rs`.

use super::geometry::{Direction, Frame, Mode, Rect, Size, View, detail_piece, texture_box};
use super::load::{FailKind, Failure, Key, Output, Stamp, Task};
use super::panel::{PanelOrder, Source};
use super::slideshow::{self, Readiness, SwitchFade};
use super::{Clock, Engine, Lane, TEXTURE_EDGE, TEXTURE_PIXELS, Wake, preload_order, step};
use crate::home::FolderSort;
use slint::Image;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The picture is shown over a spinner only after waiting this long for it (a decode that takes
/// less than this never shows one).
const SPINNER_AFTER: Duration = Duration::from_millis(220);
/// How long the old picture fades out over the new one.
pub const FADE: Duration = Duration::from_millis(160);
/// A zoom or a pan is left alone this long before a sharper piece is asked for.
const DETAIL_DELAY: Duration = Duration::from_millis(180);
/// The frame rate of the fade.
const FADE_STEP: Duration = Duration::from_millis(16);
/// The page's thumbnail is drawn as the stand-in only when it shows at least this much of the
/// photo's height (a portrait's 16:9 thumbnail is a thin band of it and would only mislead).
const PREVIEW_MIN_SHOWN: f32 = 0.6;

/// How much of the photo's height a page thumbnail of `thumb` pixels shows of a photo of `photo`
/// pixels. The thumbnail has the photo's full width (it is cut to 16:9 from the middle), so a
/// photo wider than the thumbnail is shown whole (1.0) and a taller one only as a band.
pub fn shown_height(thumb: (u32, u32), photo: (u32, u32)) -> f32 {
    if thumb.0 == 0 || thumb.1 == 0 || photo.0 == 0 || photo.1 == 0 {
        return 0.0;
    }
    let thumb_aspect = thumb.0 as f32 / thumb.1 as f32;
    let photo_aspect = photo.0 as f32 / photo.1 as f32;
    (photo_aspect / thumb_aspect).min(1.0)
}

/// The main picture on screen.
pub struct Shown {
    pub key: Key,
    pub image: Image,
    /// The texture's size in pixels.
    pub tex: (u32, u32),
    /// The whole picture's size in its own pixels.
    pub source: (u32, u32),
}

/// The picture that was on screen before a move to another one, fading out.
pub struct Fading {
    pub image: Image,
    pub source: (u32, u32),
    /// How it was laid out when it left.
    pub view: View,
    pub since: Option<Instant>,
    /// How long it takes to go.
    pub len: Duration,
    /// The slideshow's dissolve: the new picture fades in over it as it fades out (otherwise the
    /// new one is simply there and only the edges of the old one fade).
    pub cross: bool,
}

/// What a photo next to the one on screen shows while a swipe brings it in: its picture if it is
/// decoded, else the camera's thumbnail, else nothing.
pub struct Neighbor {
    pub image: Image,
    /// The whole picture's size in its own pixels.
    pub source: (u32, u32),
    /// Which picture this is, so that it is only made again when a better one is there.
    made_of: (PathBuf, NeighborQuality),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NeighborQuality {
    /// The camera's thumbnail.
    Thumbnail,
    /// A texture made for another window size.
    OtherSize,
    /// The texture for this window.
    Exact,
}

/// A sharper piece of the zoomed picture, drawn over the main one.
pub struct Detail {
    pub image: Image,
    /// Where it is in the picture, in picture pixels.
    pub piece: Rect,
}

/// An animation being played.
pub struct Play {
    pub clock: Clock,
    pub frames: Vec<slint::SharedPixelBuffer<slint::Rgba8Pixel>>,
}

/// What a video shows in the viewer's sequence: the page's picture of it, large.
pub struct Poster {
    pub image: Image,
    /// The picture's size in pixels.
    pub size: (u32, u32),
}

/// How long the page's thumbnail of a video is waited for before it is looked up again.
const POSTER_RETRY: Duration = Duration::from_millis(400);

/// Where a poster of `size` pixels goes in a viewer of `viewport` logical pixels: exactly where
/// the video's own picture will be (the whole viewer, the shape kept), so that nothing moves when
/// mpv takes over from the poster.
pub fn poster_rect(viewport: Size, size: (u32, u32)) -> Rect {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let zoom = (viewport.w / w).min(viewport.h / h);
    let (pw, ph) = (w * zoom, h * zoom);
    Rect::new((viewport.w - pw) / 2.0, (viewport.h - ph) / 2.0, pw, ph)
}

pub struct Session {
    /// The photos and videos of the folder in the order of the page they were opened from.
    pub list: Arc<Vec<PathBuf>>,
    pub index: usize,
    /// Whether the folder list has taken the order of `list` in hand, and the page's own order that
    /// it replaced (kept to give it back).
    pub panel_order: PanelOrder,
    page_list: Option<Arc<Vec<PathBuf>>>,
    /// Where an order given to `list` is remembered, once the list has been looked at (see
    /// `viewer::panel::source_of`), the named sort it is in, and whether it is in an order the user
    /// dragged it into.
    pub panel_source: Option<Source>,
    pub panel_sort: Option<FolderSort>,
    pub panel_custom: bool,
    pub direction: Direction,
    pub view: View,
    /// The mode the user chose (whole picture or fill the window): every photo of this viewer
    /// starts in it. A zoom made with the wheel or a pinch is not kept.
    pub chosen: Mode,
    pub shown: Option<Shown>,
    pub fading: Option<Fading>,
    pub detail: Option<Detail>,
    pub failure: Option<Failure>,
    pub play: Option<Play>,
    /// The camera's thumbnail (or the page's card) until the picture is there.
    pub placeholder: Option<Image>,
    /// The picture of the video on screen, when the list's item is a video.
    pub poster: Option<Poster>,
    /// When the page was last asked for the poster of the video on screen.
    poster_asked: Option<Instant>,
    /// How much of the picture's height the placeholder shows, drawn as a band across the middle
    /// of where the picture will be (1.0: all of it).
    pub placeholder_shown: f32,
    /// The photos before and after this one, as a swipe shows them (the previous one first).
    pub neighbors: [Option<Neighbor>; 2],
    /// Clicks on the left and right edges of the picture.
    pub edge_clicks: super::swipe::EdgeClicks,
    /// The picture's size, known before it is decoded.
    pub hint: Option<(u32, u32)>,
    /// The file as it is now, for the keys of the jobs.
    stamp: Option<Stamp>,
    stamps: HashMap<PathBuf, Option<Stamp>>,
    /// What the engine was last asked for, so that it is only asked again when it changes.
    last_plan: Vec<Key>,
    /// The photo a slideshow shows next, decoded ahead with the neighbours (in a shuffled show
    /// it is rarely one of them).
    ahead: Option<usize>,
    /// When the picture was asked for.
    pub since: Instant,
    /// How long the item before this one had been on screen when this one was put in front.
    /// Long when nothing came before (the viewer was just opened).
    pub rested: Duration,
    /// The last zoom, pan or resize.
    pub changed: Instant,
    /// The picture this tab last told the engine about has been let go.
    pub idle: bool,
    /// Space paused the animation.
    pub paused: bool,
    /// The place of the picture changes by gliding (wheel, keys), not by following the pointer.
    pub glide: bool,
    /// The zoom is said over the picture until then.
    pub flash_until: Option<Instant>,
    /// The zoom in percent as last laid out, for the status an assistant reads.
    pub percent: u32,
    /// The video on screen is about to show its own first frame: its poster stays down and the
    /// picture before it stays whole, so that nothing but the video itself is drawn there.
    hold_for_video: bool,
    /// Counts every change of what is on screen as a picture (not of where it is), so that the
    /// window hands textures over only when they changed.
    pub rev: u64,
}

/// What the window tells the session on each update.
pub struct Env<'a> {
    pub viewport: Size,
    pub scale: f32,
    pub now: Instant,
    /// The tab's id.
    pub owner: u32,
    pub wake: &'a Wake,
    pub engine: &'a Engine,
}

/// Where everything is drawn, in the viewer's coordinates.
#[derive(Debug, Default, PartialEq)]
pub struct Layout {
    pub main: Rect,
    pub fade: Option<(Rect, f32)>,
    pub detail: Option<Rect>,
    pub percent: u32,
    pub mode: i32,
    pub can_pan: bool,
    /// The texture is drawn at least this many times larger than its own pixels: crisp pixels
    /// are better than a blur.
    pub pixelated: bool,
    /// A slideshow's dissolve: how opaque the new picture is (the old one is drawn under it, at
    /// full strength where the new one covers it).
    pub cross: Option<f32>,
    /// Where the previous and the next photo are drawn when they are put beside this one (as
    /// this one would be laid out in the same mode, ignoring where the swipe has carried it).
    pub neighbors: [Option<Rect>; 2],
}

impl Session {
    pub fn new(list: Arc<Vec<PathBuf>>, index: usize, now: Instant) -> Self {
        let index = index.min(list.len().saturating_sub(1));
        let mut s = Session {
            list,
            index,
            panel_order: PanelOrder::Page,
            page_list: None,
            panel_source: None,
            panel_sort: None,
            panel_custom: false,
            direction: Direction::Forward,
            view: View::default(),
            chosen: Mode::Fit,
            shown: None,
            fading: None,
            detail: None,
            failure: None,
            play: None,
            placeholder: None,
            poster: None,
            poster_asked: None,
            placeholder_shown: 1.0,
            neighbors: [None, None],
            edge_clicks: Default::default(),
            hint: None,
            stamp: None,
            stamps: HashMap::new(),
            last_plan: Vec::new(),
            ahead: None,
            since: now,
            rested: Duration::from_secs(60),
            changed: now,
            idle: false,
            paused: false,
            glide: false,
            flash_until: None,
            percent: 0,
            hold_for_video: false,
            rev: 1,
        };
        s.restamp();
        s
    }

    fn bump(&mut self) {
        self.rev += 1;
    }

    pub fn path(&self) -> Option<&Path> {
        self.list.get(self.index).map(PathBuf::as_path)
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// The item on screen is a video: it is shown as a poster, and nothing of the photo viewer
    /// (zoom, copy, edit, info, slideshow) applies to it.
    pub fn on_video(&self) -> bool {
        self.path().is_some_and(super::is_video)
    }

    /// Whether the window should look for the poster of the video on screen now: there is none
    /// yet and it was not looked for a moment ago.
    pub fn wants_poster(&mut self, now: Instant) -> bool {
        if !self.on_video() || self.poster.is_some() {
            return false;
        }
        if self
            .poster_asked
            .is_some_and(|t| now.saturating_duration_since(t) < POSTER_RETRY)
        {
            return false;
        }
        self.poster_asked = Some(now);
        true
    }

    /// A video that starts at once is on screen and has no frame yet: see `hold_for_video`.
    pub fn set_hold_for_video(&mut self, on: bool) {
        if self.hold_for_video != on {
            self.hold_for_video = on;
            self.bump();
        }
    }

    /// The poster is drawn (the video is not about to cover it).
    pub fn shows_poster(&self) -> bool {
        self.on_video() && !self.hold_for_video
    }

    /// The page's picture of the video on screen. Ignored for a path that is not on screen.
    pub fn set_poster(&mut self, path: &Path, image: Image) {
        if self.path() != Some(path) {
            return;
        }
        let size = image.size();
        self.poster = Some(Poster {
            image,
            size: (size.width.max(1), size.height.max(1)),
        });
        self.bump();
    }

    /// When the window has to be looked at again to find the poster, if it is missing.
    pub fn poster_wake(&self, now: Instant) -> Option<Duration> {
        (self.on_video() && self.poster.is_none()).then(|| {
            self.poster_asked
                .map_or(POSTER_RETRY, |t| {
                    POSTER_RETRY.saturating_sub(now.saturating_duration_since(t))
                })
                .max(Duration::from_millis(16))
        })
    }

    /// The file's own stamp and the neighbours', read now.
    fn restamp(&mut self) {
        self.stamps.clear();
        let ahead = self.ahead.filter(|&a| a < self.list.len());
        for i in preload_order(self.index, self.list.len(), self.direction)
            .into_iter()
            .chain(ahead)
        {
            let p = self.list[i].clone();
            let stamp = Stamp::of(&p);
            self.stamps.insert(p, stamp);
        }
        self.stamp = self
            .path()
            .and_then(|p| self.stamps.get(p).copied().flatten());
    }

    /// The folder list changed the order of the items: `list` holds the same ones, in the new
    /// order, and the one on screen stays the one on screen (it is not asked for again).
    pub fn reorder(&mut self, list: Vec<PathBuf>, order: PanelOrder) {
        let current = self.path().map(Path::to_path_buf);
        if self.page_list.is_none() {
            self.page_list = Some(self.list.clone());
        }
        self.list = Arc::new(list);
        self.index = current
            .and_then(|c| self.list.iter().position(|p| *p == c))
            .unwrap_or_else(|| self.index.min(self.list.len().saturating_sub(1)));
        self.panel_order = order;
        self.ahead = None;
        self.last_plan.clear();
        self.restamp();
    }

    /// The order the page gave the photos, with the changes since (renames, photos gone), once
    /// the folder list has reordered them.
    pub fn page_order(&self) -> Option<&[PathBuf]> {
        self.page_list.as_ref().map(|l| l.as_slice())
    }

    /// Goes to photo `to`, which the caller made sure is in the list.
    pub fn go(&mut self, to: usize, now: Instant) {
        self.move_to(to, true, now);
    }

    /// Goes to photo `to` after a swipe, which already slid the old picture away: nothing of it
    /// stays to fade out.
    pub fn go_slid(&mut self, to: usize, now: Instant) {
        self.move_to(to, false, now);
    }

    fn move_to(&mut self, to: usize, fade: bool, now: Instant) {
        if to == self.index || to >= self.list.len() {
            return;
        }
        self.direction = if to > self.index {
            Direction::Forward
        } else {
            Direction::Backward
        };
        // The picture now leaving stays on screen until the next one has something to show. A
        // move made before that (keys pressed in quick succession) keeps the last picture that
        // was really seen, whole, instead of going black in between.
        let leaving = self.shown.take().filter(|_| fade).map(|s| Fading {
            image: s.image,
            source: s.source,
            view: self.view,
            since: None,
            len: FADE,
            cross: false,
        });
        self.fading = leaving.or_else(|| {
            self.fading.take().filter(|_| fade).map(|f| Fading {
                since: None,
                len: FADE,
                cross: false,
                ..f
            })
        });
        self.index = to;
        self.start_over(now);
    }

    /// A move to photo `to` made by hand (a key, a click on an edge or in the list): the picture
    /// on screen dissolves into it as the setting says, or is replaced at once.
    pub fn go_by_hand(&mut self, to: usize, now: Instant, fade: SwitchFade) {
        match fade.length() {
            Some(len) => self.go_cross(to, now, len),
            None => self.move_to(to, false, now),
        }
    }

    /// The slideshow's move to photo `to`: the picture on screen dissolves into it over `len`.
    pub fn go_cross(&mut self, to: usize, now: Instant, len: Duration) {
        self.go(to, now);
        if let Some(f) = &mut self.fading {
            f.len = len;
            f.cross = true;
        }
    }

    /// A slideshow's dissolve is under way.
    pub fn cross_fading(&self) -> bool {
        self.fading
            .as_ref()
            .is_some_and(|f| f.cross && f.since.is_some())
    }

    /// The slideshow will show photo `i` next: it is decoded ahead with the neighbours.
    pub fn set_ahead(&mut self, i: Option<usize>) {
        let i = i.filter(|&i| i < self.list.len() && i != self.index);
        if i == self.ahead {
            return;
        }
        self.ahead = i;
        if let Some(p) = i.map(|i| self.list[i].clone())
            && !self.stamps.contains_key(&p)
        {
            let stamp = Stamp::of(&p);
            self.stamps.insert(p, stamp);
        }
    }

    /// Whether photo `i` could be shown now: decoded for the window as it is (the very texture
    /// the viewer would ask for), still being decoded, or not to be shown at all.
    pub fn readiness(&self, i: usize, env: &Env) -> Readiness {
        let Some(path) = self.list.get(i) else {
            return Readiness::Unusable;
        };
        if super::is_video(path) {
            // Nothing is decoded ahead for a video: it is there, or its drive is out.
            return if Stamp::of(path).is_some() {
                Readiness::Ready { animation: None }
            } else {
                Readiness::Unusable
            };
        }
        // A photo the session has not looked at yet is looked at now: it may well be decoded
        // already (the engine keeps what it made for any tab), and then nothing would wake the
        // show if it were taken for one still to come.
        let stamp = match self.stamps.get(path) {
            Some(stamp) => *stamp,
            None => Stamp::of(path),
        };
        let Some(stamp) = stamp else {
            // Not there: gone, or its drive is out.
            return Readiness::Unusable;
        };
        let (w, h) = Self::tex_box(env);
        let key = Key {
            path: path.clone(),
            stamp,
            task: Task::View { w, h },
        };
        match env.engine.get(&key).as_deref() {
            None => Readiness::Pending,
            Some(Output::Still(_)) => Readiness::Ready { animation: None },
            Some(Output::Anim(anim)) => Readiness::Ready {
                animation: Some(Clock::cycle_of(&anim.delays)),
            },
            Some(Output::Failed(_) | Output::Hint { .. } | Output::Detail { .. }) => {
                Readiness::Unusable
            }
        }
    }

    /// How long one play through of the animation on screen takes.
    pub fn animation_length(&self) -> Option<Duration> {
        self.play.as_ref().map(|p| p.clock.cycle())
    }

    /// What a photo that was just put in front starts with: its own view, no old picture state.
    fn start_over(&mut self, now: Instant) {
        self.view = View::default();
        self.view.set_mode(self.chosen);
        self.glide = false;
        self.flash_until = None;
        self.detail = None;
        self.bump();
        self.failure = None;
        self.play = None;
        self.paused = false;
        self.placeholder = None;
        self.poster = None;
        self.poster_asked = None;
        self.hold_for_video = false;
        self.placeholder_shown = 1.0;
        self.hint = None;
        self.rested = now.saturating_duration_since(self.since);
        self.since = now;
        self.changed = now;
        self.restamp();
    }

    /// The file at `old` has a new name: the list, and the stamps it keeps, follow it.
    pub fn renamed(&mut self, old: &Path, new: &Path) {
        if !self.list.iter().any(|p| p == old) {
            return;
        }
        for p in Arc::make_mut(&mut self.list)
            .iter_mut()
            .filter(|p| *p == old)
        {
            *p = new.to_path_buf();
        }
        if let Some(stamp) = self.stamps.remove(old) {
            self.stamps.insert(new.to_path_buf(), stamp);
        }
        if let Some(page) = self.page_list.as_mut() {
            for p in Arc::make_mut(page).iter_mut().filter(|p| *p == old) {
                *p = new.to_path_buf();
            }
        }
    }

    /// The file at `path` is gone (the trash took it). When it was the one on screen, the next
    /// photo takes its place, or the last one steps back. Returns whether the list is empty now.
    pub fn forget(&mut self, path: &Path, now: Instant) -> bool {
        let Some(at) = self.list.iter().position(|p| p == path) else {
            return self.list.is_empty();
        };
        Arc::make_mut(&mut self.list).remove(at);
        if let Some(page) = self.page_list.as_mut() {
            Arc::make_mut(page).retain(|p| p != path);
        }
        if self.list.is_empty() {
            return true;
        }
        if at < self.index {
            self.index -= 1;
            self.restamp();
        } else if at == self.index {
            self.direction = if self.index >= self.list.len() {
                Direction::Backward
            } else {
                Direction::Forward
            };
            self.index = self.index.min(self.list.len() - 1);
            self.shown = None;
            self.fading = None;
            self.start_over(now);
        } else {
            self.restamp();
        }
        false
    }

    /// Shows `path`, put right after the photo on screen when the list does not have it yet (a
    /// copy the editor just saved). Returns whether the photo on screen changed.
    pub fn adopt(&mut self, path: &Path, now: Instant) -> bool {
        let at = match self.list.iter().position(|p| p == path) {
            Some(i) => i,
            None => {
                let i = (self.index + 1).min(self.list.len());
                Arc::make_mut(&mut self.list).insert(i, path.to_path_buf());
                i
            }
        };
        if at == self.index {
            return false;
        }
        self.go(at, now);
        true
    }

    /// The file on screen changed on disk (the editor replaced it): it is read again.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn reload(&mut self, now: Instant) {
        self.start_over(now);
    }

    /// Goes `delta` places on (or back), stopping at the ends, changing as `fade` says. Returns
    /// whether it moved.
    pub fn go_by(&mut self, delta: isize, now: Instant, fade: SwitchFade) -> bool {
        match step(self.index, self.list.len(), delta) {
            Some(to) => {
                self.go_by_hand(to, now, fade);
                true
            }
            None => false,
        }
    }

    /// The thumbnail the page already holds for this photo, to show at once while it is decoded.
    /// `photo` is the photo's size as the page knows it, upright. Left out when it would show too
    /// little of the photo to stand in for it.
    pub fn set_preview(&mut self, thumb: Image, photo: (u32, u32)) {
        let size = thumb.size();
        let shown = shown_height((size.width, size.height), photo);
        if shown < PREVIEW_MIN_SHOWN || self.shown.is_some() {
            return;
        }
        self.hint = Some(photo);
        self.placeholder = Some(thumb);
        self.placeholder_shown = shown;
        self.bump();
    }

    /// The size of what is being looked at, as far as it is known.
    pub fn display_size(&self) -> Option<(u32, u32)> {
        self.shown.as_ref().map(|s| s.source).or(self.hint)
    }

    pub fn frame(&self, env: &Env) -> Option<Frame> {
        // A poster is not zoomed or moved.
        if self.on_video() {
            return None;
        }
        let (w, h) = self.display_size()?;
        (w > 0 && h > 0).then(|| Frame {
            image: Size::of(w, h),
            viewport: env.viewport,
            scale: env.scale,
        })
    }

    fn touch(&mut self, now: Instant) {
        self.changed = now;
    }

    pub fn zoom_at(&mut self, env: &Env, factor: f32, anchor: (f32, f32)) {
        if let Some(f) = self.frame(env) {
            self.view.zoom_at(&f, factor, anchor);
            self.touch(env.now);
        }
    }

    pub fn zoom_center(&mut self, env: &Env, factor: f32) {
        let anchor = (env.viewport.w / 2.0, env.viewport.h / 2.0);
        self.zoom_at(env, factor, anchor);
    }

    pub fn pan_by(&mut self, env: &Env, dx: f32, dy: f32) {
        if let Some(f) = self.frame(env) {
            self.view.pan_by(&f, dx, dy);
            self.touch(env.now);
        }
    }

    /// A double click: fit and fill take turns, and the one reached is the one kept.
    pub fn toggle_fill(&mut self, now: Instant) {
        if self.on_video() {
            return;
        }
        self.view.toggle_fill();
        self.chosen = self.view.mode;
        self.touch(now);
    }

    /// A double click on the picture at `anchor`: zooms in about that point, for this photo only
    /// (like the wheel), or goes back to the whole picture, which is then the mode chosen.
    pub fn double_click_at(&mut self, env: &Env, anchor: (f32, f32)) {
        if self.on_video() {
            return;
        }
        let Some(f) = self.frame(env) else {
            self.toggle_fill(env.now);
            return;
        };
        if self.view.mode != Mode::Fit {
            self.chosen = Mode::Fit;
        }
        self.view.double_click_at(&f, anchor);
        self.touch(env.now);
    }

    /// The bar's buttons and keys. Only fit and fill are modes to choose.
    pub fn set_mode(&mut self, mode: Mode, now: Instant) {
        if self.on_video() {
            return;
        }
        self.view.set_mode(mode);
        self.chosen = mode;
        self.touch(now);
    }

    /// The texture box for a viewer of this size.
    fn tex_box(env: &Env) -> (u32, u32) {
        texture_box(env.viewport, env.scale, TEXTURE_EDGE, TEXTURE_PIXELS)
    }

    /// Takes what the engine has finished, asks it for what is missing, and works the clock of an
    /// animation. Returns when to look again, if something is going on.
    pub fn update(&mut self, env: &Env) -> Option<Duration> {
        self.idle = false;
        let path = self.path().map(Path::to_path_buf)?;
        if super::is_video(&path) {
            return self.update_poster(env);
        }
        let Some(stamp) = self.stamp else {
            // The file is not there (it was deleted or its volume is out).
            if self.failure.is_none() {
                self.failure = Some(Failure {
                    kind: FailKind::Unreadable,
                    detail: "the file cannot be read".into(),
                });
            }
            self.plan_and_want(env, None);
            return None;
        };
        let tex_box = Self::tex_box(env);
        let view_key = Key {
            path: path.clone(),
            stamp,
            task: Task::View {
                w: tex_box.0,
                h: tex_box.1,
            },
        };
        self.take_hint(env, &path, stamp);
        self.take_view(env, &path, stamp, &view_key);
        // The whole picture needs no sharper piece.
        if self.view.mode == Mode::Fit && self.detail.take().is_some() {
            self.bump();
        }
        // A photo that cannot be shown does not sit over the one before it.
        if self.failure.is_some() && self.fading.take().is_some() {
            self.bump();
        }
        self.take_detail(env, &path, stamp);
        let detail_piece = self.detail_wanted(env);
        self.plan_and_want(env, detail_piece);
        self.refresh_neighbors(env);
        self.next_wake(env)
    }

    /// A video is on screen: nothing is decoded for it (its neighbours still are), and the photo
    /// that was on screen fades out as soon as the poster is up.
    fn update_poster(&mut self, env: &Env) -> Option<Duration> {
        self.failure = None;
        if (self.poster.is_some() || self.fading.is_some()) && !self.hold_for_video {
            self.start_fade(env.now);
        }
        self.plan_and_want(env, None);
        self.next_wake(env).or_else(|| self.poster_wake(env.now))
    }

    /// What photo `delta` places away shows beside this one, as far as it is there: the picture
    /// made for this window, one made for another size, or the camera's thumbnail.
    fn neighbor_found(
        &self,
        env: &Env,
        delta: isize,
    ) -> Option<((PathBuf, NeighborQuality), Arc<Output>)> {
        let to = step(self.index, self.list.len(), delta)?;
        let path = self.list.get(to)?;
        let stamp = self.stamps.get(path).copied().flatten()?;
        let (w, h) = Self::tex_box(env);
        let key = Key {
            path: path.clone(),
            stamp,
            task: Task::View { w, h },
        };
        let drawable = |out: &Output| matches!(out, Output::Still(_) | Output::Anim(_));
        if let Some(out) = env.engine.get(&key).filter(|o| drawable(o)) {
            return Some(((path.clone(), NeighborQuality::Exact), out));
        }
        if let Some((_, out)) = env
            .engine
            .any_view(path, stamp)
            .filter(|(_, o)| drawable(o))
        {
            return Some(((path.clone(), NeighborQuality::OtherSize), out));
        }
        let hint = Key {
            task: Task::Hint,
            ..key
        };
        env.engine
            .get(&hint)
            .filter(|o| matches!(&**o, Output::Hint { pic: Some(_), .. }))
            .map(|out| ((path.clone(), NeighborQuality::Thumbnail), out))
    }

    /// Takes the neighbours' pictures from what the engine holds (it decodes them ahead), so that a
    /// swipe has something to bring in. Only changes them when a better picture came.
    fn refresh_neighbors(&mut self, env: &Env) {
        let mut changed = false;
        for (slot, delta) in [(0, -1isize), (1, 1)] {
            let found = self.neighbor_found(env, delta);
            let same = match (&self.neighbors[slot], &found) {
                (None, None) => true,
                (Some(n), Some((made_of, _))) => n.made_of == *made_of,
                _ => false,
            };
            if same {
                continue;
            }
            changed = true;
            self.neighbors[slot] = found.and_then(|(made_of, out)| {
                let (image, source) = match &*out {
                    Output::Still(pic) => (Image::from_rgba8(pic.buf.clone()), pic.source),
                    Output::Anim(anim) => {
                        (Image::from_rgba8(anim.frames.first()?.clone()), anim.source)
                    }
                    Output::Hint {
                        source,
                        pic: Some(pic),
                    } => (
                        Image::from_rgba8(pic.buf.clone()),
                        Some(*source)
                            .filter(|s| s.0 > 0 && s.1 > 0)
                            .unwrap_or_else(|| pic.size()),
                    ),
                    _ => return None,
                };
                Some(Neighbor {
                    image,
                    source,
                    made_of,
                })
            });
        }
        if changed {
            self.bump();
        }
    }

    /// The file's volume is out: nothing is asked for, and the viewer says so.
    pub fn volume_out(&mut self, env: &Env) -> Option<Duration> {
        env.engine.release(env.owner);
        self.last_plan.clear();
        if self.failure.is_none() {
            self.failure = Some(Failure {
                kind: FailKind::Unreadable,
                detail: "the drive is not connected".into(),
            });
        }
        None
    }

    fn take_hint(&mut self, env: &Env, path: &Path, stamp: Stamp) {
        if self.hint.is_some() && self.placeholder.is_some() {
            return;
        }
        let key = Key {
            path: path.to_path_buf(),
            stamp,
            task: Task::Hint,
        };
        if let Some(out) = env.engine.get(&key)
            && let Output::Hint { source, pic } = &*out
        {
            self.hint = Some(*source).filter(|s| s.0 > 0 && s.1 > 0);
            if self.shown.is_none()
                && self.placeholder.is_none()
                && let Some(pic) = pic
            {
                self.placeholder = Some(Image::from_rgba8(pic.buf.clone()));
                self.placeholder_shown = 1.0;
                self.start_fade(env.now);
                self.bump();
            }
        }
    }

    fn take_view(&mut self, env: &Env, path: &Path, stamp: Stamp, key: &Key) {
        let exact = env.engine.get(key);
        let found = match exact {
            Some(out) => Some((key.clone(), out)),
            // A texture made for another window size: shown until the right one is there.
            None => env.engine.any_view(path, stamp),
        };
        let Some((found_key, out)) = found else {
            return;
        };
        match &*out {
            Output::Failed(f) => {
                // Only the failure of the texture asked for counts (another size may fail
                // for lack of memory and the one in hand is fine).
                if found_key == *key && self.shown.is_none() {
                    self.failure = Some(f.clone());
                }
            }
            Output::Still(pic) => {
                if self.shown.as_ref().is_some_and(|s| s.key == found_key) {
                    return;
                }
                self.failure = None;
                self.play = None;
                self.install(
                    found_key,
                    Image::from_rgba8(pic.buf.clone()),
                    pic.size(),
                    pic.source,
                    env.now,
                );
            }
            Output::Anim(anim) => {
                if self.shown.as_ref().is_some_and(|s| s.key == found_key) {
                    return;
                }
                self.failure = None;
                let first = anim.frames.first().cloned();
                let Some(first) = first else { return };
                let clock = Clock::new(anim.delays.clone(), env.now);
                let mut play = Play {
                    clock,
                    frames: anim.frames.clone(),
                };
                if self.paused {
                    play.clock.pause(env.now);
                }
                self.play = Some(play);
                self.install(
                    found_key,
                    Image::from_rgba8(first),
                    anim.size(),
                    anim.source,
                    env.now,
                );
            }
            Output::Hint { .. } | Output::Detail { .. } => {}
        }
    }

    /// The old picture starts to fade out: there is something of the new one to show.
    fn start_fade(&mut self, now: Instant) {
        if let Some(fading) = &mut self.fading
            && fading.since.is_none()
        {
            fading.since = Some(now);
        }
    }

    fn install(
        &mut self,
        key: Key,
        image: Image,
        tex: (u32, u32),
        source: (u32, u32),
        now: Instant,
    ) {
        self.hint = Some(source);
        self.placeholder = None;
        self.placeholder_shown = 1.0;
        self.start_fade(now);
        // Another size of the same picture is not a change of picture: no fade.
        if self.shown.as_ref().is_some_and(|s| s.key.path == key.path) {
            self.fading = None;
        }
        self.detail = None;
        tracing::debug!(
            "photo {} on screen {} ms after it was asked for ({}x{} texture of {}x{})",
            key.path.display(),
            now.saturating_duration_since(self.since).as_millis(),
            tex.0,
            tex.1,
            source.0,
            source.1
        );
        self.shown = Some(Shown {
            key,
            image,
            tex,
            source,
        });
        self.bump();
    }

    fn take_detail(&mut self, env: &Env, path: &Path, stamp: Stamp) {
        let Some(shown) = &self.shown else { return };
        if shown.key.path != path {
            return;
        }
        let Some(frame) = self.frame(env) else { return };
        let seen = self.view.visible(&frame);
        // The piece the plan asks for now, if it is made.
        let Some(piece) = self.detail_wanted(env) else {
            return;
        };
        let key = detail_key(path, stamp, &piece);
        let Some(out) = env.engine.get(&key) else {
            return;
        };
        if let Output::Detail { pic, piece: at } = &*out
            && self
                .detail
                .as_ref()
                .is_none_or(|d| !d.piece.contains(&seen))
        {
            self.detail = Some(Detail {
                image: Image::from_rgba8(pic.buf.clone()),
                piece: Rect::new(at.0 as f32, at.1 as f32, at.2 as f32, at.3 as f32),
            });
            self.bump();
        }
    }

    /// The piece of the picture to ask for, when the view is zoomed past what the texture has and
    /// has been left alone for a moment, and the piece in hand does not already cover it.
    fn detail_wanted(&self, env: &Env) -> Option<Rect> {
        let shown = self.shown.as_ref()?;
        if self.play.is_some() || self.failure.is_some() {
            return None;
        }
        let frame = self.frame(env)?;
        let piece = detail_piece(&self.view, &frame, shown.tex)?;
        let seen = self.view.visible(&frame);
        if self
            .detail
            .as_ref()
            .is_some_and(|d| d.piece.contains(&seen))
        {
            return None;
        }
        (env.now.saturating_duration_since(self.changed) >= DETAIL_DELAY).then_some(piece)
    }

    fn plan_and_want(&mut self, env: &Env, detail: Option<Rect>) {
        let tex_box = Self::tex_box(env);
        let stamps = &self.stamps;
        let mut plan = plan(
            &self.list,
            self.index,
            self.direction,
            &|p| stamps.get(p).copied().flatten(),
            tex_box,
            detail,
        );
        if let Some(path) = self.ahead.and_then(|i| self.list.get(i))
            && let Some(stamp) = stamps.get(path).copied().flatten()
        {
            let key = Key {
                path: path.clone(),
                stamp,
                task: Task::View {
                    w: tex_box.0,
                    h: tex_box.1,
                },
            };
            if !plan.iter().any(|(k, _)| *k == key) {
                // Right after the photo on screen: it is the one wanted next.
                let current = self.list.get(self.index);
                let at = plan
                    .iter()
                    .position(|(k, _)| Some(&k.path) != current)
                    .unwrap_or(plan.len());
                plan.insert(at, (key, Lane::Main));
            }
        }
        let keys: Vec<Key> = plan.iter().map(|(k, _)| k.clone()).collect();
        if keys != self.last_plan {
            env.engine.want(env.owner, env.wake, &plan);
            self.last_plan = keys;
        }
    }

    /// When the window has to be looked at again without anything happening to it.
    fn next_wake(&self, env: &Env) -> Option<Duration> {
        let mut wake: Option<Duration> = None;
        let mut soon = |d: Duration| wake = Some(wake.map_or(d, |w| w.min(d)));
        if let Some(play) = &self.play
            && let Some(due) = play.clock.next_due()
        {
            soon(due.saturating_duration_since(env.now));
        }
        if self.fading.as_ref().is_some_and(|f| f.since.is_some()) {
            soon(FADE_STEP);
        }
        if self.shown.is_none() && self.failure.is_none() && !self.on_video() {
            let waited = env.now.saturating_duration_since(self.since);
            if waited < SPINNER_AFTER {
                soon(SPINNER_AFTER - waited);
            }
        }
        if let Some(until) = self.flash_until {
            let left = until.saturating_duration_since(env.now);
            if !left.is_zero() {
                soon(left);
            }
        }
        if self.shown.is_some() {
            let quiet = env.now.saturating_duration_since(self.changed);
            if quiet < DETAIL_DELAY && self.view.mode != Mode::Fit {
                soon(DETAIL_DELAY - quiet);
            }
        }
        wake
    }

    /// Moves an animation on. Returns whether the picture on screen changed.
    pub fn tick_animation(&mut self, now: Instant) -> bool {
        let Some(play) = &mut self.play else {
            return false;
        };
        if !play.clock.poll(now) {
            return false;
        }
        let at = play.clock.index();
        if let (Some(frame), Some(shown)) = (play.frames.get(at), &mut self.shown) {
            shown.image = Image::from_rgba8(frame.clone());
            self.rev += 1;
            return true;
        }
        false
    }

    /// Pauses or plays the animation. Returns whether there was one.
    pub fn toggle_pause(&mut self, now: Instant) -> bool {
        let Some(play) = &mut self.play else {
            return false;
        };
        self.paused = !self.paused;
        if self.paused {
            play.clock.pause(now);
        } else {
            play.clock.resume(now);
        }
        true
    }

    pub fn is_animated(&self) -> bool {
        self.play.is_some()
    }

    /// Whether the spinner shows: nothing to look at yet and it has taken a moment.
    pub fn spinner(&self, now: Instant) -> bool {
        self.shown.is_none()
            && !self.on_video()
            && self.failure.is_none()
            && now.saturating_duration_since(self.since) >= SPINNER_AFTER
    }

    /// Where everything is drawn now.
    pub fn layout(&self, env: &Env) -> Layout {
        let fade = self.fade_layout(env);
        let mut out = Layout {
            fade,
            cross: fade
                .filter(|_| self.fading.as_ref().is_some_and(|f| f.cross))
                .map(|(_, old)| 1.0 - old),
            ..Layout::default()
        };
        for (slot, n) in self.neighbors.iter().enumerate() {
            out.neighbors[slot] = n.as_ref().map(|n| {
                let beside = Frame {
                    image: Size::of(n.source.0, n.source.1),
                    viewport: env.viewport,
                    scale: env.scale,
                };
                let mut view = View::default();
                view.set_mode(self.chosen);
                view.placement(&beside)
            });
        }
        if self.on_video() {
            // The poster is where the video's picture will be.
            let size = self.poster.as_ref().map_or((640, 360), |p| p.size);
            out.main = poster_rect(env.viewport, size);
            return out;
        }
        let Some((w, h)) = self.display_size() else {
            return out;
        };
        let frame = Frame {
            image: Size::of(w, h),
            viewport: env.viewport,
            scale: env.scale,
        };
        out.main = self.view.placement(&frame);
        out.percent = self.view.percent(&frame);
        out.mode = self.view.mode.code();
        out.can_pan = self.view.can_pan(&frame);
        if let Some(shown) = &self.shown {
            // The texture is pulled larger than its own pixels by this much on screen. Sharp
            // pixels only for the user's own zoom into the picture's real pixels: a picture
            // enlarged by fit, fill or full screen, or a texture smaller than the picture (a
            // stand-in while the full one is decoded), is drawn smooth, not blocky.
            let drawn = out.main.w * env.scale;
            out.pixelated = self.view.mode == Mode::Custom
                && shown.tex == shown.source
                && shown.tex.0 > 0
                && drawn / shown.tex.0 as f32 >= 4.0;
        }
        if let Some(d) = &self.detail {
            let z = self.view.effective_zoom(&frame);
            out.detail = Some(Rect::new(
                out.main.x + d.piece.x * z,
                out.main.y + d.piece.y * z,
                d.piece.w * z,
                d.piece.h * z,
            ));
        }
        // Only a stand-in is on screen: the band of the picture it shows.
        if self.shown.is_none() && self.placeholder.is_some() && self.placeholder_shown < 1.0 {
            let band = out.main.h * self.placeholder_shown;
            out.main.y += (out.main.h - band) / 2.0;
            out.main.h = band;
        }
        out
    }

    /// Where the photo that was on screen before a move is drawn, and how opaque. It stays whole
    /// (even before the size of the new one is known) until something of the new one is there,
    /// then fades out.
    fn fade_layout(&self, env: &Env) -> Option<(Rect, f32)> {
        let fading = self.fading.as_ref()?;
        let opacity = match fading.since {
            None => 1.0,
            Some(since) => {
                let t = env.now.saturating_duration_since(since).as_secs_f32()
                    / fading.len.as_secs_f32().max(f32::EPSILON);
                if t >= 1.0 {
                    return None;
                }
                if fading.cross {
                    1.0 - slideshow::ease(t)
                } else {
                    1.0 - t
                }
            }
        };
        let old = Frame {
            image: Size::of(fading.source.0, fading.source.1),
            viewport: env.viewport,
            scale: env.scale,
        };
        Some((fading.view.placement(&old), opacity))
    }

    /// Clears a fade that is over.
    pub fn end_fade(&mut self, now: Instant) {
        if self
            .fading
            .as_ref()
            .and_then(|f| Some((f.since?, f.len)))
            .is_some_and(|(s, len)| now.saturating_duration_since(s) >= len)
        {
            self.fading = None;
            self.bump();
        }
    }

    /// The tab is not in front: what it holds on screen is let go (the cache keeps the pixels
    /// for a while, and the texture is made again from them when the tab comes back), and the
    /// engine is told it wants nothing.
    pub fn let_go(&mut self, engine: &Engine, owner: u32) {
        if self.idle {
            return;
        }
        self.idle = true;
        engine.release(owner);
        self.last_plan.clear();
        self.shown = None;
        self.fading = None;
        self.detail = None;
        self.placeholder = None;
        self.poster = None;
        self.poster_asked = None;
        self.play = None;
        self.neighbors = [None, None];
        self.bump();
    }
}

fn detail_key(path: &Path, stamp: Stamp, piece: &Rect) -> Key {
    Key {
        path: path.to_path_buf(),
        stamp,
        task: Task::Detail {
            x: piece.x.max(0.0) as u32,
            y: piece.y.max(0.0) as u32,
            w: piece.w.max(1.0) as u32,
            h: piece.h.max(1.0) as u32,
        },
    }
}

/// The jobs a window wants: the picture's size and the camera's thumbnail, the picture fitted to
/// `tex_box`, a piece of it at full resolution when `detail` says so, then the neighbours' thumbnails
/// and pictures in the order of `preload_order`. A file that is not there (no stamp) is left out.
pub fn plan(
    list: &[PathBuf],
    index: usize,
    direction: Direction,
    stamp_of: &dyn Fn(&Path) -> Option<Stamp>,
    tex_box: (u32, u32),
    detail: Option<Rect>,
) -> Vec<(Key, Lane)> {
    let mut out = Vec::new();
    let view_key = |path: &Path, stamp: Stamp| Key {
        path: path.to_path_buf(),
        stamp,
        task: Task::View {
            w: tex_box.0,
            h: tex_box.1,
        },
    };
    for (n, i) in preload_order(index, list.len(), direction)
        .into_iter()
        .enumerate()
    {
        let path = &list[i];
        // A video is shown as a poster: nothing is decoded for it.
        if super::is_video(path) {
            continue;
        }
        let Some(stamp) = stamp_of(path) else {
            continue;
        };
        if n == 0 {
            out.push((
                Key {
                    path: path.clone(),
                    stamp,
                    task: Task::Hint,
                },
                Lane::Quick,
            ));
            out.push((view_key(path, stamp), Lane::Main));
            if let Some(piece) = &detail {
                out.push((detail_key(path, stamp, piece), Lane::Main));
            }
        } else {
            // The neighbour's thumbnail comes quickly, to stand in for it in a swipe.
            out.push((
                Key {
                    path: path.clone(),
                    stamp,
                    task: Task::Hint,
                },
                Lane::Quick,
            ));
            out.push((view_key(path, stamp), Lane::Main));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(n: usize) -> Vec<PathBuf> {
        (0..n)
            .map(|i| PathBuf::from(format!("/p/{i:03}.jpg")))
            .collect()
    }

    fn stamp(_: &Path) -> Option<Stamp> {
        Some(Stamp {
            size: 1,
            mtime_ns: 1,
        })
    }

    fn names(plan: &[(Key, Lane)]) -> Vec<String> {
        plan.iter()
            .map(|(k, _)| {
                let name = k.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                match k.task {
                    Task::Hint => format!("{name} hint"),
                    Task::View { .. } => format!("{name} view"),
                    Task::Detail { .. } => format!("{name} detail"),
                }
            })
            .collect()
    }

    #[test]
    fn the_plan_is_the_picture_then_one_neighbour_each_way() {
        let l = list(10);
        let p = plan(&l, 5, Direction::Forward, &stamp, (1000, 800), None);
        assert_eq!(
            names(&p),
            [
                "005.jpg hint",
                "005.jpg view",
                "006.jpg hint",
                "006.jpg view",
                "004.jpg hint",
                "004.jpg view"
            ]
        );
        // The camera thumbnails are quick, the pictures are not.
        for (key, lane) in &p {
            let quick = matches!(key.task, Task::Hint);
            assert_eq!(*lane == Lane::Quick, quick, "{key:?}");
        }
        let back = plan(&l, 5, Direction::Backward, &stamp, (1000, 800), None);
        assert_eq!(
            names(&back),
            [
                "005.jpg hint",
                "005.jpg view",
                "004.jpg hint",
                "004.jpg view",
                "006.jpg hint",
                "006.jpg view"
            ]
        );
    }

    #[test]
    fn a_detail_piece_comes_right_after_the_picture_it_belongs_to() {
        let l = list(10);
        let piece = Rect::new(10.0, 20.0, 300.0, 200.0);
        let p = plan(&l, 0, Direction::Forward, &stamp, (1000, 800), Some(piece));
        assert_eq!(
            names(&p),
            [
                "000.jpg hint",
                "000.jpg view",
                "000.jpg detail",
                "001.jpg hint",
                "001.jpg view"
            ]
        );
        assert!(matches!(
            p[2].0.task,
            Task::Detail {
                x: 10,
                y: 20,
                w: 300,
                h: 200
            }
        ));
    }

    #[test]
    fn a_missing_file_is_not_asked_for() {
        let l = list(5);
        let only_current = |p: &Path| stamp(p).filter(|_| p.ends_with("002.jpg"));
        let p = plan(&l, 2, Direction::Forward, &only_current, (100, 100), None);
        assert!(
            names(&p).iter().all(|n| n.starts_with("002")),
            "{:?}",
            names(&p)
        );
        assert!(plan(&[], 0, Direction::Forward, &stamp, (100, 100), None).is_empty());
    }

    #[test]
    fn the_texture_box_is_part_of_the_key() {
        let l = list(3);
        let a = plan(&l, 1, Direction::Forward, &stamp, (1000, 800), None);
        let b = plan(&l, 1, Direction::Forward, &stamp, (2000, 1600), None);
        assert_ne!(a[1].0, b[1].0, "a resized window needs another texture");
        assert_eq!(a[0].0, b[0].0, "the hint does not depend on the size");
    }

    #[test]
    fn a_changed_file_is_another_job() {
        let l = list(3);
        let old = |_: &Path| {
            Some(Stamp {
                size: 1,
                mtime_ns: 1,
            })
        };
        let new = |_: &Path| {
            Some(Stamp {
                size: 1,
                mtime_ns: 2,
            })
        };
        let a = plan(&l, 0, Direction::Forward, &old, (10, 10), None);
        let b = plan(&l, 0, Direction::Forward, &new, (10, 10), None);
        assert_ne!(a[1].0, b[1].0);
    }

    fn session(n: usize, at: usize) -> Session {
        // The files are not there: stamps are None, which is fine for moving about.
        Session::new(Arc::new(list(n)), at, Instant::now())
    }

    #[test]
    fn a_new_order_keeps_the_photo_on_screen_and_the_page_order_for_later() {
        use crate::viewer::panel::PanelOrder;
        let now = Instant::now();
        let mut s = session(5, 1);
        let shown = s.path().unwrap().to_path_buf();
        let mut backwards = list(5);
        backwards.reverse();
        s.reorder(backwards.clone(), PanelOrder::Arranged);
        assert_eq!(s.path(), Some(shown.as_path()));
        assert_eq!(s.index, 3);
        assert_eq!(*s.list, backwards);
        assert_eq!(s.panel_order, PanelOrder::Arranged);
        // Next and previous follow the new order.
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.path(), Some(Path::new("/p/000.jpg")));
        // The page's order is what the viewer was opened with, and follows a rename.
        assert_eq!(s.page_order().unwrap(), list(5).as_slice());
        s.renamed(Path::new("/p/002.jpg"), Path::new("/p/two.jpg"));
        assert_eq!(s.page_order().unwrap()[2], PathBuf::from("/p/two.jpg"));
        // A second reorder does not take the reordered list for the page's.
        s.reorder(list(5), PanelOrder::Page);
        assert_eq!(s.page_order().unwrap()[0], PathBuf::from("/p/000.jpg"));
    }

    /// A row dragged in the panel: the item on screen stays, next and previous follow the new
    /// order, and a copy the editor saves lands right after the item on screen without undoing it.
    #[test]
    fn a_dragged_order_is_what_next_previous_and_a_new_copy_follow() {
        use crate::viewer::panel::{PanelOrder, dragged};
        let now = Instant::now();
        let mut s = session(5, 2);
        // 000 001 002 003 004: the first one is dropped after the one on screen.
        let moved = dragged(&s.list, 0, 3).unwrap();
        s.reorder(moved, PanelOrder::Arranged);
        s.panel_custom = true;
        let order: Vec<_> = s.list.iter().map(|p| p.display().to_string()).collect();
        assert_eq!(
            order,
            [
                "/p/001.jpg",
                "/p/002.jpg",
                "/p/003.jpg",
                "/p/000.jpg",
                "/p/004.jpg"
            ]
        );
        assert_eq!(s.path(), Some(Path::new("/p/002.jpg")));
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.path(), Some(Path::new("/p/003.jpg")));
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.path(), Some(Path::new("/p/000.jpg")));
        assert!(s.go_by(-3, now, SwitchFade::default()));
        assert_eq!(s.path(), Some(Path::new("/p/001.jpg")));
        // A copy that was not in the list goes right after the item on screen, in the dragged
        // order, which stays as it is.
        assert!(s.adopt(Path::new("/p/001-copy.jpg"), now));
        assert_eq!(s.index, 1);
        assert_eq!(s.list[1], PathBuf::from("/p/001-copy.jpg"));
        assert_eq!(s.list[0], PathBuf::from("/p/001.jpg"));
        assert_eq!(s.list[3], PathBuf::from("/p/003.jpg"));
        assert_eq!(s.panel_order, PanelOrder::Arranged);
        assert!(s.panel_custom);
    }

    #[test]
    fn going_on_stops_at_the_ends() {
        let now = Instant::now();
        let mut s = session(3, 0);
        assert!(!s.go_by(-1, now, SwitchFade::default()));
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.index, 1);
        assert_eq!(s.direction, Direction::Forward);
        assert!(s.go_by(100, now, SwitchFade::default()));
        assert_eq!(s.index, 2);
        assert!(!s.go_by(1, now, SwitchFade::default()));
        assert!(s.go_by(-1, now, SwitchFade::default()));
        assert_eq!(s.direction, Direction::Backward);
    }

    #[test]
    fn a_move_forgets_the_zoom_and_the_old_picture_leaves() {
        let now = Instant::now();
        let mut s = session(4, 1);
        s.view.zoom_at(
            &Frame {
                image: Size::of(4000, 3000),
                viewport: Size::new(1000.0, 750.0),
                scale: 1.0,
            },
            3.0,
            (500.0, 375.0),
        );
        s.paused = true;
        s.go(2, now);
        assert_eq!(s.view, View::default());
        assert!(!s.paused);
        assert!(s.shown.is_none() && s.detail.is_none() && s.failure.is_none());
    }

    fn on_screen(s: &mut Session) {
        s.shown = Some(Shown {
            key: Key {
                path: s.path().expect("a photo").to_path_buf(),
                stamp: Stamp {
                    size: 1,
                    mtime_ns: 1,
                },
                task: Task::View { w: 10, h: 10 },
            },
            image: Image::default(),
            tex: (10, 10),
            source: (4000, 3000),
        });
    }

    #[test]
    fn the_chosen_mode_stays_from_photo_to_photo_and_a_wheel_zoom_does_not() {
        let now = Instant::now();
        let frame = Frame {
            image: Size::of(4000, 3000),
            viewport: Size::new(1000.0, 750.0),
            scale: 1.0,
        };
        let mut s = session(5, 0);
        s.set_mode(Mode::Fill, now);
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.view.mode, Mode::Fill);
        // A wheel zoom is for this photo only: the next one is in the chosen mode again.
        s.view.zoom_at(&frame, 3.0, (500.0, 375.0));
        assert_eq!(s.view.mode, Mode::Custom);
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.view.mode, Mode::Fill);
        assert!(s.go_by(-1, now, SwitchFade::default()));
        assert_eq!(s.view.mode, Mode::Fill);
        // The whole picture is chosen like fill is, and a double click takes turns.
        s.set_mode(Mode::Fit, now);
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.view, View::default());
        s.toggle_fill(now);
        assert!(s.go_by(1, now, SwitchFade::default()));
        assert_eq!(s.view.mode, Mode::Fill);
        s.toggle_fill(now);
        assert!(s.go_by(-1, now, SwitchFade::default()));
        assert_eq!(s.view.mode, Mode::Fit);
    }

    #[test]
    fn a_move_after_a_swipe_leaves_nothing_to_fade_but_a_key_does() {
        let now = Instant::now();
        let mut s = session(4, 1);
        on_screen(&mut s);
        s.go_slid(2, now);
        assert!(s.fading.is_none() && s.shown.is_none());
        assert_eq!(s.index, 2);
        assert_eq!(s.direction, Direction::Forward);
        on_screen(&mut s);
        s.go(1, now);
        assert!(s.fading.is_some(), "a key's move keeps the soft fade");
        assert_eq!(s.direction, Direction::Backward);
    }

    #[test]
    fn a_move_by_hand_dissolves_as_the_setting_says() {
        let now = Instant::now();
        for (fade, len) in [
            (SwitchFade::Ms100, Some(Duration::from_millis(100))),
            (SwitchFade::Ms200, Some(Duration::from_millis(200))),
            (SwitchFade::Ms400, Some(slideshow::CROSSFADE)),
            (SwitchFade::Off, None),
        ] {
            let mut s = session(4, 1);
            on_screen(&mut s);
            assert!(s.go_by(1, now, fade));
            assert_eq!(s.index, 2);
            match len {
                Some(len) => {
                    let f = s.fading.as_ref().expect("the old picture dissolves");
                    assert!(f.cross && f.len == len, "{fade:?}");
                }
                None => assert!(s.fading.is_none() && s.shown.is_none(), "a plain cut"),
            }
            on_screen(&mut s);
            s.go_by_hand(0, now, fade);
            assert_eq!(s.index, 0);
            assert_eq!(s.direction, Direction::Backward);
        }
    }

    #[test]
    fn an_index_past_the_end_is_brought_back() {
        let s = session(3, 99);
        assert_eq!(s.index, 2);
        let e = Session::new(Arc::new(Vec::new()), 5, Instant::now());
        assert_eq!(e.index, 0);
        assert!(e.path().is_none());
    }

    #[test]
    fn the_spinner_waits_a_moment() {
        let s = session(2, 0);
        let t = s.since;
        assert!(!s.spinner(t + Duration::from_millis(50)));
        assert!(s.spinner(t + Duration::from_millis(300)));
    }

    /// A page's list: photos with a video in the middle.
    fn mixed() -> Arc<Vec<PathBuf>> {
        Arc::new(
            [
                "/p/000.jpg",
                "/p/001.mp4",
                "/p/002.jpg",
                "/p/003.MKV",
                "/p/004.jpg",
            ]
            .map(PathBuf::from)
            .to_vec(),
        )
    }

    #[test]
    fn a_video_that_starts_at_once_hides_its_poster_and_keeps_the_old_picture_whole() {
        let now = Instant::now();
        let mut s = Session::new(mixed(), 0, now);
        let rev = s.rev;
        s.set_hold_for_video(true);
        assert_ne!(s.rev, rev, "the window is told to redraw");
        s.set_hold_for_video(true);
        assert_eq!(s.rev, rev + 1, "no change, no redraw");
        // Not on a video: nothing to hide.
        assert!(!s.shows_poster());
        s.go_by(1, now, SwitchFade::default());
        assert!(s.on_video());
        // A move puts the item in front with nothing held; the app holds it again when the
        // video is about to play.
        assert!(s.shows_poster());
        s.set_hold_for_video(true);
        assert!(!s.shows_poster());
        s.set_hold_for_video(false);
        assert!(s.shows_poster());
    }

    #[test]
    fn a_video_in_the_list_is_told_by_its_name_and_the_photos_are_not() {
        let now = Instant::now();
        let mut s = Session::new(mixed(), 0, now);
        assert!(!s.on_video());
        s.go_by(1, now, SwitchFade::default());
        assert!(s.on_video());
        s.go_by(1, now, SwitchFade::default());
        assert!(!s.on_video());
        s.go_by(1, now, SwitchFade::default());
        assert!(s.on_video(), "any extension of the video table");
        // The list counts the videos: the place and the count are of the whole sequence.
        assert_eq!((s.index, s.len()), (3, 5));
        assert_eq!(crate::viewer::position_text(s.index, s.len()), "4 / 5");
    }

    #[test]
    fn stepping_passes_through_videos_and_photos_in_the_page_order() {
        let now = Instant::now();
        let mut s = Session::new(mixed(), 0, now);
        let mut seen = vec![s.index];
        while s.go_by(1, now, SwitchFade::default()) {
            seen.push(s.index);
        }
        assert_eq!(seen, [0, 1, 2, 3, 4]);
        while s.go_by(-1, now, SwitchFade::default()) {}
        assert_eq!(s.index, 0);
        assert!(s.go_by(isize::MAX, now, SwitchFade::default()) && s.index == 4);
    }

    #[test]
    fn nothing_is_asked_of_the_decoder_for_a_video() {
        let l = mixed();
        let p = plan(&l, 1, Direction::Forward, &stamp, (1000, 800), None);
        let named = names(&p);
        assert!(
            !named
                .iter()
                .any(|n| n.starts_with("001") || n.starts_with("003")),
            "{named:?}"
        );
        // The video's neighbours are made ahead, the one in the direction of travel first.
        assert_eq!(
            named,
            [
                "002.jpg hint",
                "002.jpg view",
                "000.jpg hint",
                "000.jpg view"
            ]
        );
        // A photo between two videos is asked for as before, and they are not.
        let p = plan(&l, 2, Direction::Forward, &stamp, (1000, 800), None);
        assert_eq!(names(&p), ["002.jpg hint", "002.jpg view"]);
    }

    #[test]
    fn a_video_has_no_spinner_no_failure_and_cannot_be_zoomed() {
        let wake: super::super::Wake = Arc::new(|| {});
        let now = Instant::now();
        let mut s = Session::new(mixed(), 1, now);
        let e = env(&wake, now);
        s.update(&e);
        assert!(
            s.failure.is_none(),
            "a missing file is not a failure of the decoder"
        );
        assert!(!s.spinner(now + Duration::from_secs(5)));
        assert!(s.frame(&e).is_none());
        // Zoom and pan do nothing.
        let before = s.view;
        s.zoom_center(&e, 2.0);
        s.pan_by(&e, 10.0, 10.0);
        s.toggle_fill(now);
        assert_eq!(s.view, before);
        assert!(!s.is_animated());
        // The slideshow is never told a video is ready to show.
        assert_eq!(s.readiness(1, &e), Readiness::Unusable);
        assert_eq!(s.readiness(3, &e), Readiness::Unusable);
    }

    #[test]
    fn the_poster_comes_from_the_page_and_is_looked_for_again_after_a_moment() {
        let now = Instant::now();
        let mut s = Session::new(mixed(), 1, now);
        assert!(s.wants_poster(now));
        assert!(
            !s.wants_poster(now + Duration::from_millis(100)),
            "not at once again"
        );
        assert!(s.wants_poster(now + Duration::from_millis(500)));
        assert!(s.poster_wake(now).is_some());
        // A picture of another file is ignored.
        s.set_poster(Path::new("/p/002.jpg"), thumb());
        assert!(s.poster.is_none());
        let rev = s.rev;
        s.set_poster(Path::new("/p/001.mp4"), thumb());
        let poster = s.poster.as_ref().expect("the poster");
        assert_eq!(poster.size, (480, 270));
        assert!(s.rev > rev, "the window is told");
        assert!(!s.wants_poster(now + Duration::from_secs(9)));
        assert!(s.poster_wake(now).is_none());
        // Moving on forgets it, and a photo never wants one.
        s.go(2, now);
        assert!(s.poster.is_none() && !s.wants_poster(now));
        s.go(3, now);
        assert!(s.poster.is_none() && s.wants_poster(now));
    }

    #[test]
    fn a_poster_is_laid_where_the_videos_own_picture_will_be() {
        let vp = Size::new(1200.0, 800.0);
        let r = poster_rect(vp, (480, 270));
        assert!((r.w - 1200.0).abs() < 0.01, "as wide as the viewer");
        assert!(
            (r.w / r.h - 480.0 / 270.0).abs() < 0.01,
            "the shape is kept"
        );
        assert!((r.y - (800.0 - r.h) / 2.0).abs() < 0.01, "centred");
        let tall = poster_rect(vp, (270, 480));
        assert!((tall.h - 800.0).abs() < 0.01);
        assert!((tall.x - (1200.0 - tall.w) / 2.0).abs() < 0.01);
    }

    #[test]
    fn a_video_poster_is_laid_out_and_a_photo_is_not_touched() {
        let wake: super::super::Wake = Arc::new(|| {});
        let now = Instant::now();
        let mut s = Session::new(mixed(), 1, now);
        let e = env(&wake, now);
        // No picture yet: a 16:9 place for the play button.
        assert_eq!(s.layout(&e).main, poster_rect(e.viewport, (640, 360)));
        s.set_poster(Path::new("/p/001.mp4"), thumb());
        let main = s.layout(&e).main;
        assert_eq!(main, poster_rect(e.viewport, (480, 270)));
        assert_eq!(s.layout(&e).mode, 0);
        assert!(!s.layout(&e).can_pan);
    }

    #[test]
    fn letting_go_of_a_poster_asks_for_it_again_when_the_tab_comes_back() {
        let now = Instant::now();
        let mut s = Session::new(mixed(), 1, now);
        s.set_poster(Path::new("/p/001.mp4"), thumb());
        s.let_go(super::super::engine(), 9);
        assert!(s.poster.is_none());
        s.idle = false;
        assert!(s.wants_poster(now));
    }

    fn thumb() -> Image {
        // The page's thumbnail: 480 by 270.
        Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(480, 270))
    }

    fn env<'a>(wake: &'a super::super::Wake, now: Instant) -> Env<'a> {
        Env {
            viewport: Size::new(1000.0, 800.0),
            scale: 1.0,
            now,
            owner: 7,
            wake,
            engine: super::super::engine(),
        }
    }

    #[test]
    fn a_page_thumbnail_shows_the_whole_of_a_wide_photo_and_a_band_of_a_taller_one() {
        // A 3:2 photo is cut to 16:9: the thumbnail has its full width and 84% of its height.
        let shown = shown_height((480, 270), (3000, 2000));
        assert!((shown - 0.844).abs() < 0.01, "{shown}");
        // 16:9 and wider are whole.
        assert_eq!(shown_height((480, 270), (1920, 1080)), 1.0);
        assert_eq!(shown_height((480, 270), (9000, 1500)), 1.0);
        // A portrait is a thin band.
        assert!(shown_height((480, 270), (2000, 3000)) < 0.4);
        // The camera's small picture has the photo's own shape: all of it.
        assert!((shown_height((160, 120), (4000, 3000)) - 1.0).abs() < 0.01);
        // Nothing is nothing.
        assert_eq!(shown_height((0, 0), (10, 10)), 0.0);
        assert_eq!(shown_height((10, 10), (0, 10)), 0.0);
    }

    #[test]
    fn the_page_thumbnail_stands_in_only_when_it_shows_enough() {
        let now = Instant::now();
        let mut s = session(3, 1);
        s.set_preview(thumb(), (2000, 3000));
        assert!(s.placeholder.is_none(), "a portrait's band is too thin");
        s.set_preview(thumb(), (3000, 2000));
        assert!(s.placeholder.is_some());
        assert_eq!(s.hint, Some((3000, 2000)));
        assert!(s.placeholder_shown < 1.0);
        // Moving on forgets it.
        s.go(2, now);
        assert!(s.placeholder.is_none() && s.placeholder_shown == 1.0);
    }

    #[test]
    fn the_stand_in_is_drawn_as_a_band_across_the_middle_of_where_the_photo_will_be() {
        let now = Instant::now();
        let wake: super::super::Wake = Arc::new(|| {});
        let env = env(&wake, now);
        let mut s = session(2, 0);
        s.set_preview(thumb(), (1500, 1000));
        let l = s.layout(&env);
        // The photo fitted in 1000x800 is 1000x667, centred.
        let (full_y, full_h) = ((800.0 - 666.67) / 2.0, 666.67);
        let band = full_h * s.placeholder_shown;
        assert!((l.main.w - 1000.0).abs() < 0.5);
        assert!((l.main.h - band).abs() < 0.5);
        assert!((l.main.y - (full_y + (full_h - band) / 2.0)).abs() < 0.5);
        // The camera's picture, whole, fills the place.
        s.placeholder_shown = 1.0;
        let l = s.layout(&env);
        assert!((l.main.h - full_h).abs() < 0.5 && (l.main.y - full_y).abs() < 0.5);
    }

    #[test]
    fn keys_pressed_in_quick_succession_keep_the_last_photo_really_seen() {
        let now = Instant::now();
        let wake: super::super::Wake = Arc::new(|| {});
        let env = env(&wake, now);
        let mut s = session(5, 0);
        s.shown = Some(Shown {
            key: Key {
                path: PathBuf::from("/p/000.jpg"),
                stamp: Stamp {
                    size: 1,
                    mtime_ns: 1,
                },
                task: Task::View { w: 10, h: 10 },
            },
            image: thumb(),
            tex: (480, 270),
            source: (1920, 1080),
        });
        s.go(1, now);
        // The next move comes before the second photo was ever shown.
        s.go(2, now + Duration::from_millis(30));
        let fade = s.layout(&env).fade.expect("the first photo is still there");
        assert_eq!(fade.1, 1.0);
        assert_eq!(s.fading.as_ref().map(|f| f.source), Some((1920, 1080)));
    }

    #[test]
    fn the_old_photo_stays_whole_until_something_of_the_new_one_is_there() {
        let now = Instant::now();
        let wake: super::super::Wake = Arc::new(|| {});
        let env = env(&wake, now);
        let mut s = session(3, 0);
        // A photo on screen, then a move.
        s.shown = Some(Shown {
            key: Key {
                path: PathBuf::from("/p/000.jpg"),
                stamp: Stamp {
                    size: 1,
                    mtime_ns: 1,
                },
                task: Task::View { w: 10, h: 10 },
            },
            image: thumb(),
            tex: (480, 270),
            source: (1920, 1080),
        });
        s.go(1, now);
        let fade = s.layout(&env).fade.expect("the old photo is still there");
        assert_eq!(fade.1, 1.0);
        // The new one's stand-in arrives: the old one fades out and then is gone.
        s.start_fade(now);
        let half = Env {
            now: now + FADE / 2,
            ..env
        };
        let l = s.layout(&half);
        assert!(l.fade.is_some_and(|(_, o)| o > 0.4 && o < 0.6));
        let done = Env {
            now: now + FADE * 2,
            ..half
        };
        assert!(s.layout(&done).fade.is_none());
        s.end_fade(done.now);
        assert!(s.fading.is_none());
    }

    #[test]
    fn the_slideshow_dissolves_over_its_own_length_with_an_eased_cross_fade() {
        let now = Instant::now();
        let wake: super::super::Wake = Arc::new(|| {});
        let env = env(&wake, now);
        let mut s = session(3, 0);
        s.shown = Some(Shown {
            key: Key {
                path: PathBuf::from("/p/000.jpg"),
                stamp: Stamp {
                    size: 1,
                    mtime_ns: 1,
                },
                task: Task::View { w: 10, h: 10 },
            },
            image: thumb(),
            tex: (480, 270),
            source: (1920, 1080),
        });
        let len = Duration::from_millis(400);
        s.go_cross(1, now, len);
        // Nothing of the new photo yet: the old one whole, the new one not drawn.
        assert!(!s.cross_fading());
        assert_eq!(s.layout(&env).cross, Some(0.0));
        s.start_fade(now);
        assert!(s.cross_fading());
        let (mut last_old, mut last_new) = (1.0f32, 0.0f32);
        for ms in (0..400).step_by(16) {
            let at = Env {
                now: now + Duration::from_millis(ms),
                ..env
            };
            let l = s.layout(&at);
            let (_, old) = l.fade.expect("still dissolving");
            let new = l.cross.expect("a cross fade");
            assert!(old <= last_old && new >= last_new, "at {ms} ms");
            assert!((old + new - 1.0).abs() < 1e-5);
            (last_old, last_new) = (old, new);
        }
        // Past the old 160 ms fade it is still going, and over at its own length.
        let mid = Env {
            now: now + Duration::from_millis(200),
            ..env
        };
        assert!(s.layout(&mid).cross.is_some_and(|c| (c - 0.5).abs() < 1e-3));
        s.end_fade(mid.now);
        assert!(s.fading.is_some());
        let done = Env {
            now: now + len,
            ..env
        };
        assert!(s.layout(&done).fade.is_none() && s.layout(&done).cross.is_none());
        s.end_fade(done.now);
        assert!(s.fading.is_none());
    }

    #[test]
    fn a_move_by_hand_during_a_dissolve_is_the_usual_quick_change() {
        let now = Instant::now();
        let mut s = session(4, 0);
        s.fading = Some(Fading {
            image: thumb(),
            source: (10, 10),
            view: View::default(),
            since: Some(now),
            len: Duration::from_millis(400),
            cross: true,
        });
        s.go(2, now);
        let f = s
            .fading
            .as_ref()
            .expect("the old picture stays until the new one is there");
        assert!(!f.cross && f.len == FADE && f.since.is_none());
    }

    #[test]
    fn the_photo_a_slideshow_shows_next_is_decoded_right_after_the_one_on_screen() {
        let dir = tempfile::tempdir().expect("dir");
        let files: Vec<PathBuf> = (0..6)
            .map(|i| {
                let p = dir.path().join(format!("{i}.jpg"));
                std::fs::write(&p, b"x").expect("write");
                p
            })
            .collect();
        let mut s = Session::new(Arc::new(files), 0, Instant::now());
        s.set_ahead(Some(4));
        let wake: super::super::Wake = Arc::new(|| {});
        let env = env(&wake, Instant::now());
        // Not decoded yet.
        assert_eq!(s.readiness(4, &env), Readiness::Pending);
        s.plan_and_want(&env, None);
        let names: Vec<String> = s.last_plan.iter().map(|k| file_name_of(&k.path)).collect();
        assert_eq!(names, ["0.jpg", "0.jpg", "4.jpg", "1.jpg", "1.jpg"]);
        // The photo on screen is not "ahead", and a gone file cannot be shown.
        s.set_ahead(Some(0));
        assert_eq!(s.ahead, None);
        assert_eq!(s.readiness(99, &env), Readiness::Unusable);
        std::fs::remove_file(dir.path().join("5.jpg")).expect("remove");
        s.set_ahead(Some(5));
        assert_eq!(s.readiness(5, &env), Readiness::Unusable);
        super::super::engine().release(7);
    }

    #[test]
    fn a_photo_decoded_before_the_session_looked_at_it_is_ready() {
        // Another tab (or an earlier show) had the engine decode it: it is ready at once, though
        // this session never stamped it, so the show does not wait for a wake that never comes.
        let dir = tempfile::tempdir().expect("dir");
        let files: Vec<PathBuf> = (0..5)
            .map(|i| {
                let p = dir.path().join(format!("{i}.png"));
                let file = std::fs::File::create(&p).expect("create");
                let mut enc = png::Encoder::new(std::io::BufWriter::new(file), 40, 30);
                enc.set_color(png::ColorType::Rgb);
                let mut w = enc.write_header().expect("header");
                w.write_image_data(&[90u8; 40 * 30 * 3]).expect("data");
                drop(w);
                p
            })
            .collect();
        let wake: super::super::Wake = Arc::new(|| {});
        let env = Env {
            owner: 9101,
            ..env(&wake, Instant::now())
        };
        let (w, h) = Session::tex_box(&env);
        let key = Key {
            path: files[3].clone(),
            stamp: Stamp::of(&files[3]).expect("stamp"),
            task: Task::View { w, h },
        };
        env.engine.want(9102, &wake, &[(key.clone(), Lane::Main)]);
        let until = Instant::now() + Duration::from_secs(20);
        while env.engine.get(&key).is_none() {
            assert!(Instant::now() < until, "not decoded in time");
            std::thread::sleep(Duration::from_millis(5));
        }
        let s = Session::new(Arc::new(files), 0, Instant::now());
        assert!(!s.stamps.contains_key(&s.list[3]));
        assert_eq!(s.readiness(3, &env), Readiness::Ready { animation: None });
        env.engine.release(9102);
    }

    fn file_name_of(p: &Path) -> String {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn a_renamed_photo_keeps_its_place() {
        let mut s = session(4, 2);
        let new = PathBuf::from("/p/new.jpg");
        s.renamed(Path::new("/p/002.jpg"), &new);
        assert_eq!(s.path(), Some(new.as_path()));
        assert_eq!((s.index, s.len()), (2, 4));
        s.renamed(Path::new("/p/none.jpg"), Path::new("/p/x.jpg"));
        assert_eq!(s.len(), 4);
    }

    #[test]
    fn a_trashed_photo_gives_way_to_the_next_or_the_last() {
        let now = Instant::now();
        let mut s = session(3, 1);
        assert!(!s.forget(Path::new("/p/001.jpg"), now));
        assert_eq!(s.path(), Some(Path::new("/p/002.jpg")));
        assert!(!s.forget(Path::new("/p/002.jpg"), now));
        assert_eq!(s.path(), Some(Path::new("/p/000.jpg")));
        assert_eq!(s.len(), 1);
        assert!(s.forget(Path::new("/p/000.jpg"), now));
    }

    #[test]
    fn a_trashed_photo_elsewhere_leaves_the_one_on_screen() {
        let now = Instant::now();
        let mut s = session(4, 2);
        assert!(!s.forget(Path::new("/p/000.jpg"), now));
        assert_eq!(s.path(), Some(Path::new("/p/002.jpg")));
        assert_eq!(s.index, 1);
        assert!(!s.forget(Path::new("/p/003.jpg"), now));
        assert_eq!(s.path(), Some(Path::new("/p/002.jpg")));
        // A file the list does not hold changes nothing.
        assert!(!s.forget(Path::new("/p/zzz.jpg"), now));
        assert_eq!(s.len(), 2);
    }
}
