//! A video met in the photo overlay's sequence plays in the overlay itself (D-159). It has an
//! mpv of its own, made when the sequence first reaches a video, reused for the next ones and
//! freed with the overlay. It is not a tab: it is not in the strip, not in the library's
//! history, and no key or callback of the tabs reaches it. The video the window shows under a
//! page (a tab playing in the background) is left as it is.
//!
//! A video starts playing as soon as it is on screen, with no poster to press. Only when the
//! sequence is moving fast (the item before it stayed for less than [`QUICK`], as when an arrow
//! key is held) does it wait [`SETTLE`] for the run to end, so a held key does not start one
//! player after another. It stops when the sequence moves on, when the overlay closes, and when
//! it is opened in a tab.

use super::endhold::EndFront;
use super::*;
use crate::codes::{PanelList, SettingsPage};
use crate::keymap::{Action, Family, Scope};
use crate::view;
use crate::{OverlayVideo as VideoState, PhotoState, Strings};
use vuna_core::{PlayerCommand, PlayerState, SeekTarget, TrackKind};

/// How long a video must stay on screen before it starts to play while the sequence is moving
/// fast.
pub(super) const SETTLE: Duration = Duration::from_millis(120);
/// The item before a video must have stayed at least this long for the video to start at once.
pub(super) const QUICK: Duration = Duration::from_millis(300);
/// How long the poster is kept for the first frame of a video before the player's picture is
/// shown anyway (a video whose position never moves).
const FIRST_FRAME_WAIT: Duration = Duration::from_millis(1500);
/// How long the card of a video that would not open stays up in a slideshow before it moves on.
const FAILURE_SHOWN: Duration = Duration::from_secs(2);
/// Opening in a tab carries the position over unless it is this close to either end.
const KEEP_SECS: f64 = 3.0;

/// The player of the overlay's videos.
pub(super) struct OverlayVideo {
    pub(super) tab: Tab,
    /// The file mpv was asked to play.
    playing: Option<PathBuf>,
    /// The video on screen and since when.
    seen: Option<(PathBuf, Instant)>,
    /// When the file was handed to mpv.
    started: Option<Instant>,
    /// The position mpv's state had when it first described this file: until it differs, the
    /// state may still be the previous video's and no frame of this one has been shown.
    first_position: Option<f64>,
    /// The end of the video on screen has been dealt with (see [`ended`]).
    end_handled: bool,
    /// The video on screen has no frame of its own yet and is on its way to one.
    awaiting: bool,
    /// The picture of the video before is kept up until the new one has its first frame.
    carry: bool,
    /// The video has shown a frame of its own: an end of file before that is the previous
    /// file's, not this one's.
    frame_seen: bool,
    /// Whether the last press of the previous button restarted this video (as in a video tab).
    pub(super) previous: std::cell::RefCell<vuna_core::PreviousMemo>,
    /// Where the video the sequence is about to reach starts, when it is not at its saved
    /// position (Shift+P goes to the start of the previous video, as in a video tab).
    next_start: Option<(PathBuf, f64)>,
}

impl OverlayVideo {
    /// The file was handed to mpv (its details came back from the worker): what the sync
    /// remembers about the file before is let go.
    pub(super) fn file_handed(&mut self) {
        self.started = Some(Instant::now());
        self.first_position = None;
        self.end_handled = false;
        self.frame_seen = false;
    }
}

/// What the player has to do about the video on screen.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Nothing,
    Play(PathBuf),
    Stop,
}

/// `shown` is the video on screen, if the item is one; `playing` what the player has; `rested`
/// how long the item before had stayed. A video starts at once after a rest and after [`SETTLE`]
/// in a fast run; the second value is when to look again.
pub(super) fn plan(
    shown: Option<&Path>,
    seen: &mut Option<(PathBuf, Instant)>,
    playing: Option<&Path>,
    rested: Duration,
    now: Instant,
) -> (Step, Option<Duration>) {
    let Some(path) = shown else {
        *seen = None;
        return (
            if playing.is_some() {
                Step::Stop
            } else {
                Step::Nothing
            },
            None,
        );
    };
    if seen.as_ref().is_none_or(|(p, _)| p != path) {
        *seen = Some((path.to_path_buf(), now));
    }
    if playing == Some(path) {
        return (Step::Nothing, None);
    }
    if playing.is_some() {
        return (Step::Stop, Some(Duration::ZERO));
    }
    let since = seen.as_ref().map_or(now, |(_, t)| *t);
    let settle = if rested >= QUICK {
        Duration::ZERO
    } else {
        SETTLE
    };
    let waited = now.saturating_duration_since(since);
    if waited >= settle {
        (Step::Play(path.to_path_buf()), None)
    } else {
        (Step::Nothing, Some(settle - waited))
    }
}

/// Where a video of the overlay starts: a slideshow shows it from its beginning, a video asked
/// for at a position (Shift+P) starts there, and any other comes up where it was left (`None`).
pub(super) fn start_of(
    slideshow: bool,
    wanted: Option<(PathBuf, f64)>,
    path: &Path,
) -> Option<f64> {
    if slideshow {
        return Some(0.0);
    }
    wanted.filter(|(p, _)| p == path).map(|(_, at)| at)
}

/// What one sync of the overlay's player read from mpv's state, taken after the state was
/// refreshed in that very sync (a copy that is a cycle old shows the end a cycle late, and with
/// no change left to wake the next cycle, not before the pointer moves).
#[derive(Debug, Clone, Copy)]
pub(super) struct EndView {
    /// mpv reached the end of the file.
    pub eof: bool,
    /// The state describes the file on screen (see `Tab::state_is_current`).
    pub state_current: bool,
    /// The file has shown a frame of its own, so an end of file is its own.
    pub frame_seen: bool,
}

