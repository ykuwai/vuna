//! The photo viewer's slideshow in the window (photo-design.md 7.3, stage 7). The timing and the
//! order are `viewer::slideshow`'s; this file starts and stops it, hands it what the session knows
//! (whether the next photo is decoded), keeps the one timer it needs, keeps the screen on while it
//! runs, and tells the window and an assistant where it is.
//!
//! Everything is settled in one place, [`App::slideshow_step`], on every sync of the photo viewer:
//! a slideshow whose viewer is no longer the one in front (another tab, the overlay closed, the
//! window lost its photo) stops there, and the screen is let go of there.
//!
//! Between two photos nothing runs but one single-shot timer. The dissolve itself is drawn frame
//! by frame by the photo viewer's own timer for its 400 ms.

use super::*;
use crate::awake::Awake;
use crate::folder::MediaKind;
use crate::viewer::session::{Layout, Session};
use crate::viewer::slideshow::{CROSSFADE, Phase, Slideshow, Step, SwitchFade, snap_secs};
use crate::{Icons, SlideshowState};

/// How often a show that waits for the next photo to be decoded looks again by itself.
const WAIT_LOOK: Duration = Duration::from_secs(1);

/// A slideshow under way in this window.
struct Run {
    /// The viewer it belongs to: a photo tab's id, or the overlay's.
    owner: u32,
    show: Slideshow,
    /// It put the window in full screen, and takes it out again when it stops.
    fullscreen: bool,
}

/// What the window holds for the slideshow.
#[derive(Default)]
pub(super) struct Slides {
    run: Option<Run>,
    /// Wakes the window when the next photo is due.
    timer: slint::Timer,
    /// The screen stays on while the show moves on by itself.
    awake: Option<Awake>,
}

/// A seed for the shuffled order.
fn seed() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
    }
    u64::from_le_bytes(bytes)
}

/// Asks the window for a frame of the dissolve (from the photo viewer's timer).
pub(super) fn frame(ui: &slint::Weak<AppWindow>) {
    if let Some(ui) = ui.upgrade() {
        ui.global::<SlideshowState>().invoke_frame_tick();
    }
}

/// Tells the window how far the dissolve is (`None`: none under way).
pub(super) fn present_dissolve(ui: &AppWindow, layout: &Layout) {
    let st = ui.global::<SlideshowState>();
    let cross = layout.cross;
    if st.get_cross() != cross.is_some() {
        st.set_cross(cross.is_some());
    }
    // The new picture covers the old one: the old one is drawn once, whole, under it.
    let covers = layout
        .fade
        .is_some_and(|(old, _)| layout.main.contains(&old));
    if st.get_covers() != covers {
        st.set_covers(covers);
    }
    st.set_mix(cross.unwrap_or(1.0));
}

impl App {
    /// The session of the viewer in front: the overlay's, or the photo tab's.
    pub(super) fn front_session(&self) -> Option<&Session> {
        if let Some(o) = &self.photo_overlay {
            return Some(&o.session);
        }
        if !self.photo_mode() {
            return None;
        }
        self.tab().photo.as_deref()
    }

    /// A slideshow is on in the viewer in front.
    pub fn slideshow_on(&self) -> bool {
        self.slides
            .run
            .as_ref()
            .is_some_and(|r| Some(r.owner) == self.viewer_owner())
    }

    /// The photos of the viewer in front were put in another order: a slideshow that is on goes
    /// on from the photo on screen, its round started over.
    pub(super) fn slideshow_list_reordered(&mut self) {
        let owner = self.viewer_owner();
        let Some((len, index)) = self.front_session().map(|s| (s.len(), s.index)) else {
            return;
        };
        if let Some(run) = self.slides.run.as_mut().filter(|r| Some(r.owner) == owner) {
            run.show.resize(len, index);
        }
    }

    /// A slideshow of the viewer in front is waiting for the video on screen to end.
    pub(super) fn slideshow_waits_for_video(&self) -> bool {
        let owner = self.viewer_owner();
        self.slides
            .run
            .as_ref()
            .is_some_and(|r| Some(r.owner) == owner && r.show.on_video())
    }

    /// The video on screen has played to its end (or could not be played): the show goes on, at
    /// its next step, to the next item of its order.
    pub(super) fn slideshow_video_ended(&mut self) {
        if let Some(run) = self.slides.run.as_mut() {
            run.show.video_done(Instant::now());
        }
    }

    /// The slideshow moves on by itself (the cursor hides, the screen stays on). Same as being on:
    /// there is no pause.
    pub fn slideshow_running(&self) -> bool {
        self.slides
            .run
            .as_ref()
            .is_some_and(|r| r.show.is_running())
    }

    /// For the status an assistant reads: the slideshow of the viewer `owner`, if one is on.
    pub(super) fn slideshow_status(&self, owner: u32) -> Option<vuna_core::SlideshowStatus> {
        let run = self.slides.run.as_ref().filter(|r| r.owner == owner)?;
        let settings = run.show.settings();
        Some(vuna_core::SlideshowStatus {
            running: run.show.is_running(),
            interval_secs: settings.interval.as_secs() as u32,
            index: run.show.current(),
            count: run.show.len(),
            shuffle: settings.shuffle,
            looping: settings.looping,
        })
    }

