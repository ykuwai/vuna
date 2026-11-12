//! Hover previews on Home cards, like YouTube: one player, created on first use and reused,
//! drawing into its own texture that the hovered card shows over its thumbnail. It starts muted
//! (audio track off, so nothing reaches the sound device) and shows subtitles if the viewer
//! left them on last time.
//!
//! The small list rows use the same player for their highlights (D-036, D-054): about two
//! seconds at each of five spots of the video in turn, the last picture of a spot dissolving
//! into the first of the next. The last picture is kept as a snapshot texture for that.

use crate::codes::CardKey;
use crate::surface::VideoSurface;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use vuna_core::{PlayerCommand, SeekTarget, TrackKind, TrackSelection};
use vuna_player::{GetProcAddress, Player, Thumbnailer, VideoRenderer};

/// Subtitle size relative to the player's: a card is a fraction of a window.
const SUBTITLE_SCALE: f64 = 1.5;

/// Where a row's highlights play, in order (then from the first again), and for how long each
/// (counted from when its first picture is drawn; the dissolve into it comes on top).
pub const HIGHLIGHTS: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
const HIGHLIGHT_LENGTH: Duration = Duration::from_millis(2000);
/// A jump that doesn't report its new position in this time is shown anyway.
const HIGHLIGHT_WAIT: Duration = Duration::from_secs(3);
/// After a jump arrived, the new picture is drawn within this time, or the dissolve starts anyway.
const HIGHLIGHT_SETTLE: Duration = Duration::from_millis(500);

/// What a preview plays: a card's video on from where it was left, a row's highlights, or a
/// card with favorite scenes (seconds), which plays the same but marks them on its bar.
#[derive(Clone, Copy)]
pub enum Play<'a> {
    Card,
    Highlights,
    Scenes(&'a [f64]),
}

/// How close the pointer must be to a favorite scene's mark on a card's seek bar (in logical
/// pixels) for the preview to play from that scene.
pub const SCENE_REACH_PX: f64 = 12.0;

