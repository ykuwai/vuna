//! The window's chrome around the video: controls that hide, the skip cue, flashes, notes and full screen.

use super::*;

impl App {
    pub fn toggle_fullscreen(&mut self) {
        // Full screen from the small window: it turns back first, then widens.
        if self.pip_active() {
            self.pip_to_fullscreen();
            return;
        }
        let ui = self.ui();
        let os_fs = ui.window().is_fullscreen();
        let entered_here = self.fullscreen_requested_at.is_some();
        match fullscreen_step(cfg!(target_os = "macos"), os_fs, entered_here) {
            FullscreenStep::Enter => {
                // As an event of its own: the call may animate the window and draw frames inside
                // it, while the app is borrowed (see `pip::outside_app`).
                super::pip::outside_app(&ui, |ui| ui.window().set_fullscreen(true));
                ui.set_fullscreen(true);
                self.fullscreen_requested_at = Some(Instant::now());
            }
            FullscreenStep::Leave => {
                super::pip::outside_app(&ui, |ui| ui.window().set_fullscreen(false));
                ui.set_fullscreen(false);
                self.fullscreen_requested_at = None;
            }
            // macOS, in a Space the user entered with the green button: only the chrome goes.
            FullscreenStep::ToggleChrome => ui.set_fullscreen(!ui.get_fullscreen()),
        }
        crate::refocus::state_change_requested(self.window, &ui);
        if self.input == Input::Keyboard {
            self.fullscreen_key_at = Some(Instant::now());
            // The key was counted as a reveal before the window was in full screen.
            if !self.allow(Feedback::Bar) {
                self.last_key = Instant::now() - CONTROLS_TIMEOUT;
            }
        }
        self.poke();
    }

    /// The pointer moved or came into the window. A window that changes size under a still mouse
    /// (full screen switching on) reports a move too; with a quiet setting that is not the user
    /// asking for the bar, so it is ignored when the pointer did not really move, or right after a
    /// key switched full screen (D-097). Normal keeps treating every report as activity.
    pub fn pointer_activity(&mut self, moved: bool) {
        let settling = self
            .fullscreen_key_at
            .is_some_and(|t| t.elapsed() < POINTER_SETTLE);
        if self.key_feedback() != KeyFeedback::Normal && (!moved || settling) {
            return;
        }
        self.last_input = Input::Pointer;
        self.poke();
    }

    /// The pointer really did something: moved past [`POINTER_SLOP`], clicked or scrolled. Only
    /// this brings the full screen cursor back; key activity and layout changes never do.
    pub fn pointer_woke_up(&mut self, at: Option<slint::LogicalPosition>) {
        let settling = self
            .fullscreen_key_at
            .is_some_and(|t| t.elapsed() < POINTER_SETTLE);
        match at {
            Some(at) => {
                let at = (at.x, at.y);
                if !settling && moved_past_slop(self.pointer_anchor, at) {
                    self.pointer_anchor = Some(at);
                    self.pointer_woke = Instant::now();
                } else if self.pointer_anchor.is_none() {
                    self.pointer_anchor = Some(at);
                }
            }
            None => self.pointer_woke = Instant::now(),
        }
    }

    /// A short note at the top of the video or page, with no big icon in the middle: for
    /// what vuna did (added to a playlist, copied, renamed) rather than playback feedback.
    pub fn note(&self, text: impl Into<SharedString>) {
        self.show_flash(Feedback::Note, Image::default(), text);
    }

    /// A note about a failure: shown whatever the keyboard setting says (D-097).
    pub fn note_error(&self, text: impl Into<SharedString>) {
        self.show_flash(Feedback::Error, Image::default(), text);
    }

    /// A note the user asked to see, such as the answer to a palette command (D-097).
    pub fn note_requested(&self, text: impl Into<SharedString>) {
        self.show_flash(Feedback::Requested, Image::default(), text);
    }

    /// Whether `kind` may be shown for the action running now (D-097).
    pub(crate) fn allow(&self, kind: Feedback) -> bool {
        let level = self.prefs.borrow().key_feedback;
        feedback_allowed(level, self.ui().get_fullscreen(), self.input, kind)
    }