    /// The button, K and the palette: starts the slideshow, or stops the one that is on.
    pub fn slideshow_toggle(&mut self) {
        if self.slideshow_on() {
            self.slideshow_stop();
        } else {
            self.slideshow_start();
        }
    }

    /// Starts a slideshow from the item on screen: a photo stays for a whole interval first, a
    /// video until it has played.
    pub fn slideshow_start(&mut self) {
        self.start_show(false);
    }

    /// Autoplay went on from a video to a photo: the sequence goes on as a slideshow from there,
    /// in the order of the list, once through, not in full screen and without the start note.
    /// The interval is the setting's. Shuffling and full screen are for a slideshow the person
    /// starts; this one continues a video.
    pub(super) fn slideshow_start_quiet(&mut self) {
        self.start_show(true);
    }

    fn start_show(&mut self, quiet: bool) {
        let Some(owner) = self.viewer_owner() else {
            return;
        };
        let mut settings = self.prefs.borrow().slideshow();
        if quiet {
            settings.shuffle = false;
            settings.looping = false;
        }
        let mut show = Slideshow::new(settings, seed());
        let now = Instant::now();
        let started = self
            .with_photo(|s, _| {
                if s.len() < 2 {
                    return false;
                }
                show.start(s.index, s.len(), s.animation_length(), s.on_video(), now);
                true
            })
            .unwrap_or(false);
        if !started {
            let text = self.ui().global::<SlideshowState>().get_nothing();
            self.note(text);
            return;
        }
        let fullscreen = !quiet
            && self.prefs.borrow().slideshow_fullscreen
            && !crate::app::chrome_fullscreen(&self.ui());
        tracing::info!(
            "slideshow started: {} s, {}, {}",
            settings.interval.as_secs(),
            if settings.shuffle {
                "shuffled"
            } else {
                "in order"
            },
            if settings.looping { "looping" } else { "once" }
        );
        self.slides.run = Some(Run {
            owner,
            show,
            fullscreen,
        });
        let ui = self.ui();
        ui.global::<SlideshowState>().set_menu_open(false);
        if fullscreen {
            self.toggle_fullscreen();
        }
        if quiet {
            // Called from inside a sync: the next one shows the stop button and moves the show.
            notify::tick(&self.ui);
            return;
        }
        let text = ui.global::<SlideshowState>().get_started();
        self.flash(ui.global::<Icons>().get_slideshow(), text);
        // A whole sync: the status an assistant reads follows at once.
        self.sync();
    }

    /// Esc, the stop button, K again: the slideshow stops where it is. Starting again goes on from
    /// the photo on screen.
    pub fn slideshow_stop(&mut self) {
        if let Some(run) = self.slides.run.take() {
            tracing::info!("slideshow stopped");
            self.end_run(run, None);
            let ui = self.ui();
            self.flash(ui.global::<Icons>().get_stop(), "");
            self.sync();
        }
    }

    /// The menu over the bar, or Settings: the time per photo, for this show and the next ones.
    pub fn slideshow_set_secs(&mut self, secs: u32) {
        let secs = snap_secs(secs);
        crate::prefs::update(&self.prefs, |p| p.slideshow_secs = secs);
        if let Some(run) = self.slides.run.as_mut() {
            run.show
                .set_interval(Duration::from_secs(u64::from(secs)), Instant::now());
        }
        self.slideshow_publish();
        self.sync();
    }

    /// Settings, Photos: start over after the last photo.
    pub fn slideshow_set_looping(&mut self, on: bool) {
        crate::prefs::update(&self.prefs, |p| p.slideshow_loop_off = !on);
        self.slideshow_publish();
    }

    /// Settings, Photos: a shuffled order (for the next show).
    pub fn slideshow_set_shuffle(&mut self, on: bool) {
        crate::prefs::update(&self.prefs, |p| p.slideshow_shuffle = on);
        self.slideshow_publish();
    }

    /// Settings, Photos: a show starts in full screen.
    pub fn slideshow_set_fullscreen(&mut self, on: bool) {
        crate::prefs::update(&self.prefs, |p| p.slideshow_fullscreen = on);
        self.slideshow_publish();
    }

    /// How a photo changed by hand dissolves into the next.
    pub fn switch_fade(&self) -> SwitchFade {
        self.prefs.borrow().switch_fade.resolved()
    }

    /// Settings, Photos: how a photo changed by hand dissolves into the next.
    pub fn set_switch_fade(&mut self, fade: SwitchFade) {
        crate::prefs::update(&self.prefs, |p| p.switch_fade = fade);
        self.slideshow_publish();
    }

    pub fn slideshow_menu_open(&self) -> bool {
        self.ui().global::<SlideshowState>().get_menu_open()
    }