/// The video has just reached its end: true once per ending. `handled` remembers it and is armed
/// again when playback leaves the end. A state that still describes the file before, or a file
/// that has shown no frame yet, is no end of this one and changes nothing: it must not use up
/// the ending that arrives a moment later.
pub(super) fn observe(view: EndView, handled: &mut bool) -> bool {
    if !(view.state_current && view.frame_seen) {
        return false;
    }
    let ended = view.eof && !*handled;
    *handled = view.eof;
    ended
}

/// Whether mpv is told to stop at the end of the file, where the video waits for a press (the
/// end hold). A slideshow lets it run off its end, and so does a looping video, which starts over.
pub(super) fn stops_at_end(holds: bool, slideshow_on: bool, looping: bool) -> bool {
    holds && !slideshow_on && !looping
}

/// What an ending does to the sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum After {
    Stay,
    /// On to the next item.
    Next,
    /// On to the next item, a photo: the slideshow carries on from there (see
    /// `App::slideshow_start_quiet`).
    NextAndShow,
}

/// Whether the ending moves on to the next item of the sequence: autoplay is on, the video was
/// not held at its end by a seek (D-160), and there is a next item. A photo next starts a
/// slideshow unless one is on already.
pub(super) fn after_end(
    autoplay: bool,
    held: bool,
    has_next: bool,
    next_is_photo: bool,
    slideshow_on: bool,
) -> After {
    if !(autoplay && !held && has_next) {
        After::Stay
    } else if next_is_photo && !slideshow_on {
        After::NextAndShow
    } else {
        After::Next
    }
}

/// A model of the window's global brought up to `rows` in place (see `view::model_for`).
fn set_rows<T: Clone + PartialEq + 'static>(
    current: slint::ModelRc<T>,
    rows: Vec<T>,
    set: impl FnOnce(slint::ModelRc<T>),
) {
    if let Some(model) = view::model_for(current, rows) {
        set(model);
    }
}

/// The bar of a video that is not playing (yet): nothing of the one before is left on it.
fn clear_bar(st: &VideoState<'_>) {
    st.set_progress(0.0);
    st.set_prev_restarts(false);
    st.set_time_text("".into());
    st.set_chapter_title("".into());
    st.set_has_subtitles(false);
    st.set_subtitles_on(false);
    st.set_settings_open(false);
    set_rows(st.get_chapters(), Vec::new(), |m| st.set_chapters(m));
    set_rows(
        st.get_segments(),
        vec![crate::Segment {
            end: 1.0,
            ..crate::Segment::default()
        }],
        |m| st.set_segments(m),
    );
}

/// What a key does on a video of the overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoKey {
    PlayPause,
    Seek(SeekTarget),
    /// Home: the start of the video (a seek, as in a video tab).
    Start,
    /// End: the end of the video, or the end hold's press when it waits there.
    End,
    /// A forward or backward skip of this many seconds: a forward one at the end of the video
    /// is the end hold's press (D-130, D-131).
    Skip(f64),
    Volume(f64),
    Mute,
    Frame(bool),
    Speed(bool),
    SpeedNormal,
    SubtitlesToggle,
    SubtitleTrackNext,
    AudioTrackNext,
    Previous,
}

/// The keys of a video tab that work on a video of the overlay, found from the actions the
/// chord has in the video scope, so a key the user moved moves here too. Page Up and Down, N and
/// P, F and Esc are left to the photo viewer (the sequence, full screen, close). Home and End
/// seek to the start and the end of a video as in a video tab, and move to the first and last
/// item only on a photo (this is not reached then).
/// Left and Right seek five seconds as in a video tab (D-185), and so do J, L and the seek keys
/// of ten and sixty seconds; Space and K pause, and the keys of the subtitles and the audio
/// track work as they do there.
pub fn video_key(actions: &[Action]) -> Option<VideoKey> {
    actions
        .iter()
        .filter(|a| a.scope() == Scope::Video)
        .find_map(|&a| {
            Some(match a {
                Action::PlayPause => VideoKey::PlayPause,
                Action::SeekStart => VideoKey::Start,
                Action::SeekEnd => VideoKey::End,
                Action::SeekBack5 => VideoKey::Skip(-5.0),
                Action::SeekForward5 => VideoKey::Skip(5.0),
                Action::SeekBack10 => VideoKey::Skip(-10.0),
                Action::SeekForward10 => VideoKey::Skip(10.0),
                Action::SeekBack60 => VideoKey::Skip(-60.0),
                Action::SeekForward60 => VideoKey::Skip(60.0),
                Action::VolumeUp => VideoKey::Volume(5.0),
                Action::VolumeDown => VideoKey::Volume(-5.0),
                Action::Mute => VideoKey::Mute,
                Action::FrameBack => VideoKey::Frame(false),
                Action::FrameForward => VideoKey::Frame(true),
                Action::SpeedDown => VideoKey::Speed(false),
                Action::SpeedUp => VideoKey::Speed(true),
                Action::SpeedNormal => VideoKey::SpeedNormal,
                Action::SubtitlesToggle => VideoKey::SubtitlesToggle,
                Action::SubtitleTrackNext => VideoKey::SubtitleTrackNext,
                Action::AudioTrackNext => VideoKey::AudioTrackNext,
                Action::PrevVideo => VideoKey::Previous,
                d if d.family() == Some(Family::SeekPercent) => {
                    VideoKey::Seek(SeekTarget::Percent(f64::from(d.digit()?) * 10.0))
                }
                _ => return None,
            })
        })
}

impl App {
    /// The overlay's player has the video on screen (it plays, or is about to).
    pub fn overlay_video_live(&self) -> bool {
        let (Some(ov), Some(path)) = (&self.overlay_video, self.overlay_video_path()) else {
            return false;
        };
        ov.playing.as_deref() == Some(path.as_path())
    }

    /// The video on screen in the overlay that takes input.
    fn overlay_video_path(&self) -> Option<PathBuf> {
        let o = self.live_overlay()?;
        o.session
            .on_video()
            .then(|| o.session.path().map(Path::to_path_buf))
            .flatten()
    }

