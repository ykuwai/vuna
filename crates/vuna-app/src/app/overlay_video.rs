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
use super::video_session::{
    EndAction, EndView, NextKind, QUICK, Step, end_action, plan, start_of, stops_at_end,
};
use super::*;
use crate::codes::{PanelList, SettingsPage};
use crate::view;
use crate::{PhotoState, Strings, VideoView as VideoState};
use vuna_core::{PlayerCommand, PlayerState, SeekTarget};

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
        self.tab.end.rearm();
        self.frame_seen = false;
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
    view::set_rows(st.get_chapters(), Vec::new(), |m| st.set_chapters(m));
    view::set_rows(
        st.get_segments(),
        vec![crate::Segment {
            end: 1.0,
            ..crate::Segment::default()
        }],
        |m| st.set_segments(m),
    );
}

impl App {
    /// The overlay's player has the video on screen (it plays, or is about to).
    pub fn overlay_video_live(&self) -> bool {
        let (Some(ov), Some(path)) = (&self.overlay_video, self.overlay_video_path()) else {
            return false;
        };
        ov.playing.as_deref() == Some(path.as_path())
    }

    /// A file was renamed in vuna: the video over the page that plays it goes on with it under its
    /// new name, without stopping (the file mpv has open is the same file, so nothing is opened
    /// again and its picture, place and pause stay). On Windows it was stopped before the rename
    /// (`move_file`) and the sequence opens it again.
    pub(super) fn overlay_video_renamed(&mut self, old: &Path, new: &Path) {
        let swap = |p: &mut PathBuf| {
            if p == old {
                *p = new.to_path_buf();
            }
        };
        if let Some((p, _)) = self.overlay_seen.as_mut() {
            swap(p);
        }
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        if let Some(p) = ov.playing.as_mut() {
            swap(p);
        }
        if let Some((p, _)) = ov.seen.as_mut() {
            swap(p);
        }
        if let Some((p, _)) = ov.next_start.as_mut() {
            swap(p);
        }
        if ov.tab.path.as_deref() == Some(old) {
            ov.tab.path = Some(new.to_path_buf());
            ov.tab.title_override = Some(crate::folder::stem_title(new));
        }
        // `mpv_path` stays the name mpv opened the file by, which its state goes on reporting
        // (see `Tab::state_is_current`); what is recorded of it uses the new one.
        ov.tab.mpv_file_renamed(old, new);
    }

    /// The video on screen in the overlay that takes input.
    pub fn overlay_video_path(&self) -> Option<PathBuf> {
        let o = self.live_overlay()?;
        o.session
            .on_video()
            .then(|| o.session.path().map(Path::to_path_buf))
            .flatten()
    }

    /// The name of the video playing over a page, as a video tab names itself: for the window's
    /// title and the full screen's.
    pub fn overlay_video_title(&self) -> Option<String> {
        if !self.overlay_video_live() {
            return None;
        }
        self.overlay_video.as_ref().map(|ov| ov.tab.label())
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
    /// gives; otherwise `end_action` decides, as it does for a tab: the queue first, then, with
    /// autoplay on, the next item of the sequence, a photo or a video (the tab's autoplay, which
    /// follows the folder or the playlist, is left alone).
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
        if !ov.tab.end.observe(view) {
            return;
        }
        let held = super::endhold::recover_if_held(&ov.tab);
        let looping = ov.tab.sync.looping;
        if show && !held {
            self.slideshow_video_ended();
            super::notify::tick(&self.ui);
            return;
        }
        let action = end_action(
            autoplay,
            held,
            looping,
            self.slideshow_on(),
            !self.queue.is_empty(),
            self.overlay_next_kind(),
        );
        self.overlay_video_go(action, false);
    }

    /// What follows the item on screen in the viewer's sequence.
    pub(super) fn overlay_next_kind(&self) -> NextKind {
        let Some(o) = self.live_overlay() else {
            return NextKind::None;
        };
        let Some(next) = o.session.list.get(o.session.index + 1) else {
            return NextKind::None;
        };
        if crate::folder::MediaKind::of(next) != Some(crate::folder::MediaKind::Image) {
            NextKind::Video
        } else if o.session.index + 2 < o.session.len() {
            NextKind::Photo
        } else {
            NextKind::LastPhoto
        }
    }

    /// Carries out what an ending (or a press at the end) decided. `from_key`: a key asked, so
    /// the window is brought up to date here.
    pub(super) fn overlay_video_go(&mut self, action: EndAction, from_key: bool) {
        match action {
            EndAction::Stay => {}
            EndAction::GoQueued => {
                self.overlay_play_queued(from_key);
            }
            EndAction::GoNext => {
                self.overlay_video_advance(from_key);
            }
            EndAction::GoNextAndShow => {
                if self.overlay_video_advance(from_key) {
                    self.slideshow_start_quiet();
                }
            }
        }
    }