    pub fn slideshow_menu_close(&self) {
        self.ui().global::<SlideshowState>().set_menu_open(false);
    }

    /// Writes the settings into the window (at start and after a change).
    pub fn slideshow_publish(&self) {
        let prefs = self.prefs.borrow();
        let ui = self.ui();
        let st = ui.global::<SlideshowState>();
        st.set_secs(prefs.slideshow_secs() as i32);
        st.set_looping(!prefs.slideshow_loop_off);
        st.set_shuffle(prefs.slideshow_shuffle);
        st.set_fullscreen(prefs.slideshow_fullscreen);
        st.set_switch_fade(prefs.switch_fade.to_index());
    }

    /// A frame of the dissolve.
    pub fn photo_frame(&mut self) {
        self.photo_sync();
    }

    /// In every photo sync, before the session is driven: moves the show on when its time is up
    /// and the next photo is decoded, notices a move by hand, stops a show whose viewer is gone,
    /// and keeps the timer, the screen and the window in step with it.
    pub(super) fn slideshow_step(&mut self) {
        let Some(mut run) = self.slides.run.take() else {
            return;
        };
        if self.viewer_owner() != Some(run.owner) {
            tracing::info!("slideshow stopped: its viewer is no longer in front");
            self.end_run(run, None);
            return;
        }
        let step = self.with_photo(|s, env| {
            if s.len() != run.show.len() {
                run.show.resize(s.len(), s.index);
            } else if s.index != run.show.current() {
                run.show.manual(s.index, s.on_video(), env.now);
            }
            let list = s.list.clone();
            let is_video =
                |i: usize| list.get(i).and_then(|p| MediaKind::of(p)) == Some(MediaKind::Video);
            let step = run.show.poll(env.now, &|i| s.readiness(i, env), &is_video);
            if let Step::Advance(to) = step {
                s.go_cross(to, env.now, CROSSFADE);
            }
            // Nothing is decoded ahead for a video: its player starts when it comes.
            s.set_ahead(run.show.upcoming(&is_video).filter(|&i| !is_video(i)));
            step
        });
        let note = {
            let ui = self.ui();
            let st = ui.global::<SlideshowState>();
            match step {
                None => Some(None),
                Some(Step::Ended) => Some(Some(st.get_ended())),
                Some(Step::Nothing) => Some(Some(st.get_nothing())),
                Some(Step::Advance(to)) => {
                    tracing::info!(
                        "slideshow: photo {} of {} at {:?}",
                        to + 1,
                        run.show.len(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                    );
                    None
                }
                Some(Step::Idle | Step::Wait | Step::Settled) => None,
            }
        };
        if let Some(note) = note {
            tracing::info!(
                "slideshow stopped: {}",
                if note.is_some() {
                    "at the end"
                } else {
                    "no viewer"
                }
            );
            self.end_run(run, note);
            return;
        }
        let now = Instant::now();
        // While it waits for a decode the engine's wake moves it on; a look now and then as well
        // keeps a wake that went astray from stopping the show for good.
        let waiting = run.show.is_running() && run.show.next_due().is_none();
        let due = run
            .show
            .next_due()
            .or_else(|| waiting.then(|| now + WAIT_LOOK));
        match due {
            Some(due) => {
                let weak = self.ui.clone();
                let after = due
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1));
                self.slides
                    .timer
                    .start(slint::TimerMode::SingleShot, after, move || {
                        notify::tick(&weak)
                    });
            }
            None => self.slides.timer.stop(),
        }
        self.keep_awake(run.show.is_running());
        self.publish_phase(run.show.phase());
        self.slides.run = Some(run);
    }

    /// What every way of stopping does: the timer, the screen, full screen if the show took it,
    /// the photo decoded ahead, the window; and a quiet note when there is something to say.
    fn end_run(&mut self, run: Run, note: Option<SharedString>) {
        self.slides.timer.stop();
        self.keep_awake(false);
        self.publish_phase(Phase::Stopped);
        if Some(run.owner) == self.viewer_owner() {
            self.with_photo(|s, _| s.set_ahead(None));
        }
        if run.fullscreen && crate::app::chrome_fullscreen(&self.ui()) {
            self.toggle_fullscreen();
        }
        if let Some(text) = note {
            self.note(text);
        }
    }

    fn keep_awake(&mut self, on: bool) {
        if on && self.slides.awake.is_none() {
            self.slides.awake = Some(Awake::hold("photo slideshow"));
        } else if !on {
            self.slides.awake = None;
        }
    }

    fn publish_phase(&self, phase: Phase) {
        let code = match phase {
            Phase::Stopped => 0,
            Phase::Running | Phase::Transitioning => 1,
        };
        let ui = self.ui();
        let st = ui.global::<SlideshowState>();
        if st.get_phase() != code {
            st.set_phase(code);
        }
        if code == 0 {
            // The interval plate is only there while a show runs, and so is its menu.
            st.set_menu_open(false);
        }
    }
}