    /// The tab whose mpv draws the overlay's video, while it has one to draw (see
    /// `window::video`).
    pub fn overlay_video_tab_mut(&mut self) -> Option<&mut Tab> {
        let ov = self.overlay_video.as_mut()?;
        ov.playing.is_some().then_some(&mut ov.tab)
    }

    /// The overlay viewer's size in logical pixels, as Slint reported it.
    pub fn photo_viewport_size(&self) -> (f32, f32) {
        self.photo_viewport.get()
    }

    /// Every renderer is let go with the window's GL context.
    pub fn overlay_video_drop_renderer(&mut self) {
        if let Some(ov) = self.overlay_video.as_mut() {
            ov.tab.drop_renderer();
        }
    }

    /// In every photo sync: starts and stops the player for the video on screen, and tells the
    /// window what it is doing.
    pub(super) fn overlay_video_sync(&mut self) {
        // The state is read before anything is decided from it: the end of a video is seen in the
        // sync that its last change woke.
        if let Some(ov) = self.overlay_video.as_mut() {
            ov.tab.refresh();
        }
        self.overlay_video_autoplay();
        let shown = self.overlay_video_path();
        let rested = self.live_overlay().map_or(QUICK, |o| o.session.rested);
        if self.photo_overlay.is_none() {
            // The overlay is gone: the player goes to the graveyard, where its renderer is freed
            // with GL current.
            if self.overlay_video.is_some() {
                self.save_position(true);
            }
            if let Some(ov) = self.overlay_video.take() {
                ov.tab.apply(PlayerCommand::Stop);
                ov.tab.set_visible(false);
                self.graveyard.push((Instant::now(), ov.tab));
                self.publish_overlay_video(None, true);
            }
            self.overlay_seen = None;
            return;
        }
        if shown.is_none() && self.overlay_video.is_none() {
            self.overlay_seen = None;
            return;
        }
        let now = Instant::now();
        let (step, again) = match self.overlay_video.as_mut() {
            Some(ov) => plan(
                shown.as_deref(),
                &mut ov.seen,
                ov.playing.as_deref(),
                rested,
                now,
            ),
            None => plan(shown.as_deref(), &mut self.overlay_seen, None, rested, now),
        };
        match step {
            Step::Nothing => {}
            Step::Stop => self.overlay_video_stop(),
            Step::Play(path) => self.overlay_video_play(path),
        }
        if let Some(after) = again {
            let weak = self.ui.clone();
            slint::Timer::single_shot(after + Duration::from_millis(5), move || {
                super::notify::tick(&weak)
            });
        }
        // In a slideshow a video runs off its end, which is what moves the show on: there is no
        // hold to wait out.
        let (holds, slideshow) = (self.end_stop().holds(), self.slideshow_on());
        if let Some(ov) = self.overlay_video.as_mut() {
            // A looping video runs into its end and starts over: nothing to hold (as in a tab).
            if let Some(p) = ov.tab.player() {
                p.set_stop_at_end(stops_at_end(holds, slideshow, ov.tab.sync.looping));
            }
            ov.tab.set_visible(ov.playing.is_some());
            ov.tab.update_failure();
        }
        self.publish_overlay_video(shown.as_deref(), rested >= QUICK);
        let hold = shown.is_some()
            && match &self.overlay_video {
                Some(ov) if ov.playing.is_some() => ov.awaiting,
                _ => rested >= QUICK,
            };
        self.with_photo(|s, _| s.set_hold_for_video(hold));
    }

    /// The video on screen reached its end. In a slideshow the show goes on to the item its order
    /// gives; otherwise, with autoplay on, the sequence goes on to the next item, a photo or a
    /// video (the tab's autoplay, which follows the folder or the playlist, is left alone).
    fn overlay_video_autoplay(&mut self) {
        let autoplay = self.autoplay_on();
        let Some(path) = self.overlay_video_path() else {
            return;
        };
        let show = self.slideshow_waits_for_video();
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        if ov.playing.as_deref() != Some(path.as_path()) {
            return;
        }
        // A video that cannot be opened never ends: the show goes on once the card was seen.
        if show
            && ov.tab.failure.is_some()
            && ov.started.is_some_and(|t| t.elapsed() >= FAILURE_SHOWN)
        {
            self.slideshow_video_ended();
            super::notify::tick(&self.ui);
            return;
        }
        let view = EndView {
            eof: ov.tab.state.eof,
            state_current: ov.tab.state_is_current(),
            frame_seen: ov.frame_seen,
        };
        if !observe(view, &mut ov.end_handled) {
            return;
        }
        // A video held at its end by a seek never ends by itself: if mpv ran off the end anyway
        // it is put back, and nothing moves on.
        let held = ov
            .tab
            .player()
            .is_some_and(|p| p.end_hold_times().is_some());
        if held {
            if let Some(p) = ov.tab.player() {
                p.recover_end_hold();
            }
            return;
        }
        if show {
            self.slideshow_video_ended();
            super::notify::tick(&self.ui);
            return;
        }
        // A slideshow follows when the next item is a photo and something comes after it.
        let (has_next, next_is_photo) = self.live_overlay().map_or((false, false), |o| {
            let next = o.session.list.get(o.session.index + 1);
            (
                next.is_some(),
                o.session.index + 2 < o.session.len()
                    && next.is_some_and(|p| {
                        crate::folder::MediaKind::of(p) == Some(crate::folder::MediaKind::Image)
                    }),
            )
        });
        match after_end(autoplay, held, has_next, next_is_photo, self.slideshow_on()) {
            After::Stay => {}
            After::Next => {
                self.overlay_video_advance(false);
            }
            After::NextAndShow => {
                if self.overlay_video_advance(false) {
                    self.slideshow_start_quiet();
                }
            }
        }
    }

