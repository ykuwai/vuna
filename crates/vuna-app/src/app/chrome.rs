//! The window's chrome around the video: controls that hide, the skip cue, flashes, notes and full screen.

use super::*;

impl App {
    pub fn toggle_fullscreen(&mut self) {
        let ui = self.ui();
        let fs = !ui.window().is_fullscreen();
        ui.window().set_fullscreen(fs);
        ui.set_fullscreen(fs);
        crate::refocus::state_change_requested(self.window, &ui);
        self.poke();
    }

    /// A short note at the top of the video or page, with no big icon in the middle: for
    /// what vuna did (added to a playlist, copied, renamed) rather than playback feedback.
    pub fn note(&self, text: impl Into<SharedString>) {
        self.flash(Image::default(), text);
    }

    /// The cue for a skip of `step` seconds (negative goes back): chevrons and the running total
    /// at the edge of the video on that side. Skips in a row in the same direction add up; the
    /// other direction starts over on its own side (YouTube does the same).
    pub fn skip_cue(&mut self, step: f64) {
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
        let ui = self.ui();
        ui.set_bezel_icon(icon);
        ui.set_bezel_text(text.into());
        ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
    }

    pub fn update_controls(&mut self) {
        let ui = self.ui();
        let fullscreen = ui.window().is_fullscreen();
        ui.set_fullscreen(fullscreen);
        ui.set_is_maximized(ui.window().is_maximized());
        let paused = self.state().paused;
        let recent = self.last_activity.elapsed() < CONTROLS_TIMEOUT;
        let from_key = self.last_key.elapsed() < CONTROLS_TIMEOUT;
        let visible = self.has_media()
            && (paused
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
            let covered = if visible {
                (CONTROLS_HEIGHT / height.max(1.0)) as f64
            } else {
                0.0
            };
            self.tab().set_bottom_inset(covered);
        }
        // Only hide the cursor in full screen (like YouTube). In a window the cursor always stays.
        let cursor_hidden = fullscreen && !visible && !paused;
        if ui.get_cursor_hidden() != cursor_hidden {
            ui.set_cursor_hidden(cursor_hidden);
            // Slint only applies a new cursor on the next pointer event; tell the window directly.
            ui.window().with_winit_window(|w: &winit::window::Window| {
                w.set_cursor_visible(!cursor_hidden);
            });
        }
    }

    pub fn seek_hover(&mut self, fraction: f32) {
        let duration = self.duration();
        if duration <= 0.0 {
            return;
        }
        let ui = self.ui.clone();
        self.tab_mut()
            .request_thumbnail(fraction as f64 * duration, &ui);
    }

    pub fn scrub(&mut self, fraction: f32) {
        self.seek_hover(fraction);
        // mpv coalesces seeks, but there is no point in sending more than ~30 per second.
        if self.last_scrub.elapsed() >= Duration::from_millis(30) {
            self.last_scrub = Instant::now();
            self.tab().scrub(fraction as f64 * self.duration());
        }
    }

    /// "0:34 · Middle part"
    pub fn describe(&self, fraction: f32) -> SharedString {
        let t = fraction as f64 * self.duration();
        let clock = Clock(t).to_string();
        match view::marker_at(self, t) {
            Some(title) => format!("{clock} · {title}").into(),
            None => clock.into(),
        }
    }

    /// Something happened that should show the controls.
    pub fn poke(&mut self) {
        self.last_activity = Instant::now();
    }
}