    /// The cue for a skip of `step` seconds (negative goes back): chevrons and the running total
    /// at the edge of the video on that side. Skips in a row in the same direction add up; the
    /// other direction starts over on its own side (YouTube does the same).
    pub fn skip_cue(&mut self, step: f64) {
        if !self.allow(Feedback::SkipCue) {
            return;
        }
        let (total, at) = self.jump_streak;
        let total = if at.elapsed() < SKIP_STREAK && total * step > 0.0 {
            total + step
        } else {
            step
        };
        self.jump_streak = (total, Instant::now());
        let ui = self.ui();
        let text = ui
            .global::<crate::Strings>()
            .invoke_seconds(total.abs().round() as i32);
        if step > 0.0 {
            ui.set_skip_left_label("".into());
            ui.set_skip_right_label(text);
            ui.set_skip_right_seq(ui.get_skip_right_seq().wrapping_add(1));
        } else {
            ui.set_skip_right_label("".into());
            ui.set_skip_left_label(text);
            ui.set_skip_left_seq(ui.get_skip_left_seq().wrapping_add(1));
        }
    }

    /// Switches the skip cue off (another tab came to the front).
    pub fn clear_skip_cue(&mut self) {
        let ui = self.ui();
        ui.set_skip_left_label("".into());
        ui.set_skip_right_label("".into());
        self.jump_streak = (0.0, Instant::now());
    }

    pub fn flash(&self, icon: Image, text: impl Into<SharedString>) {
        self.show_flash(Feedback::Bezel, icon, text);
    }

    fn show_flash(&self, kind: Feedback, icon: Image, text: impl Into<SharedString>) {
        self.show_flash_for(kind, icon, text, 450);
    }

    /// The bezel of a state the user reads rather than glances at ("Subtitles on"): the circle
    /// goes as quickly as ever, the words stay [`SOFT_NOTE_MS`] and come and go softly, as the
    /// toast of a note does.
    pub fn flash_soft(&self, icon: Image, text: impl Into<SharedString>) {
        if self.allow(Feedback::Bezel) {
            self.put_flash(icon, text.into(), SOFT_NOTE_MS, true);
        }
    }

    /// A note the user asked for that stays `ms` milliseconds before it fades.
    pub fn note_requested_for(&self, text: impl Into<SharedString>, ms: i64) {
        self.show_flash_for(Feedback::Requested, Image::default(), text, ms);
    }

    fn show_flash_for(&self, kind: Feedback, icon: Image, text: impl Into<SharedString>, ms: i64) {
        if !self.allow(kind) {
            return;
        }
        self.put_flash(icon, text.into(), ms, false);
    }

    fn put_flash(&self, icon: Image, text: SharedString, ms: i64, soft: bool) {
        let ui = self.ui();
        ui.set_bezel_soft(soft);
        ui.set_bezel_hold(ms);
        ui.set_bezel_icon(icon);
        ui.set_bezel_text(text);
        ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
    }