    /// The sequence goes on to the next item by itself or after the end hold. Called from a key
    /// it has to bring the window up to date itself (`photo_moved`); the sync that calls it
    /// goes on to do that.
    pub(super) fn overlay_video_advance(&mut self, from_key: bool) -> bool {
        let (now, fade) = (Instant::now(), self.switch_fade());
        let moved = self
            .with_photo(|s, _| s.go_by(1, now, fade))
            .unwrap_or(false);
        if from_key {
            self.photo_moved(moved);
        } else if moved {
            self.poke();
        }
        moved
    }

    /// What the end-of-video keys act on while the overlay plays a video.
    pub(super) fn overlay_video_front(&self) -> Option<EndFront> {
        if !self.overlay_video_live() {
            return None;
        }
        let ov = self.overlay_video.as_ref()?;
        let st = &ov.tab.state;
        Some(EndFront {
            player: ov.tab.player().cloned()?,
            id: u32::MAX,
            position: st.position,
            duration: st.duration(),
            has_next: self
                .live_overlay()
                .is_some_and(|o| o.session.index + 1 < o.session.len()),
            overlay: true,
        })
    }

    fn overlay_video_play(&mut self, path: PathBuf) {
        if self.overlay_video.is_none() {
            match Tab::new(self.ids.next(), self.ui.clone(), self.dirty.clone()) {
                Ok(mut tab) => {
                    tab.thumbs_to_overlay = true;
                    let seen = self.overlay_seen.take();
                    self.overlay_video = Some(OverlayVideo {
                        tab,
                        playing: None,
                        seen,
                        started: None,
                        first_position: None,
                        end_handled: false,
                        awaiting: false,
                        carry: false,
                        frame_seen: false,
                        previous: Default::default(),
                        next_start: None,
                    });
                }
                Err(e) => {
                    tracing::warn!("overlay video: {e}");
                    return;
                }
            }
        }
        let audio = crate::audio_memory::current();
        let slideshow = self.slideshow_on();
        let stop = self.end_stop().holds() && !slideshow;
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        // A slideshow shows a video from its start; otherwise it comes up where it was left.
        let start = start_of(slideshow, ov.next_start.take(), &path);
        ov.tab.apply(PlayerCommand::SetVolume(audio.volume));
        ov.tab.apply(PlayerCommand::SetMute(audio.muted));
        if let Some(p) = ov.tab.player() {
            p.set_stop_at_end(stop);
        }
        ov.playing = Some(path.clone());
        ov.file_handed();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<VideoState>().set_thumbnail_ready(false);
        }
        // The details (fingerprint, resume point, chapters, favorite scenes, the folder's speed)
        // are looked up as for a tab, and the file goes to mpv when they are in.
        self.start_open_in(Slot::Overlay, &path, start, false);
        self.poke();
    }

    /// Stops what plays (the sequence moved on, the overlay is closing).
    pub(super) fn overlay_video_stop(&mut self) {
        // Where the video was left is saved (and enters the history) before it is let go.
        if self
            .overlay_video
            .as_ref()
            .is_some_and(|ov| ov.playing.is_some())
        {
            self.save_position(true);
        }
        if let Some(ov) = self.overlay_video.as_mut()
            && ov.playing.take().is_some()
        {
            // A file still being looked at is not handed to mpv after the stop.
            ov.tab.opening = None;
            ov.tab.apply(PlayerCommand::Stop);
            ov.tab.mpv_path = None;
            ov.tab.set_visible(false);
        }
    }

    /// The position the video on screen is at, for a tab it is moved to.
    fn overlay_video_position(&self) -> Option<f64> {
        let ov = self.overlay_video.as_ref()?;
        let st = &ov.tab.state;
        let d = st.duration();
        (ov.tab.state_is_current()
            && d > 0.0
            && st.position > KEEP_SECS
            && st.position < d - KEEP_SECS)
            .then_some(st.position)
    }

    /// `quick`: the video on screen starts at once, so the picture before it is kept up until its
    /// first frame (see `Session::set_hold_for_video`).
    fn publish_overlay_video(&mut self, shown: Option<&Path>, quick: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let autoplay = self.autoplay_on();
        let st = ui.global::<VideoState>();
        if st.get_autoplay() != autoplay {
            st.set_autoplay(autoplay);
        }
        let Some(ov) = self
            .overlay_video
            .as_mut()
            .filter(|ov| shown.is_some() && ov.playing.as_deref() == shown)
        else {
            // Going from one video to the next, the last frame of the first stays up until the
            // next has one (the texture keeps it).
            let carry = quick && shown.is_some() && st.get_live() && st.get_has_frame();
            if let Some(ov) = self.overlay_video.as_mut() {
                ov.carry = carry;
                ov.awaiting = false;
            }
            if st.get_live() {
                if !carry {
                    st.set_live(false);
                    st.set_has_frame(false);
                }
                clear_bar(&st);
            }
            st.set_fail_kind(0);
            return;
        };
        match &ov.tab.failure {
            Some((path, kind)) => {
                st.set_fail_name(crate::folder::file_name(path).into());
                st.set_fail_kind(kind.code());
            }
            None => st.set_fail_kind(0),
        }
        let current = ov.tab.state_is_current() && ov.tab.state.duration() > 0.0;
        if current && ov.first_position.is_none() {
            ov.first_position = Some(ov.tab.state.position);
        }
        let s = &ov.tab.state;
        let d = s.duration();
        st.set_live(true);
        // The poster stays until mpv has shown a frame of its own (the position moves on with the
        // first one), else the texture still holds the last video's picture or nothing.
        // Mpv's state describes the previous file for a moment, so a position only counts once it
        // has changed since the state first spoke of this file.
        let moved = s.position > 0.0 && ov.first_position.is_some_and(|p| p != s.position);
        let shown = moved || ov.started.is_none_or(|t| t.elapsed() > FIRST_FRAME_WAIT);
        let first = current && shown;
        if first {
            ov.carry = false;
            ov.frame_seen = true;
        }
        ov.awaiting = !first && ov.tab.failure.is_none();
        st.set_has_frame(first || ov.carry);
        // The state describes the file before for a moment: its position, its end and its
        // pause are not shown as this one's until its own first frame is there.
        let fresh = first;
        st.set_prev_restarts(
            fresh
                && ov.playing.as_deref().is_some_and(|p| {
                    ov.previous.borrow().peek(p, s.position, Instant::now())
                        == vuna_core::PreviousPress::Restart
                }),
        );
        st.set_paused(fresh && ((s.paused && !ov.tab.scrubbing_while_playing()) || s.eof));
        // A file that would not open shows no time: the numbers are the previous file's.
        let (position, duration) = if ov.tab.failure.is_some() || !fresh {
            (0.0, 0.0)
        } else {
            (s.position, d)
        };
        st.set_progress(if duration > 0.0 {
            (position / duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        });
        st.set_time_text(format!("{} / {}", Clock(position), Clock(duration)).into());
        st.set_volume(s.volume as f32);
        st.set_muted(s.muted);

        // What the bar and its menus say. The state describes another file for a moment after a
        // new one is chosen: it is not read from then.
        let none = PlayerState::default();
        let current = ov.tab.state_is_current();
        let described = if current { s } else { &none };
        let (library, favorites) = if current {
            (
                ov.tab.bookmarks.as_slice(),
                ov.tab.favorite_scenes.as_slice(),
            )
        } else {
            (&[][..], &[][..])
        };
        let strings = ui.global::<Strings>();
        let markers = crate::tab::chapter_markers(&described.chapters, library);
        let labels = crate::tab::marker_labels(&markers, &strings.get_chapter());
        let subs_on =
            described.selected(TrackKind::Subtitle).is_some() && described.subtitle_visible;
        st.set_chapter_title(
            view::marker_title(&markers, &labels, described.position)
                .unwrap_or_default()
                .into(),
        );
        st.set_loop_file(ov.tab.sync.looping);
        st.set_has_subtitles(described.tracks_of(TrackKind::Subtitle).next().is_some());
        st.set_subtitles_on(subs_on);
        set_rows(
            st.get_segments(),
            view::segments(described.duration(), &markers),
            |m| st.set_segments(m),
        );
        set_rows(
            st.get_favorite_marks(),
            view::favorite_marks(described.duration(), favorites),
            |m| st.set_favorite_marks(m),
        );
        let playing_at = view::current_marker(&markers, described.position);
        // The start frames of the chapters are made while the list is on show, as in a tab.
        let duration = Some(described.duration()).filter(|d| *d > 0.0);
        let wanted: Vec<crate::chapter_thumbs::Wanted> = markers
            .iter()
            .enumerate()
            .map(|(i, m)| crate::chapter_thumbs::Wanted {
                time: m.time,
                chapter: Some(markers.get(i + 1).map(|next| next.time).or(duration)),
            })
            .collect();
        let listed = ui.global::<PhotoState>().get_panel_open()
            && PanelList::from_i32(st.get_panel_tab()) == Some(PanelList::Chapters);
        let order: Option<Vec<usize>> = listed.then(|| (0..wanted.len()).collect());
        let frames = ov.tab.chapter_frames(&wanted, order.as_deref());
        let rows = view::chapter_items(&markers, labels, playing_at, frames);
        set_rows(st.get_chapters(), rows, |m| st.set_chapters(m));
        let menu = view::settings_menu(
            described,
            &strings,
            crate::app::ui_is_japanese(&ui),
            subs_on,
        );
        st.set_speed_value(menu.speed_value.into());
        st.set_audio_value(menu.audio_value.into());
        st.set_subtitle_value(menu.subtitle_value.into());
        set_rows(st.get_speed_items(), menu.speeds, |m| st.set_speed_items(m));
        set_rows(st.get_audio_items(), menu.audio_items, |m| {
            st.set_audio_items(m)
        });
        set_rows(st.get_subtitle_items(), menu.subtitle_items, |m| {
            st.set_subtitle_items(m)
        });
    }

    fn overlay_video_apply(&self, cmd: PlayerCommand) {
        if self.overlay_video_live() {
            self.apply_to(Slot::Overlay, cmd);
            super::notify::tick(&self.ui);
        }
    }

    /// A key of a video tab on a video of the overlay. False when the overlay has no video
    /// playing (the photo viewer then has the key).
    pub fn overlay_video_run(&mut self, key: VideoKey) -> bool {
        if !self.overlay_video_live() {
            return false;
        }
        match key {
            VideoKey::PlayPause => self.overlay_video_toggle(),
            VideoKey::Seek(t) => self.overlay_video_apply(PlayerCommand::Seek(t)),
            VideoKey::Start => {
                self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)))
            }
            VideoKey::End => {
                if !self.forward_key_at_end() {
                    self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Percent(100.0)));
                }
            }
            VideoKey::Skip(secs) => {
                if secs < 0.0 || !self.forward_key_at_end() {
                    self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Relative(secs)));
                }
            }
            VideoKey::Volume(d) => self.overlay_video_apply(PlayerCommand::AdjustVolume(d)),
            VideoKey::Mute => self.overlay_video_apply(PlayerCommand::ToggleMute),
            VideoKey::Frame(f) => self.overlay_video_apply(PlayerCommand::FrameStep { forward: f }),
            VideoKey::Speed(f) => self.overlay_video_apply(PlayerCommand::StepSpeed { faster: f }),
            VideoKey::SpeedNormal => self.overlay_video_apply(PlayerCommand::SetSpeed(1.0)),
            VideoKey::SubtitlesToggle => self.overlay_video_apply(PlayerCommand::ToggleSubtitle),
            VideoKey::SubtitleTrackNext => self.overlay_video_apply(PlayerCommand::CycleSubtitle),
            VideoKey::AudioTrackNext => self.overlay_video_apply(PlayerCommand::CycleAudio),
            VideoKey::Previous => self.overlay_video_previous_item(),
        }
        self.poke();
        true
    }

    /// "Show in the file manager" on the card of a video that could not be opened.
    pub fn overlay_video_reveal_failed(&self) {
        if let Some(ov) = &self.overlay_video
            && let Some((path, _)) = &ov.tab.failure
        {
            self.reveal_file_or_folder(path);
        }
    }

    pub fn overlay_video_toggle(&self) {
        self.overlay_video_apply(PlayerCommand::TogglePause);
    }

    pub fn overlay_video_mute(&self) {
        self.overlay_video_apply(PlayerCommand::ToggleMute);
    }

    /// The previous button on a video of the overlay, as in a video tab (see
    /// `vuna_core::PreviousMemo`): back to the start, and a press soon after that on to the
    /// previous item.
    pub fn overlay_video_previous(&mut self) {
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        let Some(video) = ov.playing.clone() else {
            return;
        };
        let effect = ov
            .previous
            .borrow_mut()
            .press(&video, ov.tab.state.position, Instant::now());
        match effect {
            vuna_core::PreviousPress::Restart => {
                self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
                // The restart is not a seek by the user: keep what `press` remembered.
                if let Some(ov) = self.overlay_video.as_mut() {
                    ov.previous
                        .borrow_mut()
                        .note_restart(&video, Instant::now());
                }
            }
            vuna_core::PreviousPress::PreviousVideo => self.overlay_video_previous_item(),
        }
    }

    /// Shift+P: always the previous item of the sequence (the start of this video when there
    /// is none before it).
    pub fn overlay_video_previous_item(&mut self) {
        if let Some(ov) = self.overlay_video.as_mut() {
            ov.previous.borrow_mut().forget();
        }
        if self.photo_step_moved(-1) {
            // A video reached this way starts from its beginning, as in a video tab.
            let reached = self.overlay_video_path();
            if let (Some(ov), Some(path)) = (self.overlay_video.as_mut(), reached) {
                ov.next_start = Some((path, 0.0));
            }
        } else {
            self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Absolute(0.0)));
        }
    }

    pub fn overlay_video_toggle_subtitles(&self) {
        self.overlay_video_apply(PlayerCommand::ToggleSubtitle);
    }

    /// The gear menu's loop switch: the video on screen repeats from its start, which also
    /// frees it from the hold at its end.
    pub fn overlay_video_toggle_loop(&mut self) {
        let stop = self.end_stop().holds();
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        let on = !ov.tab.sync.looping;
        ov.tab.apply(PlayerCommand::SetLoop(on));
        ov.tab.sync.looping = on;
        if let Some(p) = ov.tab.player() {
            p.set_stop_at_end(stop && !on);
        }
        self.poke();
    }

    /// The autoplay switch of the bar is the setting of the video tab's (every window follows).
    pub fn overlay_video_toggle_autoplay(&mut self) {
        self.set_autoplay(!self.autoplay_on());
    }

    /// An item of the gear menu: the same commands as in the video tab's.
    pub fn overlay_video_settings_pick(&self, page: i32, index: i32) {
        if let Some(ov) = &self.overlay_video
            && let Some(page) = SettingsPage::from_i32(page)
        {
            for cmd in view::settings_commands(page, index.max(0) as usize, &ov.tab.state) {
                self.overlay_video_apply(cmd);
            }
        }
        self.ui()
            .global::<VideoState>()
            .set_settings_page(SettingsPage::Main.to_i32());
    }

    /// The gear menu is open (Esc puts it away before anything else).
    pub fn overlay_video_settings_open(&self) -> bool {
        self.ui().global::<VideoState>().get_settings_open()
    }

    pub fn overlay_video_close_settings(&self) {
        self.ui().global::<VideoState>().set_settings_open(false);
    }

    /// The up next and chapter buttons of the bar: the viewer has one list beside the picture,
    /// which shows the one asked for. The button of the list that is shown closes it.
    pub fn overlay_video_toggle_list(&mut self, tab: i32) {
        let ui = self.ui();
        let open = ui.global::<PhotoState>().get_panel_open();
        if open && ui.global::<VideoState>().get_panel_tab() == tab {
            self.photo_toggle_panel();
        } else {
            self.overlay_video_open_list(tab);
        }
    }

    /// The chapter list is shown (the chapter beside the time).
    pub fn overlay_video_open_list(&mut self, tab: i32) {
        let ui = self.ui();
        if !ui.global::<PhotoState>().get_panel_open() {
            self.photo_toggle_panel();
        }
        let tab = PanelList::from_i32(tab).map_or(0, PanelList::to_i32);
        ui.global::<VideoState>().set_panel_tab(tab);
    }

    /// A row of the chapter list: the video seeks to that chapter.
    pub fn overlay_video_pick_chapter(&self, index: i32) {
        let Some(ov) = &self.overlay_video else {
            return;
        };
        let markers = ov.tab.markers();
        if let Some(m) = markers.get(index.max(0) as usize) {
            self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Absolute(m.time)));
        }
    }

    pub fn overlay_video_set_volume(&self, v: f64) {
        self.overlay_video_apply(PlayerCommand::SetMute(false));
        self.overlay_video_apply(PlayerCommand::SetVolume(v));
    }

    /// The pointer is over the seek bar (or drags on it): the frame at that position is asked
    /// of the preview player, and lands in the bar's small window (as in a video tab).
    pub fn overlay_video_seek_hover(&mut self, fraction: f32) {
        if self.overlay_video_live() {
            self.seek_hover(fraction);
        }
    }

    pub fn overlay_video_scrub_press(&mut self, fraction: f32) {
        if !self.overlay_video_live() {
            return;
        }
        if let Some(ov) = &self.overlay_video {
            ov.previous.borrow_mut().forget();
        }
        self.scrub_press(fraction);
    }

    pub fn overlay_video_scrub(&mut self, fraction: f32) {
        if self.overlay_video_live() {
            self.scrub(fraction);
        }
    }

    pub fn overlay_video_commit(&mut self, fraction: f32) {
        if self.overlay_video_live() {
            self.scrub_release(fraction);
            super::notify::tick(&self.ui);
        } else {
            self.scrub.release(fraction);
        }
    }

    /// The seek bar's text for a position: "0:34 · Middle part".
    pub fn overlay_video_describe(&self, fraction: f32) -> SharedString {
        match &self.overlay_video {
            Some(ov) => self.describe_in(&ov.tab, fraction),
            None => SharedString::new(),
        }
    }

    /// The overlay's video as a menu target: what is playing, at the playhead.
    pub(super) fn overlay_video_target(&self) -> Option<super::menu::Target> {
        if !self.overlay_video_live() {
            return None;
        }
        let ov = self.overlay_video.as_ref()?;
        Some(super::menu::Target::Video {
            time: ov.tab.state.position,
            path: ov.tab.path.clone().or_else(|| self.overlay_video_path()),
            overlay: true,
        })
    }

    /// The seek bar's text for a favorite scene: "0:34 · Name".
    pub fn overlay_video_describe_favorite(&self, index: usize) -> SharedString {
        match &self.overlay_video {
            Some(ov) => self.describe_favorite_of(&ov.tab, index),
            None => SharedString::new(),
        }
    }

    /// A star on the seek bar was clicked: the video seeks to that scene and plays.
    pub fn overlay_video_jump_favorite(&mut self, index: usize) {
        let Some(time) = self
            .overlay_video
            .as_ref()
            .and_then(|ov| ov.tab.favorite_scenes.get(index))
            .map(|f| f.time)
        else {
            return;
        };
        self.overlay_video_apply(PlayerCommand::Seek(SeekTarget::Absolute(time)));
        self.overlay_video_apply(PlayerCommand::Play);
    }

    /// Enter, the button and the menu on a video: it opens in a tab of its own, in front, from
    /// where it was, and the overlay is put away (and with it the sound). False when no video is
    /// on screen.
    pub fn viewer_play_video(&mut self) -> bool {
        let Some(path) = self
            .front_session()
            .filter(|s| s.on_video())
            .and_then(|s| s.path().map(Path::to_path_buf))
        else {
            return false;
        };
        if self.refuse_unopenable(&path) {
            return true;
        }
        let at = self.overlay_video_position();
        if self.photo_overlay.is_some() && !self.begin_close_overlay() {
            return true;
        }
        self.overlay_video_stop();
        self.stop_preview();
        self.open_in_new_tab(&path);
        if let Some(at) = at
            && let Some(tab) = self.tabs.get(self.active)
            && tab.opening.as_deref() == Some(path.as_path())
        {
            self.pending_start = Some((tab.id, at));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const LONG: Duration = Duration::from_secs(5);

    #[test]
    fn a_video_of_the_overlay_comes_up_where_it_was_left_unless_asked_otherwise() {
        let a = Path::new("/v/a.mp4");
        let asked = Some((PathBuf::from("/v/a.mp4"), 0.0));
        assert_eq!(start_of(false, None, a), None);
        assert_eq!(start_of(false, asked.clone(), a), Some(0.0));
        // The request was for another video.
        assert_eq!(start_of(false, asked.clone(), Path::new("/v/b.mp4")), None);
        // A slideshow shows a video from its beginning.
        assert_eq!(start_of(true, None, a), Some(0.0));
        assert_eq!(start_of(true, asked, a), Some(0.0));
    }

    #[test]
    fn a_video_reached_after_a_rest_starts_at_once() {
        let t0 = Instant::now();
        let mut seen = None;
        let p = Path::new("/a/1.mp4");
        assert_eq!(
            plan(Some(p), &mut seen, None, LONG, t0),
            (Step::Play(p.to_path_buf()), None)
        );
    }

    #[test]
    fn in_a_fast_run_a_video_starts_after_it_has_stayed_and_not_before() {
        let t0 = Instant::now();
        let mut seen = None;
        let p = Path::new("/a/1.mp4");
        let fast = ms(40);
        assert_eq!(
            plan(Some(p), &mut seen, None, fast, t0),
            (Step::Nothing, Some(SETTLE))
        );
        let (step, again) = plan(Some(p), &mut seen, None, fast, t0 + ms(50));
        assert_eq!((step, again), (Step::Nothing, Some(SETTLE - ms(50))));
        let (step, _) = plan(Some(p), &mut seen, None, fast, t0 + SETTLE);
        assert_eq!(step, Step::Play(p.to_path_buf()));
    }

    #[test]
    fn running_through_videos_starts_none_of_them() {
        let t0 = Instant::now();
        let mut seen = None;
        for i in 0..20u64 {
            let p = PathBuf::from(format!("/a/{i}.mp4"));
            let (step, _) = plan(Some(&p), &mut seen, None, ms(80), t0 + ms(i * 80));
            assert_eq!(step, Step::Nothing, "video {i}");
        }
    }

    #[test]
    fn moving_on_stops_the_one_playing_and_a_photo_stops_it_too() {
        let t0 = Instant::now();
        let (a, b) = (Path::new("/a/1.mp4"), Path::new("/a/2.mp4"));
        let mut seen = Some((a.to_path_buf(), t0));
        assert_eq!(
            plan(Some(a), &mut seen, Some(a), LONG, t0 + ms(900)).0,
            Step::Nothing
        );
        assert_eq!(
            plan(Some(b), &mut seen, Some(a), ms(100), t0 + ms(1000)).0,
            Step::Stop
        );
        // Once stopped, the next one waits its moment from when it came.
        assert_eq!(
            plan(Some(b), &mut seen, None, ms(100), t0 + ms(1050)).0,
            Step::Nothing
        );
        assert_eq!(
            plan(Some(b), &mut seen, None, ms(100), t0 + ms(1000) + SETTLE).0,
            Step::Play(b.to_path_buf())
        );
        assert_eq!(
            plan(None, &mut seen, Some(b), LONG, t0 + ms(3000)).0,
            Step::Stop
        );
        assert!(seen.is_none());
        assert_eq!(
            plan(None, &mut seen, None, LONG, t0 + ms(3100)).0,
            Step::Nothing
        );
    }

    fn view(eof: bool, state_current: bool, frame_seen: bool) -> EndView {
        EndView {
            eof,
            state_current,
            frame_seen,
        }
    }

    #[test]
    fn an_ending_counts_once_and_only_for_the_file_it_belongs_to() {
        let mut handled = false;
        assert!(observe(view(true, true, true), &mut handled));
        // It stays the one ending until playback leaves the end.
        assert!(!observe(view(true, true, true), &mut handled));
        assert!(!observe(view(false, true, true), &mut handled));
        assert!(observe(view(true, true, true), &mut handled));
    }

    #[test]
    fn an_end_of_file_of_the_file_before_does_not_use_up_the_ending_of_this_one() {
        // A short video: mpv's state still says "end of file" from the file before, or says it
        // before a frame of this one was shown. Neither is an ending, and neither may mark it as
        // dealt with, or the real end that follows would be missed (the show would not go on).
        let mut handled = false;
        assert!(!observe(view(true, false, false), &mut handled));
        assert!(!observe(view(true, false, true), &mut handled));
        assert!(!observe(view(true, true, false), &mut handled));
        assert!(!handled);
        assert!(observe(view(true, true, true), &mut handled));
    }

    #[test]
    fn an_end_of_file_that_arrives_late_is_seen_in_the_sync_that_reads_it() {
        // The sync reads the state first and decides after: a copy taken before the read still
        // says "playing" (the cycle before), the copy after says "ended", and the ending counts
        // in the cycle of the second, not one later.
        let mut handled = false;
        let before_read = view(false, true, true);
        let after_read = view(true, true, true);
        assert!(!observe(before_read, &mut handled));
        assert!(observe(after_read, &mut handled));
        assert!(!observe(after_read, &mut handled));
    }

    #[test]
    fn an_ending_goes_on_with_autoplay_unless_held_or_last() {
        assert_eq!(after_end(true, false, true, false, false), After::Next);
        assert_eq!(after_end(false, false, true, false, false), After::Stay);
        assert_eq!(after_end(true, true, true, true, false), After::Stay);
        assert_eq!(after_end(true, false, false, false, false), After::Stay);
    }

    #[test]
    fn a_looping_video_or_a_slideshow_is_not_stopped_at_its_end() {
        assert!(stops_at_end(true, false, false));
        assert!(!stops_at_end(false, false, false));
        assert!(!stops_at_end(true, true, false));
        // The loop the person switched on is not overwritten by the hold on the next sync.
        assert!(!stops_at_end(true, false, true));
    }

    #[test]
    fn a_photo_after_a_video_starts_a_slideshow_unless_one_is_on() {
        assert_eq!(
            after_end(true, false, true, true, false),
            After::NextAndShow
        );
        assert_eq!(after_end(true, false, true, true, true), After::Next);
        // Autoplay off, or the end held: no slideshow either.
        assert_eq!(after_end(false, false, true, true, false), After::Stay);
        assert_eq!(after_end(true, true, true, true, false), After::Stay);
    }

    #[test]
    fn the_subtitle_and_audio_keys_of_a_video_tab_work_on_the_overlay_video() {
        use Action as A;
        assert_eq!(
            video_key(&[A::SubtitlesToggle]),
            Some(VideoKey::SubtitlesToggle)
        );
        assert_eq!(
            video_key(&[A::SubtitleTrackNext]),
            Some(VideoKey::SubtitleTrackNext)
        );
        assert_eq!(
            video_key(&[A::AudioTrackNext]),
            Some(VideoKey::AudioTrackNext)
        );
    }

    #[test]
    fn the_keys_of_a_video_tab_that_apply_and_the_ones_that_do_not() {
        use Action as A;
        assert_eq!(video_key(&[A::PlayPause]), Some(VideoKey::PlayPause));
        assert_eq!(
            video_key(&[A::PhotoNext, A::SeekForward10]),
            Some(VideoKey::Skip(10.0))
        );
        assert_eq!(video_key(&[A::VolumeUp]), Some(VideoKey::Volume(5.0)));
        // The plain arrows seek five seconds as in a video tab, whichever order the keymap
        // lists the photo action in.
        assert_eq!(
            video_key(&[A::SeekForward5, A::PhotoNext]),
            Some(VideoKey::Skip(5.0))
        );
        assert_eq!(
            video_key(&[A::PhotoPrev, A::SeekBack5]),
            Some(VideoKey::Skip(-5.0))
        );
        // Home and End seek the video as in a video tab, whichever order the keymap lists the
        // photo's first and last item in.
        assert_eq!(video_key(&[A::SeekStart]), Some(VideoKey::Start));
        assert_eq!(video_key(&[A::SeekEnd]), Some(VideoKey::End));
        assert_eq!(
            video_key(&[A::PhotoFirst, A::SeekStart]),
            Some(VideoKey::Start)
        );
        assert_eq!(video_key(&[A::PhotoLast, A::SeekEnd]), Some(VideoKey::End));
        // Photo-only keys, and next video, stay with the sequence.
        assert_eq!(video_key(&[A::PhotoNext]), None);
        assert_eq!(video_key(&[A::PhotoPrev]), None);
        assert_eq!(video_key(&[A::PhotoFirst]), None);
        assert_eq!(video_key(&[A::PhotoLast]), None);
        assert_eq!(video_key(&[A::NextVideo]), None);
        assert_eq!(video_key(&[]), None);
    }
}