    /// The first video of the queue plays in the viewer, put right after the item on screen (the
    /// queue is the window's, D-017, and a video over a page is the next page of the tab, so it
    /// goes on in the same place). Videos on a volume that is out stay queued.
    pub fn overlay_play_queued(&mut self, from_key: bool) -> bool {
        let Some(next) = self.take_queued() else {
            return false;
        };
        let now = Instant::now();
        let moved = self.with_photo(|s, _| s.adopt(&next, now)).unwrap_or(false);
        if from_key {
            self.photo_moved(moved);
        } else if moved {
            self.poke();
        }
        moved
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
            has_next: !self.queue.is_empty()
                || self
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
        let stop = stops_at_end(self.end_stop().holds(), slideshow, false);
        // A play page come back to says where it was left (`play_page`).
        let stashed = self.take_play_start(&path);
        let Some(ov) = self.overlay_video.as_mut() else {
            return;
        };
        // A slideshow shows a video from its start; otherwise it comes up where it was left.
        let asked = ov
            .next_start
            .take()
            .or_else(|| self.photo_overlay.as_mut().and_then(|o| o.start.take()));
        let asked = asked.or(stashed);
        let start = start_of(slideshow, asked, &path);
        ov.tab.apply_local(PlayerCommand::SetVolume(audio.volume));
        ov.tab.apply_local(PlayerCommand::SetMute(audio.muted));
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
        // A mini player's video put away paused comes back paused.
        let paused = self.take_play_paused(&path);
        self.start_open_in(Slot::Overlay, &path, start, paused);
        // The page's video is the one that plays: a tab's video playing unseen waits. Not for
        // the mini player's video coming back into the corner (`park_mini`): the tab's video the
        // user went on playing meanwhile is left alone.
        if !paused && self.play_page_shown() {
            self.pause_tab_videos();
        }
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
            self.patch_layer_card();
        }
        if let Some(ov) = self.overlay_video.as_mut()
            && ov.playing.take().is_some()
        {
            // A file still being looked at is not handed to mpv after the stop.
            ov.tab.opening = None;
            ov.tab.apply(PlayerCommand::Stop);
            ov.tab.set_mpv_path(None);
            ov.tab.set_visible(false);
        }
    }

    /// A video that was a layer over the page in front stops: the page's cards show how far it
    /// got, and nothing else on the page is read again (see `HomeData::patch_playback`).
    fn patch_layer_card(&mut self) {
        if !self.photo_overlay.as_ref().is_some_and(|o| o.layered) {
            return;
        }
        let Some(ov) = self.overlay_video.as_ref() else {
            return;
        };
        let (Some(path), st) = (ov.playing.clone(), &ov.tab.state) else {
            return;
        };
        let (position, duration) = (st.position, st.duration());
        let changed = self.home.locked().patch_playback(&path, position, duration);
        if changed {
            self.poke();
        }
    }

    /// The position the video on screen is at, for a tab it is moved to.
    pub(super) fn overlay_video_position(&self) -> Option<f64> {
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
            // The overlay is fading out over the page: the last frame stays on it until it is
            // gone, instead of falling back to the poster (a jump to the video's first picture).
            let fading = self
                .photo_overlay
                .as_ref()
                .is_some_and(|o| !o.life.accepts_input());
            if st.get_live() && !fading {
                if !carry {
                    st.set_live(false);
                    st.set_has_frame(false);
                }
                clear_bar(&st);
            }
            st.set_fail_kind(0);
            return;
        };
        let current = ov.tab.state_is_current() && ov.tab.state.duration() > 0.0;
        if current && ov.first_position.is_none() {
            ov.first_position = Some(ov.tab.state.position);
        }
        let s = &ov.tab.state;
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
        let prev_restarts = fresh
            && ov.playing.as_deref().is_some_and(|p| {
                ov.previous.borrow().peek(p, s.position, Instant::now())
                    == vuna_core::PreviousPress::Restart
            });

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
        // On the play page, a memo with two or more timestamp lines gives the chapters.
        let memo_markers = self
            .play
            .memo_markers
            .as_ref()
            .filter(|(p, _)| ov.playing.as_deref() == Some(p.as_path()));
        let markers = match memo_markers {
            Some((_, chapters)) => chapters
                .iter()
                .map(|(time, title)| crate::tab::Marker {
                    time: *time,
                    title: title.clone(),
                    bookmark: None,
                    implicit: false,
                })
                .collect(),
            None => crate::tab::chapter_markers(&described.chapters, library),
        };
        let labels = crate::tab::marker_labels(&markers, &strings.get_chapter());
        view::publish_video(
            &ui,
            &strings,
            autoplay,
            &view::Shown {
                tab: &ov.tab,
                described,
                markers: &markers,
                labels: &labels,
                favorites,
                fresh,
                prev_restarts,
                ends: None,
            },
        );
        // The chapter list, with the user's chapters and favorite scenes, as in a tab. Its start
        // frames are made while the list is on show.
        let listed = ui.global::<PhotoState>().get_panel_open()
            && PanelList::from_i32(st.get_panel_tab()) == Some(PanelList::Chapters);
        let rows = view::mark_rows(
            &view::Marks {
                tab: &ov.tab,
                state: described,
                markers: &markers,
                labels: &labels,
                favorites,
                view: crate::marks::MarksView::from_i32(st.get_marks_view()),
                sight: listed.then(|| self.photo_panel.sight()),
            },
            &strings.get_favorite_scene(),
        );
        view::set_rows(st.get_chapters(), rows, |m| st.set_chapters(m));
        view::publish_scenes(&st, &ov.tab, &strings.get_scanning());
    }

    /// The video `path` of the photo overlay starts at `at` when the overlay plays it next.
    pub(super) fn carry_overlay_start(&mut self, path: &Path, at: f64) {
        if let Some(o) = self.photo_overlay.as_mut() {
            o.start = Some((path.to_path_buf(), at));
        }
        if let Some(ov) = self.overlay_video.as_mut() {
            ov.next_start = Some((path.to_path_buf(), at));
        }
    }

    pub(super) fn overlay_video_apply(&self, cmd: PlayerCommand) {
        if self.overlay_video_live() {
            self.playback_moved(&cmd);
            self.apply_to(Slot::Overlay, cmd);
            super::notify::tick(&self.ui);
        }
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
            p.set_stop_at_end(stops_at_end(stop, false, on));
        }
        self.poke();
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
        // On the play page the chapters are the panel at the top of its column, or the list
        // over the player (full screen, no chapters yet).
        if self.video_layer_open() {
            self.play_toggle_chapters();
            return;
        }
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
        if self.video_layer_open() {
            let st = ui.global::<crate::PlayState>();
            if super::chrome_fullscreen(&ui) || st.get_chapter_count() == 0 {
                st.set_chapters_over(true);
            } else {
                st.set_panel_closed(false);
            }
            return;
        }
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
        // The list the page went through, for the way back (`tab_to_page`).
        let origin = self
            .live_overlay()
            .filter(|o| o.layered)
            .map(|o| (o.session.list.clone(), o.list_name.clone()));
        if self.photo_overlay.is_some() && !self.begin_close_overlay() {
            return true;
        }
        self.overlay_video_stop();
        self.stop_preview();
        self.open_in_new_tab(&path);
        if let Some(tab) = self.tabs.get(self.active)
            && (tab.opening.as_deref() == Some(path.as_path())
                || tab.path.as_deref() == Some(path.as_path()))
        {
            let id = tab.id;
            let opening = tab.opening.as_deref() == Some(path.as_path());
            tracing::debug!("page to tab: at {at:?}, opening {opening}");
            if let Some(at) = at {
                if opening {
                    self.pending_start = Some((id, at));
                } else {
                    // The tab had the file already (it was handed over within the open): it
                    // goes there now.
                    self.apply(PlayerCommand::Seek(SeekTarget::Absolute(at)));
                }
            }
            match origin {
                Some(origin) => {
                    self.page_origin.insert(id, origin);
                }
                None => {
                    self.page_origin.remove(&id);
                }
            }
        }
        true
    }

    /// The way back from [`App::viewer_play_video`]: the video of the tab in front goes to the
    /// play page of the browse tab, from where it was, with the list the page went through when
    /// the tab came from it (else its folder, read on a worker), and the tab closes. A tab is the
    /// video's own workspace (the editor, the side panel); the page is watching it in the
    /// library. Not while the editor is open over it, so no edit is left behind. False when
    /// nothing moved.
    pub fn tab_to_page(&mut self) -> bool {
        if self.showing_home || self.video_editing() {
            return false;
        }
        let index = self.active;
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        let Some(path) = tab.path.clone().filter(|p| crate::folder::is_video_file(p)) else {
            return false;
        };
        if self.refuse_unopenable(&path) {
            return true;
        }
        let st = &tab.state;
        let d = st.duration();
        let at = (tab.state_is_current()
            && d > 0.0
            && st.position > KEEP_SECS
            && st.position < d - KEEP_SECS)
            .then_some(st.position);
        let origin = self.page_origin.remove(&tab.id);
        let id = tab.id;
        self.go_home();
        if !self.showing_home || self.browse.get(self.active_browse).is_none() {
            return false;
        }
        // The tab goes first, so its sound stops before the page's starts; it is still reopened
        // with Ctrl+Shift+T like any closed tab.
        if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
            self.close_tab_at(i);
        }
        // A tab whose video is being exported stays (the user is asked first): its video is not
        // put on the page as well, and the tab comes back to the front.
        // (The window's last tab is kept, emptied: that one did close.)
        if let Some(i) = self.tabs.iter().position(|t| t.id == id && t.loaded) {
            self.activate_tab(i);
            return true;
        }
        let (list, name, known) = match origin {
            Some((list, name)) if list.iter().any(|p| p == &path) => (list, name, true),
            _ => (Arc::new(vec![path.clone()]), String::new(), false),
        };
        self.open_video_layer(&path, list.clone(), name, at);
        if !known {
            self.folder_list_on_worker(path, list);
        }
        true
    }
}