    pub fn update_controls(&mut self) {
        self.pip_tick();
        let ui = self.ui();
        let os_fs = ui.window().is_fullscreen();
        ui.set_os_fullscreen(os_fs);
        let fullscreen = if cfg!(target_os = "macos") {
            // The Space comes and goes with an animation: right after asking for it the window
            // does not report it yet. Chrome stays hidden only inside a Space.
            let entering = self
                .fullscreen_requested_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
            if !os_fs && !entering {
                self.fullscreen_requested_at = None;
            }
            (os_fs || entering) && ui.get_fullscreen()
        } else {
            os_fs
        };
        ui.set_fullscreen(fullscreen);
        ui.set_is_maximized(ui.window().is_maximized());
        // The play page of a song has a video's bar, shown and put away as a video's is: it
        // stays up while the song is paused or the pointer is on it.
        let song = self.song_stage_front();
        // A photo is never paused: its controls go after a moment like a playing video's.
        let paused = if song {
            !self.music_playing()
        } else {
            self.video_state().paused && !self.viewer_front()
        };
        let timeout = if self.pip_active() {
            super::pip::PIP_CONTROLS_TIMEOUT
        } else {
            CONTROLS_TIMEOUT
        };
        let recent = self.last_activity.elapsed() < timeout;
        let from_key = self.last_key.elapsed() < timeout;
        // A paused video keeps the bar up, unless the last thing the user did was a key in full
        // screen that is set to leave the bars alone (D-097).
        let level = self.prefs.borrow().key_feedback;
        let paused_shows =
            paused && feedback_allowed(level, fullscreen, self.last_input, Feedback::Bar);
        let visible = (self.has_media() || self.overlay_exists() || song)
            && (paused_shows
                || ui.get_pointer_over_controls()
                || ui.get_scrubbing()
                || (recent && (self.pointer_inside || fullscreen))
                || from_key);
        ui.set_controls_visible(visible);
        // Lift subtitles above the controls while they are up.
        if visible != self.subtitles_lifted {
            self.subtitles_lifted = visible;
            let height = ui
                .window()
                .size()
                .to_logical(ui.window().scale_factor())
                .height;
            let bar = if self.pip_active() {
                super::pip::PIP_CONTROLS_HEIGHT
            } else {
                CONTROLS_HEIGHT
            };
            let covered = if visible {
                (bar / height.max(1.0)) as f64
            } else {
                0.0
            };
            self.each_video_mut(|tab, _| tab.set_bottom_inset(covered));
        }
        // Only hide the cursor in full screen (like YouTube), and during a slideshow. In a window
        // the cursor otherwise stays. It follows the pointer alone: a bar that a key brought up
        // does not bring it back.
        let cursor_hidden = (fullscreen || self.slideshow_running())
            && self.pointer_woke.elapsed() >= CONTROLS_TIMEOUT
            && !ui.get_scrubbing()
            && !ui.get_menu_open()
            && !self.photo_editing();
        if ui.get_cursor_hidden() != cursor_hidden {
            ui.set_cursor_hidden(cursor_hidden);
            // Slint only applies a new cursor on the next pointer event; tell the window directly.
            ui.window().with_winit_window(|w: &winit::window::Window| {
                w.set_cursor_visible(!cursor_hidden);
            });
        }
    }

    pub fn seek_hover(&mut self, fraction: f32) {
        let duration = self.video().duration();
        if duration <= 0.0 {
            return;
        }
        let ui = self.ui.clone();
        self.video_mut()
            .request_thumbnail(fraction as f64 * duration, &ui);
    }

    /// The pointer went down on the seek bar: the video is held paused there until it is let
    /// go (D-165).
    pub fn scrub_press(&mut self, fraction: f32) {
        self.dismiss_resume_offer();
        self.seek_hover(fraction);
        self.scrub.press();
        let t = f64::from(fraction) * self.video().duration();
        self.video().scrub_begin(t);
    }

    /// The pointer moved while down. Only fast seeks, at most one in 30 ms.
    pub fn scrub(&mut self, fraction: f32) {
        self.seek_hover(fraction);
        if let Some(f) = self.scrub.drag(fraction, Instant::now()) {
            self.video().scrub(f64::from(f) * self.video().duration());
        }
    }

    pub fn scrub_release(&mut self, fraction: f32) {
        if let Some(exact) = self.scrub.release(fraction) {
            let t = exact.map(|f| f64::from(f) * self.video().duration());
            self.video().scrub_end(t);
        }
    }

    /// "0:34 · Name" of a favorite scene of the seek bar.
    pub fn describe_favorite(&self, index: usize) -> SharedString {
        self.describe_favorite_of(self.video(), index)
    }

    /// As `describe_favorite`, for the player `tab`.
    pub(super) fn describe_favorite_of(&self, tab: &Tab, index: usize) -> SharedString {
        let Some(f) = tab.favorite_scenes.get(index) else {
            return SharedString::new();
        };
        let word = self.ui().global::<crate::Strings>().get_favorite_scene();
        let title = vuna_core::names::display_title(f.title.as_deref(), &word, index + 1);
        format!("{} · {title}", Clock(f.time)).into()
    }

