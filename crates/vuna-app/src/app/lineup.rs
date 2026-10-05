//! The A-B repeat and the delays of subtitles and sound, run from the keys, the menus and the
//! palette. The rules are in `vuna_core::sync`; each press says what happened in a short note.

use super::*;
use crate::Strings;
use vuna_core::sync::{AbLoop, AbStep, delay_text, stepped};

impl App {
    /// The A-B key: the first press sets the start where the video is, the second the end, the
    /// third clears the repeat.
    pub fn ab_loop_press(&mut self) {
        let (position, current) = {
            let tab = self.video();
            (tab.state.position, tab.sync.ab)
        };
        let (next, step) = current.press(position);
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        let time = |t: f64| Clock(t).to_string();
        let note = match step {
            AbStep::TooClose => {
                self.note(strings.get_loop_too_close());
                return;
            }
            AbStep::StartSet => strings.invoke_loop_start_set(time(position).into()),
            AbStep::EndSet => strings
                .invoke_loop_end_set(time(next.a.unwrap_or(0.0)).into(), time(position).into()),
            AbStep::Cleared => strings.get_loop_cleared(),
        };
        self.set_ab_loop(next);
        self.note(note);
    }

    /// Clears the repeat (the menu and the palette; the key does it as its third press).
    pub fn ab_loop_clear(&mut self) {
        if self.video().sync.ab.is_empty() {
            return;
        }
        self.set_ab_loop(AbLoop::default());
        let text = self.ui().global::<Strings>().get_loop_cleared();
        self.note(text);
    }

    /// Loops the video in front, or stops: the settings menu, the right-click menu, the menu bar
    /// and the palette.
    pub fn toggle_loop(&mut self) {
        let on = !self.video().sync.looping;
        self.video_apply(PlayerCommand::SetLoop(on));
        // The state comes back from the player a moment later; the menus read it before then.
        self.video_mut().sync.looping = on;
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        let note = if on {
            strings.get_loop_on()
        } else {
            strings.get_loop_off()
        };
        self.note(note);
        self.sync();
    }

    fn set_ab_loop(&mut self, ab: AbLoop) {
        self.video_apply(PlayerCommand::SetAbLoop { a: ab.a, b: ab.b });
        // The state comes back from mpv a moment later; a second press before then must see this.
        self.video_mut().sync.ab = ab;
    }

    /// Z and Shift+Z: the subtitles come earlier (negative) or later (positive) by one step.
    pub fn nudge_subtitle_delay(&mut self, by: f64) {
        let now = self.video().sync.delays.subtitle;
        let next = stepped(now, by);
        self.video_apply(PlayerCommand::AdjustSubtitleDelay(by));
        self.video_mut().sync.delays.subtitle = next;
        self.say_subtitle_delay(next);
    }

    pub fn reset_subtitle_delay(&mut self) {
        self.video_apply(PlayerCommand::SetSubtitleDelay(0.0));
        self.video_mut().sync.delays.subtitle = 0.0;
        self.say_subtitle_delay(0.0);
    }

    /// D and Shift+D: the sound comes earlier or later by one step.
    pub fn nudge_audio_delay(&mut self, by: f64) {
        let now = self.video().sync.delays.audio;
        let next = stepped(now, by);
        self.video_apply(PlayerCommand::AdjustAudioDelay(by));
        self.video_mut().sync.delays.audio = next;
        self.say_audio_delay(next);
    }

    pub fn reset_audio_delay(&mut self) {
        self.video_apply(PlayerCommand::SetAudioDelay(0.0));
        self.video_mut().sync.delays.audio = 0.0;
        self.say_audio_delay(0.0);
    }

    fn say_subtitle_delay(&self, seconds: f64) {
        let text = self
            .ui()
            .global::<Strings>()
            .invoke_subtitle_delay(delay_text(seconds).into());
        self.note(text);
    }

    fn say_audio_delay(&self, seconds: f64) {
        let text = self
            .ui()
            .global::<Strings>()
            .invoke_audio_delay(delay_text(seconds).into());
        self.note(text);
    }
}
