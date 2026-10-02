//! What one photo tab holds: the folder's list of photos, where it is in it, the view (zoom and
//! pan), what is on screen and what it is waiting for. It talks to the engine (which pictures it
//! wants, what has been decoded) and leaves putting things in the window to `app/photo_view.rs`.

use super::geometry::{Direction, Frame, Mode, Rect, Size, View, detail_piece, texture_box};
use super::load::{FailKind, Failure, Key, Output, Stamp, Task};
use super::{Clock, Engine, Lane, TEXTURE_EDGE, TEXTURE_PIXELS, preload_order, step};
use crate::AppWindow;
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

pub struct Session {
    /// The photos of the folder in the order of the page they were opened from.
    pub list: Arc<Vec<PathBuf>>,
    pub index: usize,
    pub direction: Direction,
    pub view: View,
    pub shown: Option<Shown>,
    pub fading: Option<Fading>,
    pub detail: Option<Detail>,
    pub failure: Option<Failure>,
    pub play: Option<Play>,
    /// The camera's thumbnail (or the page's card) until the picture is there.
    pub placeholder: Option<Image>,
    /// The picture's size, known before it is decoded.
    pub hint: Option<(u32, u32)>,
    /// The file as it is now, for the keys of the jobs.
    stamp: Option<Stamp>,
    stamps: HashMap<PathBuf, Option<Stamp>>,
    /// What the engine was last asked for, so that it is only asked again when it changes.
    last_plan: Vec<Key>,
    /// When the picture was asked for.
    pub since: Instant,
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
    pub ui: &'a slint::Weak<AppWindow>,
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
}