    /// A star on the seek bar was clicked: seek to that scene and play.
    pub fn jump_favorite(&mut self, index: usize) {
        let Some(time) = self.video().favorite_scenes.get(index).map(|f| f.time) else {
            return;
        };
        self.video_apply(PlayerCommand::Seek(SeekTarget::Absolute(time)));
        self.video_apply(PlayerCommand::Play);
    }

    /// "0:34 · Middle part"
    pub fn describe(&self, fraction: f32) -> SharedString {
        self.describe_in(self.video(), fraction)
    }

    /// The seek bar's text for a position in the video of `tab`.
    pub(super) fn describe_in(&self, tab: &Tab, fraction: f32) -> SharedString {
        let t = fraction as f64 * tab.duration();
        let clock = Clock(t).to_string();
        let ui = self.ui();
        match view::marker_at_in(&ui.global::<crate::Strings>(), tab, t) {
            Some(title) => format!("{clock} · {title}").into(),
            None => clock.into(),
        }
    }

    /// Something happened that should show the controls.
    pub fn poke(&mut self) {
        if self.allow(Feedback::Bar) {
            self.last_activity = Instant::now();
        }
    }
}

/// How far (logical pixels) the pointer must travel from where it last counted as moving.
const POINTER_SLOP: f32 = 3.0;
/// How long the words of a soft flash stay (`App::flash_soft`): a little longer than YouTube's.
const SOFT_NOTE_MS: i64 = 1800;

fn moved_past_slop(anchor: Option<(f32, f32)>, at: (f32, f32)) -> bool {
    match anchor {
        None => true,
        Some((x, y)) => (at.0 - x).hypot(at.1 - y) > POINTER_SLOP,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_is_not_movement() {
        assert!(moved_past_slop(None, (10.0, 10.0)));
        assert!(!moved_past_slop(Some((10.0, 10.0)), (10.0, 10.0)));
        assert!(!moved_past_slop(Some((10.0, 10.0)), (11.0, 12.0)));
        assert!(moved_past_slop(Some((10.0, 10.0)), (14.0, 10.0)));
    }
}

/// What `toggle_fullscreen` does to the window.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FullscreenStep {
    Enter,
    Leave,
    ToggleChrome,
}

/// Full screen is the OS's own Space on macOS, where the green button can enter it with the tabs
/// still shown: `f` then only hides or shows the chrome, and leaves the Space only if it entered
/// it. Elsewhere full screen and hidden chrome are one thing.
pub(crate) fn fullscreen_step(
    macos: bool,
    os_fullscreen: bool,
    entered_here: bool,
) -> FullscreenStep {
    match (os_fullscreen, macos, entered_here) {
        (false, _, _) => FullscreenStep::Enter,
        (true, false, _) | (true, true, true) => FullscreenStep::Leave,
        (true, true, false) => FullscreenStep::ToggleChrome,
    }
}

#[cfg(test)]
mod fullscreen_tests {
    use super::*;

    #[test]
    fn other_systems_just_toggle() {
        assert_eq!(fullscreen_step(false, false, false), FullscreenStep::Enter);
        assert_eq!(fullscreen_step(false, true, false), FullscreenStep::Leave);
    }

    #[test]
    fn macos_green_button_space_keeps_the_space() {
        assert_eq!(fullscreen_step(true, false, false), FullscreenStep::Enter);
        assert_eq!(fullscreen_step(true, true, true), FullscreenStep::Leave);
        assert_eq!(
            fullscreen_step(true, true, false),
            FullscreenStep::ToggleChrome
        );
    }
}

/// Whether the window is in the full screen that hides the chrome (the title bar, sidebars). On
/// macOS the OS's own Space can be shown with the tabs (green button), so there it is the flag
/// `toggle_fullscreen` keeps; elsewhere it is the window's state.
pub(crate) fn chrome_fullscreen(ui: &crate::AppWindow) -> bool {
    if cfg!(target_os = "macos") {
        ui.get_fullscreen() && ui.window().is_fullscreen()
    } else {
        ui.window().is_fullscreen()
    }
}
