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

use super::*;
use crate::OverlayVideo as VideoState;
use crate::keymap::{Action, Family, Scope};
use vuna_core::{PlayerCommand, SeekTarget};

/// How long a video must stay on screen before it starts to play while the sequence is moving
/// fast.
pub(super) const SETTLE: Duration = Duration::from_millis(120);
/// The item before a video must have stayed at least this long for the video to start at once.
pub(super) const QUICK: Duration = Duration::from_millis(300);
/// How long the poster is kept for the first frame of a video before the player's picture is
/// shown anyway (a video whose position never moves).
const FIRST_FRAME_WAIT: Duration = Duration::from_millis(1500);
/// Opening in a tab carries the position over unless it is this close to either end.
const KEEP_SECS: f64 = 3.0;

/// The player of the overlay's videos.
pub(super) struct OverlayVideo {
    tab: Tab,
    /// The file mpv was asked to play.
    playing: Option<PathBuf>,
    /// The video on screen and since when.
    seen: Option<(PathBuf, Instant)>,
    /// When the file was handed to mpv.
    started: Option<Instant>,
    /// The position mpv's state had when it first described this file: until it differs, the
    /// state may still be the previous video's and no frame of this one has been shown.
    first_position: Option<f64>,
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

/// What a key does on a video of the overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoKey {
    PlayPause,
    Seek(SeekTarget),
    Volume(f64),
    Mute,
    Frame(bool),
    Speed(bool),
    SpeedNormal,
}