impl Session {
    pub fn new(list: Arc<Vec<PathBuf>>, index: usize, now: Instant) -> Self {
        let index = index.min(list.len().saturating_sub(1));
        let mut s = Session {
            list,
            index,
            direction: Direction::Forward,
            view: View::default(),
            shown: None,
            fading: None,
            detail: None,
            failure: None,
            play: None,
            placeholder: None,
            hint: None,
            stamp: None,
            stamps: HashMap::new(),
            last_plan: Vec::new(),
            since: now,
            changed: now,
            idle: false,
            paused: false,
            glide: false,
            flash_until: None,
            percent: 0,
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

    /// The file's own stamp and the neighbours', read now.
    fn restamp(&mut self) {
        self.stamps.clear();
        for i in preload_order(self.index, self.list.len(), self.direction) {
            let p = self.list[i].clone();
            let stamp = Stamp::of(&p);
            self.stamps.insert(p, stamp);
        }
        self.stamp = self
            .path()
            .and_then(|p| self.stamps.get(p).copied().flatten());
    }

    /// Goes to photo `to`, which the caller made sure is in the list.
    pub fn go(&mut self, to: usize, now: Instant) {
        if to == self.index || to >= self.list.len() {
            return;
        }
        self.direction = if to > self.index {
            Direction::Forward
        } else {
            Direction::Backward
        };
        // A picture that was fading out gives way at once to the one now leaving.
        self.fading = self.shown.take().map(|s| Fading {
            image: s.image,
            source: s.source,
            view: self.view,
            since: None,
        });
        self.index = to;
        self.view = View::default();
        self.glide = false;
        self.flash_until = None;
        self.detail = None;
        self.bump();
        self.failure = None;
        self.play = None;
        self.paused = false;
        self.placeholder = None;
        self.hint = None;
        self.since = now;
        self.changed = now;
        self.restamp();
    }

    /// Goes `delta` places on (or back), stopping at the ends. Returns whether it moved.
    pub fn go_by(&mut self, delta: isize, now: Instant) -> bool {
        match step(self.index, self.list.len(), delta) {
            Some(to) => {
                self.go(to, now);
                true
            }
            None => false,
        }
    }

    /// The size of what is being looked at, as far as it is known.
    pub fn display_size(&self) -> Option<(u32, u32)> {
        self.shown.as_ref().map(|s| s.source).or(self.hint)
    }

    pub fn frame(&self, env: &Env) -> Option<Frame> {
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

    pub fn toggle_actual(&mut self, env: &Env, anchor: (f32, f32)) {
        if let Some(f) = self.frame(env) {
            self.view.toggle_actual(&f, anchor);
            self.touch(env.now);
        }
    }

    pub fn set_mode(&mut self, mode: Mode, now: Instant) {
        self.view.set_mode(mode);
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
        let Some(path) = self.path().map(Path::to_path_buf) else {
            return None;
        };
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
        self.take_detail(env, &path, stamp);
        let detail_piece = self.detail_wanted(env);
        self.plan_and_want(env, detail_piece);
        self.next_wake(env)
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
        if let Some(fading) = &mut self.fading
            && fading.since.is_none()
        {
            fading.since = Some(now);
        }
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
        let plan = plan(
            &self.list,
            self.index,
            self.direction,
            &|p| stamps.get(p).copied().flatten(),
            tex_box,
            detail,
        );
        let keys: Vec<Key> = plan.iter().map(|(k, _)| k.clone()).collect();
        if keys != self.last_plan {
            env.engine.want(env.owner, env.ui, &plan);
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
        if self.shown.is_none() && self.failure.is_none() {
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
            && self.failure.is_none()
            && now.saturating_duration_since(self.since) >= SPINNER_AFTER
    }

    /// Where everything is drawn now.
    pub fn layout(&self, env: &Env) -> Layout {
        let mut out = Layout::default();
        let shown_or_hint = self.display_size();
        let Some((w, h)) = shown_or_hint else {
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
            // The texture is pulled larger than its own pixels by this much on screen.
            let drawn = out.main.w * env.scale;
            out.pixelated = shown.tex.0 > 0 && drawn / shown.tex.0 as f32 >= 4.0;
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
        if let Some(fading) = &self.fading
            && let Some(since) = fading.since
        {
            let t = env.now.saturating_duration_since(since).as_secs_f32() / FADE.as_secs_f32();
            if t < 1.0 {
                let old = Frame {
                    image: Size::of(fading.source.0, fading.source.1),
                    viewport: env.viewport,
                    scale: env.scale,
                };
                out.fade = Some((fading.view.placement(&old), 1.0 - t));
            }
        }
        out
    }

    /// Clears a fade that is over.
    pub fn end_fade(&mut self, now: Instant) {
        if self
            .fading
            .as_ref()
            .and_then(|f| f.since)
            .is_some_and(|s| now.saturating_duration_since(s) >= FADE)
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
        self.play = None;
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
/// `tex_box`, a piece of it at full resolution when `detail` says so, then the neighbours' pictures
/// in the order of `preload_order`. A file that is not there (no stamp) is left out.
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
                "006.jpg view",
                "004.jpg view"
            ]
        );
        // The camera thumbnail is quick, the pictures are not.
        assert_eq!(p[0].1, Lane::Quick);
        assert!(p[1..].iter().all(|(_, lane)| *lane == Lane::Main));
        let back = plan(&l, 5, Direction::Backward, &stamp, (1000, 800), None);
        assert_eq!(
            names(&back),
            [
                "005.jpg hint",
                "005.jpg view",
                "004.jpg view",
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
        assert_eq!(names(&p), ["002.jpg hint", "002.jpg view"]);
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
    fn going_on_stops_at_the_ends() {
        let now = Instant::now();
        let mut s = session(3, 0);
        assert!(!s.go_by(-1, now));
        assert!(s.go_by(1, now));
        assert_eq!(s.index, 1);
        assert_eq!(s.direction, Direction::Forward);
        assert!(s.go_by(100, now));
        assert_eq!(s.index, 2);
        assert!(!s.go_by(1, now));
        assert!(s.go_by(-1, now));
        assert_eq!(s.direction, Direction::Backward);
    }

    #[test]
    fn a_move_forgets_the_zoom_and_the_old_picture_leaves() {
        let now = Instant::now();
        let mut s = session(4, 1);
        s.view.set_mode(Mode::Actual);
        s.paused = true;
        s.go(2, now);
        assert_eq!(s.view, View::default());
        assert!(!s.paused);
        assert!(s.shown.is_none() && s.detail.is_none() && s.failure.is_none());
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
}