/// The index of the favorite scene whose mark is within `reach` (a fraction of the bar) of
/// `fraction` (0..1), the nearest one if several are. `scenes` and `duration` are in seconds.
pub fn scene_near(scenes: &[f64], duration: f64, fraction: f64, reach: f64) -> Option<usize> {
    if duration <= 0.0 || !(0.0..=1.0).contains(&fraction) {
        return None;
    }
    scenes
        .iter()
        .enumerate()
        .map(|(i, t)| (i, (t / duration - fraction).abs()))
        .filter(|(_, d)| *d <= reach)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// A jump to a spot that hasn't reported its new position yet.
#[derive(Clone, Copy)]
struct Jump {
    /// Seconds into the file.
    target: f64,
    since: Instant,
}

/// An arrival waiting for its first picture to be drawn.
#[derive(Clone, Copy)]
struct Settle {
    /// Pictures drawn when the jump arrived.
    renders: u64,
    since: Instant,
}

/// Where a row's highlights are: which one, the jump in flight, the arrival waiting for its
/// first picture, and when the one playing ends.
struct Highlights {
    at: usize,
    jump: Option<Jump>,
    settle: Option<Settle>,
    until: Option<Instant>,
    /// A spot has played: from now on the row shows video, never the thumbnail or a dark base.
    started: bool,
}

impl Highlights {
    fn view(&self, dissolve: bool) -> HighlightView {
        HighlightView {
            faded: !self.started,
            covered: dissolve && self.started && (self.jump.is_some() || self.settle.is_some()),
        }
    }
}

/// What a row previewing highlights shows. `faded`: no spot has played yet, so the row still
/// shows its thumbnail. `covered`: the snapshot of the last spot's picture is laid over the
/// live picture (a jump is in flight); once it isn't, the snapshot dissolves away.
pub struct HighlightView {
    pub faded: bool,
    pub covered: bool,
}

/// New Slint images for the preview's textures, when they were (re)created.
#[derive(Default)]
pub struct Images {
    pub frame: Option<slint::Image>,
    pub snapshot: Option<slint::Image>,
}

pub struct Preview {
    player: Arc<Player>,
    renderer: Option<VideoRenderer>,
    surface: Option<VideoSurface>,
    /// The card being previewed and its file.
    pub key: Option<CardKey>,
    pub path: Option<PathBuf>,
    /// Where the preview started; the card shows it once playback moved past it.
    start: f64,
    /// The player was sent to `start` again because the file began somewhere else (once).
    start_fixed: bool,
    /// The player's position when this preview was asked for. mpv doesn't report a position
    /// going away (between files), so until it changes it still describes the last file.
    stale: f64,
    /// Texture size in physical pixels.
    size: (u32, u32),
    /// A frame of this file is on screen (until then the card keeps its thumbnail).
    pub shown: bool,
    /// Sound is on (every preview starts muted).
    muted: bool,
    /// Subtitles are wanted (the viewer's last choice, kept in the prefs).
    captions: bool,
    /// Frames for the mini window over the card's seek bar: one file at a time, kept after the
    /// hover ends (starting a thumbnailer costs a file open) and replaced for another file.
    pub thumbnailer: Option<(PathBuf, Thumbnailer)>,
    /// Bumped for every new thumbnailer: frames of an older one are dropped.
    pub thumb_generation: Arc<AtomicU64>,
    /// The latest requested mini-window time (f64 bits): frames for older requests are dropped.
    pub thumb_wanted: Arc<AtomicU64>,
    /// Set when a small list row plays its highlights instead of a card playing on.
    highlights: Option<Highlights>,
    /// The favorite scenes of the card (seconds), marked on its bar. The preview plays from one
    /// while the pointer is near its mark.
    scenes: Vec<f64>,
    /// The scene the pointer is near, if any.
    near: Option<usize>,
    /// How near (a fraction of the bar's length) the pointer must be to a mark.
    scene_reach: f64,
    /// The marks still have to be handed to the window (the length may not be known yet).
    marks_pending: bool,
    /// The last picture of the spot that just ended, for the dissolve into the next.
    snapshot: Option<VideoSurface>,
    /// Copy the picture into `snapshot` before drawing the next one.
    capture: bool,
    /// Pictures drawn so far (to tell that a new spot's first picture is on screen).
    renders: u64,
    /// The GL context can copy the picture (see `VideoSurface::copy_to`).
    dissolve: bool,
}

impl Preview {
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let player = Player::new(on_change).map_err(|e| e.to_string())?;
        let preview = Preview {
            player: Arc::new(player),
            renderer: None,
            surface: None,
            key: None,
            path: None,
            start: 0.0,
            start_fixed: false,
            stale: 0.0,
            size: (1, 1),
            shown: false,
            muted: true,
            captions: false,
            thumbnailer: None,
            thumb_generation: Arc::default(),
            thumb_wanted: Arc::default(),
            highlights: None,
            scenes: Vec::new(),
            near: None,
            scene_reach: 0.03,
            marks_pending: false,
            snapshot: None,
            capture: false,
            renders: 0,
            dissolve: true,
        };
        preview.silence();
        // Subtitles scale with the picture, which is small here: make them larger, and keep
        // them clear of the card's seek bar.
        preview
            .player
            .apply(PlayerCommand::ScaleSubtitle(SUBTITLE_SCALE));
        preview.player.set_bottom_inset(0.06);
        // A short clip starts over instead of stopping on its last frame, and the bar can
        // still move it.
        preview.player.set_looping(true);
        Ok(preview)
    }

    /// Mute, and no audio track at all. `aid` and `sid` are options as much as properties: set
    /// before a load they apply to the next file too, so a preview never starts with sound.
    fn silence(&self) {
        self.player.apply(PlayerCommand::SetMute(true));
        self.player
            .apply(PlayerCommand::SetAudio(TrackSelection::Off));
    }

    /// Starts previewing `path` at `start` for card `key`, drawn at `width`×`height` pixels.
    /// `captions`: show subtitles once the file's tracks are known. `highlights`: play the
    /// row highlights (see [`HIGHLIGHTS`]); `start` is then the first one if the length is
    /// known, else 0 (the first jump waits for the file to open).
    pub fn start(
        &mut self,
        key: CardKey,
        path: PathBuf,
        start: f64,
        (width, height): (u32, u32),
        captions: bool,
        play: Play<'_>,
    ) {
        let highlights = matches!(play, Play::Highlights);
        let scenes = match play {
            Play::Scenes(s) => s,
            _ => &[],
        };
        self.scenes = scenes.to_vec();
        self.near = None;
        self.marks_pending = !scenes.is_empty();
        self.highlights = highlights.then(|| Highlights {
            at: 0,
            jump: (start > 0.0).then(|| Jump {
                target: start,
                since: Instant::now(),
            }),
            settle: None,
            until: None,
            started: false,
        });
        self.capture = false;
        self.key = Some(key);
        self.path = Some(path.clone());
        self.start = start;
        self.start_fixed = false;
        self.stale = self.player.state().position;
        self.size = (width.max(1), height.max(1));
        self.shown = false;
        self.muted = true;
        self.captions = captions;
        self.silence();
        // Chosen before the load (as options, see `silence`), so the first frames already have
        // them. Track 1 is the first subtitle track, the one the player's `c` turns on.
        self.player.apply(PlayerCommand::SetSubtitle(if captions {
            TrackSelection::Id(1)
        } else {
            TrackSelection::Off
        }));
        self.player.apply(PlayerCommand::SetSubtitleVisible(true));
        self.player.apply(PlayerCommand::Open {
            path,
            start: Some(start),
        });
        // A load puts the loop out again: the preview loops (a saved position near the end would
        // otherwise play a few seconds and stop).
        self.player.set_looping(true);
        self.player.apply(PlayerCommand::Play);
    }

    pub fn stop(&mut self) {
        if self.key.take().is_some() {
            // Sound stops with the hover, and doesn't carry over to the next preview.
            self.silence();
            self.player.apply(PlayerCommand::Stop);
        }
        self.path = None;
        self.shown = false;
        self.highlights = None;
        self.scenes.clear();
        self.near = None;
        self.marks_pending = false;
    }

    /// The scene the pointer is near, as an index (for the window's highlight of its mark).
    pub fn near_scene(&self) -> Option<usize> {
        self.near
    }

    /// How near the pointer must be to a mark, as a fraction of the bar: `px` logical pixels
    /// of a bar `track` pixels long.
    pub fn set_scene_reach(&mut self, px: f64, track: f64) {
        self.scene_reach = (px / track.max(1.0)).clamp(0.005, 0.2);
    }

    /// The marks of the favorite scenes on the bar (0..1), once, when the length is known.
    pub fn take_marks(&mut self) -> Option<Vec<f32>> {
        if !self.marks_pending {
            return None;
        }
        let duration = self.progress()?.1;
        self.marks_pending = false;
        Some(
            self.scenes
                .iter()
                .map(|t| (t / duration).clamp(0.0, 1.0) as f32)
                .collect(),
        )
    }

    /// The pointer is at `fraction` (0..1) of the card's bar, or off it (`None`). Coming near a
    /// scene's mark plays the preview from that scene; moving away from every mark leaves it
    /// playing on.
    pub fn hover_scene(&mut self, fraction: Option<f64>) {
        let duration = self.player.state().duration();
        let near = fraction
            .filter(|_| self.shown)
            .and_then(|f| scene_near(&self.scenes, duration, f, self.scene_reach));
        if near == self.near {
            return;
        }
        self.near = near;
        if let Some(i) = near {
            self.player
                .apply(PlayerCommand::Seek(SeekTarget::Absolute(self.scenes[i])));
        }
    }

    /// Lets go of the files it holds: stops the preview and drops the mini window's thumbnailer
    /// (on a counted thread, see `volumes::pending_work`). For an eject or a pulled-out volume.
    pub fn let_go(&mut self) {
        self.stop();
        if let Some((_, old)) = self.thumbnailer.take() {
            crate::app::frames::drop_off_thread("vuna-thumbnail-drop", old);
        }
        self.thumb_generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Playing a row's highlights rather than a card's preview.
    pub fn is_highlights(&self) -> bool {
        self.highlights.is_some()
    }

    /// Moves a row's highlights along (call on every sync): jumps to the next spot when its
    /// time is up, asking for a snapshot of the picture first, and says what the row shows
    /// meanwhile. The first frames count as shown only once the first spot plays. `None` for a
    /// card's preview.
    pub fn tick_highlights(&mut self) -> Option<HighlightView> {
        let dissolve = self.dissolve;
        let renders = self.renders;
        let h = self.highlights.as_mut()?;
        let st = self.player.state();
        let loaded = st
            .media
            .as_ref()
            .is_some_and(|m| Some(&m.path) == self.path.as_ref());
        let duration = st.duration();
        'step: {
            if !loaded || duration <= 0.0 {
                break 'step;
            }
            let now = Instant::now();
            if let Some(Jump { target, since }) = h.jump {
                let arrived = st.position != self.stale
                    && st.position >= target - 0.3
                    && st.position <= target + 1.5;
                if !arrived && now.duration_since(since) < HIGHLIGHT_WAIT {
                    break 'step;
                }
                // Arrived: the dissolve starts once a picture of the new spot has been drawn.
                h.jump = None;
                h.settle = Some(Settle {
                    renders,
                    since: now,
                });
            }
            if let Some(Settle {
                renders: seen,
                since,
            }) = h.settle
            {
                if renders <= seen && now.duration_since(since) < HIGHLIGHT_SETTLE {
                    break 'step;
                }
                h.settle = None;
                h.until = Some(now + HIGHLIGHT_LENGTH);
                h.started = true;
                self.shown = true;
                break 'step;
            }
            match h.until {
                Some(until) if now < until => {}
                // The first jump, when the length wasn't known: only once this file plays. Right
                // after the load, the state can still carry the last file's length and position.
                None if st.position == self.stale || st.position <= 0.05 => {}
                until => {
                    if until.is_some() {
                        h.at = (h.at + 1) % HIGHLIGHTS.len();
                        // The renderer copies the picture before it draws anything new.
                        self.capture = true;
                    }
                    let target = duration * HIGHLIGHTS[h.at];
                    h.jump = Some(Jump { target, since: now });
                    h.until = None;
                    self.player
                        .apply(PlayerCommand::Seek(SeekTarget::Absolute(target)));
                }
            }
        }
        Some(h.view(dissolve))
    }

    /// Seconds into the file, while previewing.
    pub fn position(&self) -> Option<f64> {
        self.key.as_ref()?;
        Some(self.player.state().position)
    }

    /// Position and duration in seconds, once the preview is on screen.
    pub fn progress(&self) -> Option<(f64, f64)> {
        if !self.shown {
            return None;
        }
        let st = self.player.state();
        let duration = st.duration();
        (duration > 0.0).then_some((st.position, duration))
    }

    /// The file has subtitle tracks (known once the preview is on screen).
    pub fn has_subtitles(&self) -> bool {
        self.shown
            && self
                .player
                .state()
                .tracks_of(TrackKind::Subtitle)
                .next()
                .is_some()
    }

    /// Jumps to `fraction` (0..1) of the file: a click on the card's seek bar.
    pub fn seek(&mut self, fraction: f32) {
        if self.key.is_none() {
            return;
        }
        let duration = self.player.state().duration();
        if duration > 0.0 {
            self.player.apply(PlayerCommand::Seek(SeekTarget::Absolute(
                duration * f64::from(fraction.clamp(0.0, 1.0)),
            )));
        }
    }

    /// Sound on or off. Sound on brings back the file's audio track (the default one if marked,
    /// else the first).
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        if !self.shown {
            return;
        }
        if muted {
            self.player.apply(PlayerCommand::SetMute(true));
            return;
        }
        let st = self.player.state();
        let track = st
            .selected(TrackKind::Audio)
            .or_else(|| st.tracks_of(TrackKind::Audio).next())
            .map(|t| t.id);
        if let Some(id) = track {
            self.player
                .apply(PlayerCommand::SetAudio(TrackSelection::Id(id)));
        }
        self.player.apply(PlayerCommand::SetMute(false));
        tracing::info!("preview: sound on (audio track {track:?})");
    }

    /// Subtitles on (the first track, as the player's `c` does) or off.
    pub fn set_captions(&mut self, on: bool) {
        self.captions = on;
        if !self.shown {
            return;
        }
        if !on {
            self.player
                .apply(PlayerCommand::SetSubtitle(TrackSelection::Off));
            return;
        }
        let st = self.player.state();
        if let Some(t) = st.tracks_of(TrackKind::Subtitle).next() {
            self.player
                .apply(PlayerCommand::SetSubtitle(TrackSelection::Id(t.id)));
            self.player.apply(PlayerCommand::SetSubtitleVisible(true));
        }
    }

    /// True once the new file is playing past its start, so its frames are the ones drawn (and
    /// its track list is known).
    pub fn check_ready(&mut self) -> bool {
        // Highlights: shown once the first one plays (see `tick_highlights`).
        if self.shown || self.key.is_none() || self.highlights.is_some() {
            return self.shown;
        }
        let st = self.player.state();
        let same = st
            .media
            .as_ref()
            .is_some_and(|m| Some(&m.path) == self.path.as_ref());
        // The file opened and began well before the place asked for (the start option did not
        // hold): go there, once.
        if same
            && !self.start_fixed
            && self.start > 2.0
            && st.position < self.start - 2.0
            && st.position != self.stale
        {
            self.start_fixed = true;
            self.player
                .apply(PlayerCommand::Seek(vuna_core::SeekTarget::Absolute(
                    self.start,
                )));
        }
        if same && st.position != self.stale && st.position > self.start + 0.05 {
            self.shown = true;
        }
        self.shown
    }

    /// Draws the current frame into the preview texture. Returns a new Slint image when the
    /// texture was (re)created. Call in the rendering notifier, GL current.
    pub fn render(
        &mut self,
        gl: GetProcAddress<'_>,
        redraw: impl Fn() + Send + Sync + 'static,
        window: (u32, u32),
    ) -> Option<Images> {
        self.key.as_ref()?;
        let surface = self.surface.get_or_insert_with(|| VideoSurface::new(gl));
        let mut images = Images {
            frame: surface
                .ensure(self.size.0, self.size.1)
                .then(|| surface.image())
                .flatten(),
            snapshot: None,
        };
        // No texture (the driver refused it, see `VideoSurface::ensure`): nothing to draw into.
        if surface.fbo_id() == 0 {
            return Some(images);
        }
        if self.highlights.is_some() {
            // The picture of the spot that just ended stays in the snapshot while the new
            // spot's first picture is drawn into the surface (see `tick_highlights`).
            let snap = self.snapshot.get_or_insert_with(|| VideoSurface::new(gl));
            let (w, h) = surface.size();
            if snap.ensure(w, h) {
                images.snapshot = snap.image();
            }
            if std::mem::take(&mut self.capture) && !surface.copy_to(snap) {
                self.dissolve = false;
            }
        }
        if self.renderer.is_none() {
            match VideoRenderer::new(&self.player, gl, redraw) {
                Ok(r) => self.renderer = Some(r),
                Err(e) => {
                    tracing::warn!("preview renderer: {e}");
                    return Some(images);
                }
            }
        }
        if let Some(r) = &self.renderer {
            let (w, h) = surface.size();
            r.render_flipped(surface.fbo_id(), w, h, false);
            self.renders += 1;
        }
        surface.restore_window_target(window.0, window.1);
        Some(images)
    }

    /// Rendering teardown: free the GL side while the context is current.
    pub fn release_gl(&mut self) {
        self.renderer = None;
        for mut s in [self.surface.take(), self.snapshot.take()]
            .into_iter()
            .flatten()
        {
            s.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_near_a_mark_within_reach_only() {
        let scenes = [10.0, 50.0, 52.0];
        // A 100 second video: marks at 0.10, 0.50 and 0.52.
        assert_eq!(scene_near(&scenes, 100.0, 0.11, 0.03), Some(0));
        assert_eq!(scene_near(&scenes, 100.0, 0.20, 0.03), None);
        assert_eq!(scene_near(&scenes, 100.0, 0.0, 0.03), None);
        // The nearer of two close marks.
        assert_eq!(scene_near(&scenes, 100.0, 0.505, 0.03), Some(1));
        assert_eq!(scene_near(&scenes, 100.0, 0.515, 0.03), Some(2));
    }

    #[test]
    fn no_mark_is_near_without_a_length_scenes_or_a_place_on_the_bar() {
        assert_eq!(scene_near(&[], 100.0, 0.5, 0.03), None);
        assert_eq!(scene_near(&[5.0], 0.0, 0.05, 0.03), None);
        assert_eq!(scene_near(&[5.0], 100.0, -1.0, 0.03), None);
        assert_eq!(scene_near(&[5.0], 100.0, 1.5, 0.03), None);
    }

    #[test]
    fn a_mark_at_the_very_end_is_reachable() {
        assert_eq!(scene_near(&[100.0], 100.0, 1.0, 0.03), Some(0));
    }
}