/// The keys of a video tab that work on a video of the overlay, found from the actions the
/// chord has in the video scope, so a key the user moved moves here too. The arrows, Page Up and
/// Down, N and P, Home and End, F and Esc are left to the photo viewer (the sequence, full
/// screen, close): plain Left and Right go to the other item, they do not seek five seconds.
/// J, L and the seek keys of ten and sixty seconds seek, and Space and K pause.
pub fn video_key(actions: &[Action]) -> Option<VideoKey> {
    actions
        .iter()
        .filter(|a| a.scope() == Scope::Video)
        .find_map(|&a| {
            Some(match a {
                Action::PlayPause => VideoKey::PlayPause,
                Action::SeekBack10 => VideoKey::Seek(SeekTarget::Relative(-10.0)),
                Action::SeekForward10 => VideoKey::Seek(SeekTarget::Relative(10.0)),
                Action::SeekBack60 => VideoKey::Seek(SeekTarget::Relative(-60.0)),
                Action::SeekForward60 => VideoKey::Seek(SeekTarget::Relative(60.0)),
                Action::VolumeUp => VideoKey::Volume(5.0),
                Action::VolumeDown => VideoKey::Volume(-5.0),
                Action::Mute => VideoKey::Mute,
                Action::FrameBack => VideoKey::Frame(false),
                Action::FrameForward => VideoKey::Frame(true),
                Action::SpeedDown => VideoKey::Speed(false),
                Action::SpeedUp => VideoKey::Speed(true),
                Action::SpeedNormal => VideoKey::SpeedNormal,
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
        let shown = self.overlay_video_path();
        let rested = self.live_overlay().map_or(QUICK, |o| o.session.rested);
        if self.photo_overlay.is_none() {
            // The overlay is gone: the player goes to the graveyard, where its renderer is freed
            // with GL current.
            if let Some(ov) = self.overlay_video.take() {
                ov.tab.apply(PlayerCommand::Stop);
                ov.tab.set_visible(false);
                self.graveyard.push((Instant::now(), ov.tab));
                self.publish_overlay_video(None);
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
        if let Some(ov) = self.overlay_video.as_mut() {
            ov.tab.set_visible(ov.playing.is_some());
            ov.tab.refresh();
            ov.tab.update_failure();
        }
        self.publish_overlay_video(shown.as_deref());
    }

    fn overlay_video_play(&mut self, path: PathBuf) {
        if self.overlay_video.is_none() {
            match Tab::new(self.ids.next(), self.ui.clone(), self.dirty.clone()) {
                Ok(tab) => {
                    let seen = self.overlay_seen.take();
                    self.overlay_video = Some(OverlayVideo {
                        tab,
                        playing: None,
                        seen,
                        started: None,
                        first_position: None,
                    });
                }
                Err(e) => {
                    tracing::warn!("overlay video: {e}");
                    return;
                }
            }
        }
        let audio = crate::audio_memory::current();
        let stop = self.end_stop().holds();
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        ov.tab.mpv_path = Some(path.clone());
        ov.tab.apply(PlayerCommand::Open {
            path: path.clone(),
            start: Some(0.0),
        });
        ov.tab.apply(PlayerCommand::SetVolume(audio.volume));
        ov.tab.apply(PlayerCommand::SetMute(audio.muted));
        if let Some(p) = ov.tab.player() {
            p.set_stop_at_end(stop);
        }
        ov.playing = Some(path);
        ov.started = Some(Instant::now());
        ov.first_position = None;
        self.poke();
    }

    /// Stops what plays (the sequence moved on, the overlay is closing).
    pub(super) fn overlay_video_stop(&mut self) {
        if let Some(ov) = self.overlay_video.as_mut()
            && ov.playing.take().is_some()
        {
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

    fn publish_overlay_video(&mut self, shown: Option<&Path>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let st = ui.global::<VideoState>();
        let Some(ov) = self
            .overlay_video
            .as_mut()
            .filter(|ov| shown.is_some() && ov.playing.as_deref() == shown)
        else {
            if st.get_live() {
                st.set_live(false);
                st.set_has_frame(false);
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
        st.set_has_frame(current && shown);
        st.set_paused((s.paused && !ov.tab.scrubbing_while_playing()) || s.eof);
        st.set_progress(if d > 0.0 {
            (s.position / d).clamp(0.0, 1.0) as f32
        } else {
            0.0
        });
        st.set_time_text(format!("{} / {}", Clock(s.position), Clock(d)).into());
        st.set_volume(s.volume as f32);
        st.set_muted(s.muted);
    }

    fn overlay_video_apply(&self, cmd: PlayerCommand) {
        if self.overlay_video_live()
            && let Some(ov) = &self.overlay_video
        {
            let muted = ov.tab.state_is_current().then_some(ov.tab.state.muted);
            self.remember_overlay_audio(muted, &cmd);
            ov.tab.apply(cmd);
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
            VideoKey::Volume(d) => self.overlay_video_apply(PlayerCommand::AdjustVolume(d)),
            VideoKey::Mute => self.overlay_video_apply(PlayerCommand::ToggleMute),
            VideoKey::Frame(f) => self.overlay_video_apply(PlayerCommand::FrameStep { forward: f }),
            VideoKey::Speed(f) => self.overlay_video_apply(PlayerCommand::StepSpeed { faster: f }),
            VideoKey::SpeedNormal => self.overlay_video_apply(PlayerCommand::SetSpeed(1.0)),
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

    pub fn overlay_video_set_volume(&self, v: f64) {
        self.overlay_video_apply(PlayerCommand::SetMute(false));
        self.overlay_video_apply(PlayerCommand::SetVolume(v));
    }

    pub fn overlay_video_scrub_press(&mut self, fraction: f32) {
        if self.overlay_video_live()
            && let Some(ov) = &self.overlay_video
        {
            self.scrub.press();
            ov.tab.scrub_begin(f64::from(fraction) * ov.tab.duration());
        }
    }

    pub fn overlay_video_scrub(&mut self, fraction: f32) {
        if self.overlay_video_live()
            && let Some(ov) = &self.overlay_video
            && let Some(f) = self.scrub.drag(fraction, Instant::now())
        {
            ov.tab.scrub(f64::from(f) * ov.tab.duration());
        }
    }

    pub fn overlay_video_commit(&mut self, fraction: f32) {
        if let Some(exact) = self.scrub.release(fraction)
            && let Some(ov) = &self.overlay_video
        {
            ov.tab
                .scrub_end(exact.map(|f| f64::from(f) * ov.tab.duration()));
            super::notify::tick(&self.ui);
        }
    }

    /// The seek bar's text for a position.
    pub fn overlay_video_describe(&self, fraction: f32) -> SharedString {
        let d = self
            .overlay_video
            .as_ref()
            .map_or(0.0, |ov| ov.tab.duration());
        Clock(f64::from(fraction) * d).to_string().into()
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

    #[test]
    fn the_keys_of_a_video_tab_that_apply_and_the_ones_that_do_not() {
        use Action as A;
        assert_eq!(video_key(&[A::PlayPause]), Some(VideoKey::PlayPause));
        assert_eq!(
            video_key(&[A::PhotoNext, A::SeekForward10]),
            Some(VideoKey::Seek(SeekTarget::Relative(10.0)))
        );
        assert_eq!(video_key(&[A::VolumeUp]), Some(VideoKey::Volume(5.0)));
        // Plain arrows stay with the sequence; so do first, last and next video.
        assert_eq!(video_key(&[A::SeekForward5, A::PhotoNext]), None);
        assert_eq!(video_key(&[A::SeekBack5, A::PhotoPrev]), None);
        assert_eq!(video_key(&[A::PhotoNext]), None);
        assert_eq!(video_key(&[A::SeekStart]), None);
        assert_eq!(video_key(&[A::SeekEnd]), None);
        assert_eq!(video_key(&[A::NextVideo]), None);
        assert_eq!(video_key(&[]), None);
    }
}
