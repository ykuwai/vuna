//! What the player's shortcuts, the command palette and the window's own clicks share: each
//! action once, with the picture the bezel shows for it, so a key and its palette command can
//! never drift apart.

use super::App;
use crate::codes::PanelList;
use crate::{Icons, Strings};
use slint::ComponentHandle;
use std::time::Instant;
use vuna_core::{PlayerCommand, SeekTarget, TrackKind};

impl App {
    /// Runs a player shortcut's action the way the palette runs it: as if its key had been
    /// pressed (the controls come up for a moment), and only over a video.
    pub(super) fn run_player_shortcut(&mut self, action: impl FnOnce(&mut App)) {
        self.last_key = Instant::now();
        if !crate::keys::ctx_of(self).has_media {
            return;
        }
        action(self);
        self.poke();
    }

    /// Shows the bezel icon of the play/pause toggle that is about to happen: play for a
    /// paused (or ended) video, pause for a playing one.
    pub fn flash_pause_toggle(&self) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        // The play page of a song: the song's play/pause (a click on its stage).
        let was_paused = if self.song_stage_front() {
            !self.music_playing()
        } else {
            self.video_state().paused || self.video_state().eof
        };
        self.flash(
            if was_paused {
                icons.get_play()
            } else {
                icons.get_pause()
            },
            "",
        );
    }

    /// The play page of a song is what a click on the player acts on (no video in front).
    pub fn song_stage_front(&self) -> bool {
        self.music_page_open() && !self.has_media() && !self.overlay_exists()
    }

    /// `k` / Space: play or pause, with the bezel icon.
    pub fn toggle_pause_with_bezel(&mut self) {
        // A take is recording in the editor: the player is the take's, so Space and K end the
        // take (as Esc and the stop button do) instead of pausing; no pause sign is flashed.
        if self.video_editing() && self.video_edit_recording() {
            self.video_edit_stop_recording();
            return;
        }
        self.flash_pause_toggle();
        // The video editor plays the result: the removed parts skipped, the edited sound.
        if self.video_editing() {
            self.video_edit_key(crate::edit_host::EditKey::PlayResult);
            return;
        }
        self.video_apply(PlayerCommand::TogglePause);
    }

    pub fn seek_to(&self, target: SeekTarget) {
        self.video_apply(PlayerCommand::Seek(target));
    }

    /// Seeks by `secs` (negative goes back) and counts the skip up in the cue at the video's
    /// edge.
    pub fn skip(&mut self, secs: f64) {
        if secs > 0.0 && self.forward_key_at_end() {
            return;
        }
        // In the editor the skips add up from where the last one was sent, not from where the
        // player has got to (a press that comes before it is there would start from the same place).
        match self.video_edit_skip_target(secs) {
            Some(t) => self.seek_to(SeekTarget::Absolute(t)),
            None => self.seek_to(SeekTarget::Relative(secs)),
        }
        self.skip_cue(secs);
    }

    /// Ctrl+B: the sidebar. Over a video it takes no room: it slides over the picture and goes
    /// again (D-061).
    pub fn toggle_sidebar(&self) {
        let ui = self.ui();
        if self.has_media() {
            ui.set_video_sidebar_open(!ui.get_video_sidebar_open());
        } else {
            ui.invoke_toggle_rail();
        }
    }

    /// `<` and `>`: one speed step slower or faster, with the bezel showing the new speed.
    pub fn step_speed_with_bezel(&mut self, faster: bool) {
        let next = vuna_core::command::step_speed(self.video_state().speed, faster);
        self.video_apply(PlayerCommand::StepSpeed { faster });
        let ui = self.ui();
        self.flash(ui.global::<Icons>().get_speed(), format!("{next}x"));
    }

    pub fn normal_speed_with_bezel(&mut self) {
        self.video_apply(PlayerCommand::SetSpeed(1.0));
        let ui = self.ui();
        self.flash(ui.global::<Icons>().get_speed(), "1x");
    }

    /// The arrow keys up and down: the volume moves by `delta` percent, and the bezel shows
    /// where it went.
    pub fn change_volume_with_bezel(&mut self, delta: f64) {
        let v = (self.video_state().volume + delta).clamp(0.0, 100.0);
        self.video_apply(PlayerCommand::AdjustVolume(delta));
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let icon = if v <= 0.0 {
            icons.get_volume_off()
        } else if v < 50.0 {
            icons.get_volume_down()
        } else {
            icons.get_volume_up()
        };
        self.flash(icon, format!("{v:.0}%"));
    }

    /// `m`: mute or unmute, with the bezel.
    pub fn toggle_mute_with_bezel(&mut self) {
        let muting = !self.video_state().muted;
        self.video_apply(PlayerCommand::ToggleMute);
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        if muting {
            self.flash(icons.get_volume_off(), ui.global::<Strings>().get_muted());
        } else {
            self.flash(
                icons.get_volume_up(),
                format!("{:.0}%", self.video_state().volume),
            );
        }
    }

    /// `c`: subtitles on or off, with the bezel (which says so when there are none).
    pub fn toggle_subtitles_with_bezel(&mut self) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let strings = ui.global::<Strings>();
        if self
            .video_state()
            .tracks_of(TrackKind::Subtitle)
            .next()
            .is_none()
        {
            self.flash_soft(icons.get_cc_off(), strings.get_no_subtitles());
            return;
        }
        let on = self.video_state().selected(TrackKind::Subtitle).is_some()
            && self.video_state().subtitle_visible;
        self.video_apply(PlayerCommand::ToggleSubtitle);
        if on {
            self.flash_soft(icons.get_cc_off(), strings.get_subtitles_off());
        } else {
            self.flash_soft(icons.get_cc_on(), strings.get_subtitles_on());
        }
    }

    /// The CC button reports its new state even when keyboard feedback is disabled.
    pub fn toggle_subtitles_from_button(&mut self) {
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        let state = self.video_state();
        if state.tracks_of(TrackKind::Subtitle).next().is_none() {
            self.note_requested(strings.get_no_subtitles());
            return;
        }
        let on = state.selected(TrackKind::Subtitle).is_some() && state.subtitle_visible;
        self.video_apply(PlayerCommand::ToggleSubtitle);
        self.note_requested(if on {
            strings.get_subtitles_off()
        } else {
            strings.get_subtitles_on()
        });
    }

    /// Shift+C: the next subtitle track.
    pub fn cycle_subtitle_with_bezel(&mut self) {
        self.video_apply(PlayerCommand::CycleSubtitle);
        let ui = self.ui();
        self.flash(ui.global::<Icons>().get_subtitles(), "");
    }

    /// `a`: the next audio track.
    pub fn cycle_audio_with_bezel(&mut self) {
        self.video_apply(PlayerCommand::CycleAudio);
        let ui = self.ui();
        self.flash(
            ui.global::<Icons>().get_volume_up(),
            ui.global::<Strings>().get_audio(),
        );
    }

    /// `b`: marks the current moment as a favorite scene, with the bezel. Where a scene is
    /// already, it says so and changes nothing.
    pub fn favorite_scene_with_bezel(&mut self) {
        if let Some(added) = self.add_favorite_scene_here() {
            let ui = self.ui();
            let strings = ui.global::<Strings>();
            let text = if added {
                strings.get_favorite_scene_added()
            } else {
                strings.get_favorite_scene_here()
            };
            self.flash(ui.global::<Icons>().get_scene(), text);
        }
    }

    /// Ctrl+Shift+C: the playing file's path on the clipboard.
    pub fn copy_current_path(&self) {
        if !crate::keys::ctx_of(self).has_media {
            return;
        }
        let video = self.video();
        let path = video.path.clone().or_else(|| {
            video
                .state
                .media
                .as_ref()
                .map(|m| m.path.clone())
                .filter(|p| !p.as_os_str().is_empty())
        });
        if let Some(path) = path {
            self.copy_path(&path);
        }
    }

    /// Opens the side panel on the chapters.
    pub fn show_chapters(&self) {
        let ui = self.ui();
        ui.set_panel_tab(PanelList::Chapters.to_i32());
        ui.set_panel_open(true);
    }
}
