//! The editor's keys and tool buttons, and choosing the parts they act on.

use super::*;

/// Whether the part the Use / Do not use switch acts on is used now: any of the chosen parts, or,
/// when none is chosen, the part under the playhead (the same parts `Editor::targets` gives).
pub(super) fn targets_kept(edl: &EditList, selected: &[usize], position: f64) -> bool {
    let kept_at = |i: usize| edl.segments().get(i).is_none_or(|s| s.kept);
    if selected.is_empty() {
        kept_at(edl.segment_at(position))
    } else {
        selected.iter().any(|&i| kept_at(i))
    }
}

/// What is chosen: one kind at a time, so Delete removes what was chosen last.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Chosen {
    Parts,
    Range,
    Clip,
    Mask,
    Overlay,
    Region,
    /// None of them: a press on an empty part of the track headers lets go of everything.
    Nothing,
}

impl Editor {
    /// Lets go of everything chosen but `keep`.
    pub(super) fn let_go(&mut self, keep: Chosen) {
        if keep != Chosen::Parts {
            self.parts.selected.clear();
            self.parts.anchor = None;
        }
        if keep != Chosen::Range {
            self.parts.range = None;
        }
        if keep != Chosen::Clip {
            self.select_clip(None);
        }
        if keep != Chosen::Mask && self.masks.ui.select(None) {
            self.masks.picking = false;
        }
        if keep != Chosen::Overlay {
            self.overlays.ui.select(None);
        }
        if keep != Chosen::Region && self.sound.region.take().is_some() {
            self.sound.stamp += 1;
        }
        self.pushed.forget();
    }

    pub(super) fn select(&mut self, indices: Vec<usize>) {
        self.parts.anchor = indices.first().copied();
        self.parts.selected = indices;
    }

    /// The segments the tools act on: the chosen ones, else the one under the playhead.
    pub(super) fn targets(&self, position: f64) -> Vec<usize> {
        if self.parts.selected.is_empty() {
            vec![self.edl.segment_at(position)]
        } else {
            self.parts.selected.clone()
        }
    }
}

impl App {
    /// The play button of the control bar and a click on the picture while editing: what Space
    /// does (the result with the edited sound; a take keeps the player).
    pub fn video_edit_play_result(&mut self) {
        if !self.video_edit_recording() {
            self.video_edit_key(EditKey::PlayResult);
        }
    }

    /// Esc: a take, an open panel, the microphone test, the export sheet, then the editor.
    /// `false` when none of them is open.
    pub fn video_edit_escape(&mut self) -> bool {
        if self.video_edit_stop_recording() {
            return true;
        }
        // An open panel closes first, then a microphone test still running.
        if self.escape_popover() {
            return true;
        }
        // A chosen motion point is let go first (the mask or overlay stays chosen).
        if let Some(e) = self.front_editor_mut() {
            let mut done = false;
            for ui in [&mut e.masks.ui, &mut e.overlays.ui] {
                done |= ui.key().is_some() && ui.select_key(None);
            }
            if done {
                e.pushed.forget();
                self.video_edit_sync();
                return true;
            }
        }
        if self.front_editor().is_some_and(|e| e.sound.mic.is_on()) {
            self.mic_test(false);
            return true;
        }
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        if e.export.sheet_open {
            if !e.exporting() {
                e.export.sheet_open = false;
                if !matches!(e.export.job, Job::Running(_)) {
                    e.export.job = Job::Idle;
                }
                e.pushed.forget();
                self.video_edit_sync();
            }
            return true;
        }
        if e.exporting() {
            // The sheet was put away: Esc brings it back, with its Stop.
            e.export.sheet_open = true;
            e.pushed.forget();
            self.video_edit_sync();
            return true;
        }
        self.video_edit_close();
        true
    }

    /// The editor's keys and tool buttons.
    pub fn video_edit_key(&mut self, key: EditKey) {
        let position = self.state().position;
        let paused = self.state().paused;
        if key == EditKey::Remove
            && (self.lane_delete(lanes::Kind::Mask) || self.lane_delete(lanes::Kind::Overlay))
        {
            return;
        }
        if key == EditKey::Remove
            && let Some(e) = self.front_editor_mut()
            && e.delete_selected_region()
        {
            e.pushed.forget();
            self.video_edit_sync();
            return;
        }
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.index.is_none() && !matches!(key, EditKey::Undo | EditKey::Redo) {
            // Not read yet: the space bar is the plain play and pause.
            if matches!(key, EditKey::PlayResult | EditKey::PlayOriginal) {
                self.apply(PlayerCommand::TogglePause);
            }
            return;
        }
        // Space (and the play button) while only the range plays or is held: its own pause.
        if key == EditKey::PlayResult && e.parts.range_play.is_some() && !e.sound.recording() {
            let (seek, play) = e.range_play_press(position, paused);
            self.range_player(seek, play, paused);
            return;
        }
        // A take is running: the timeline stays as it is, and the player is the take's. Space
        // and K do nothing then either (Esc or the stop button end the take); the control bar's
        // pause sign is not flashed for a key that did nothing (see `keys.rs`).
        if e.sound.recording() {
            return;
        }
        // Undo and Redo wait for a drag to end: its one step is taken when it is let go.
        if matches!(key, EditKey::Undo | EditKey::Redo) && e.dragging() {
            return;
        }
        let mut seek: Option<f64> = None;
        let mut play: Option<bool> = None;
        let mut step: Option<bool> = None;
        match key {
            EditKey::Split => {
                let at = position;
                if let Some(i) = e.edl.split(at) {
                    // The part after the playhead is chosen, ready to be removed.
                    e.select(vec![if position >= at {
                        i
                    } else {
                        i.saturating_sub(1)
                    }]);
                    e.changed();
                }
            }
            EditKey::Remove if e.sound.selected.is_some() => {
                e.delete_selected_clip();
            }
            EditKey::Remove if e.parts.range.is_some() => {
                e.remove_dragged_range();
            }
            EditKey::Remove => {
                let chosen = e.targets(position);
                if e.edl.toggle_many(&chosen) {
                    e.select(chosen);
                    e.changed();
                }
            }
            EditKey::Use | EditKey::Skip => {
                let chosen = e.targets(position);
                if e.edl.set_kept_many(&chosen, key == EditKey::Use) {
                    e.select(chosen);
                    e.changed();
                }
            }
            EditKey::SelectAll => {
                let all = (0..e.edl.segments().len()).collect();
                e.select(all);
                e.pushed.forget();
            }
            EditKey::KeepOnly if e.parts.range.is_some() => {
                e.keep_dragged_range();
            }
            EditKey::KeepOnly => {
                let chosen = e.targets(position);
                if e.edl.keep_only(&chosen) {
                    e.select(chosen);
                    e.changed();
                }
            }
            EditKey::Invert => {
                if e.edl.invert() {
                    e.changed();
                }
            }
            EditKey::StartHere => e.mark_range_start(position),
            EditKey::EndHere => e.keep_range_to(position),
            // A frame step pauses the player (mpv's own frame stepping), so a preview ends.
            EditKey::FramePrev | EditKey::FrameNext => {
                e.preview.on = false;
                step = Some(key == EditKey::FrameNext);
            }
            // The last change of the cuts or of the masks, whichever came last.
            EditKey::Undo => {
                e.undo_step();
            }
            EditKey::Redo => {
                e.redo_step();
            }
            EditKey::Preview => {
                if e.preview.on {
                    e.preview.on = false;
                    play = Some(false);
                } else if e.edl.has_changes() {
                    (seek, play) = e.start_preview(position);
                }
            }
            // Space: plays or pauses the result. With nothing changed the result is the video.
            EditKey::PlayResult => {
                e.preview.original = false;
                if e.preview.on && paused && e.preview_waiting() {
                    // Waiting for the edited sound: Space gives the wait up.
                    e.preview.on = false;
                } else if !paused {
                    e.preview.on = false;
                    play = Some(false);
                } else if e.edl.has_changes() {
                    (seek, play) = e.start_preview(position);
                } else {
                    play = Some(true);
                }
            }
            // Shift+Space: the video as it was. While the result plays this goes on with the
            // original from the same place.
            EditKey::PlayOriginal => {
                if e.preview.on {
                    e.preview.on = false;
                    play = Some(true);
                } else {
                    play = Some(paused);
                }
                e.preview.original = play == Some(true);
            }
        }
        if let Some(t) = seek {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        if let Some(forward) = step {
            self.apply(PlayerCommand::FrameStep { forward });
        }
        match play {
            Some(true) if paused => self.apply(PlayerCommand::Play),
            Some(false) if !paused => self.apply(PlayerCommand::Pause),
            _ => {}
        }
        self.video_edit_sync();
    }

    /// A press on the time ruler: the part there is chosen, and the playhead follows the pointer
    /// as the player's seek bar does: a video that plays is held while the pointer is down and
    /// plays on from where it is let go (`ruler_release`).
    pub(super) fn video_edit_ruler_press(&mut self, t: f64) {
        let past_end = self
            .front_editor()
            .is_some_and(|e| t > e.edl.duration() || e.sound.recording());
        if past_end {
            self.video_edit_pick(t, 0);
            return;
        }
        self.video_edit_pick(t, 4);
        if let Some(e) = self.front_editor_mut() {
            // The pause of the hold is no end of the preview.
            if e.preview.on {
                e.preview.seek = None;
                e.preview.since = Some((Instant::now(), false));
            }
        }
        let t = t.clamp(0.0, self.front_editor().map_or(t, |e| e.edl.duration()));
        if let Some(e) = self.front_editor_mut() {
            e.expect_at(t);
        }
        self.tab().scrub_begin(t);
        self.video_edit_sync();
    }

    /// The pointer let go of the ruler at `t`: the playhead stays there, and the video plays on
    /// if it played before the press.
    pub(super) fn video_edit_ruler_release(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let t = t.clamp(0.0, e.edl.duration());
        e.expect_at(t);
        if e.preview.on {
            e.preview.seek = None;
            e.preview.since = Some((Instant::now(), false));
        }
        self.tab().scrub_end(Some(t));
        self.video_edit_sync();
    }

    /// A click on a bar or a clip: the playhead goes to the place, and a result that plays
    /// plays on from it.
    pub(super) fn video_edit_go_to(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        let t = t.clamp(0.0, e.edl.duration());
        e.expect_at(t);
        if e.preview.on {
            e.preview.seek = None;
            e.preview.since = Some((Instant::now(), true));
        }
        self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        self.video_edit_sync();
    }

    /// A double click on the ruler: goes there and plays the result from it.
    pub(super) fn video_edit_play_at(&mut self, t: f64) {
        self.video_edit_pick(t, 0);
        if self.front_editor().is_some_and(|e| !e.preview.on) {
            self.video_edit_play_result();
        }
    }

    /// A press on the strip. `mode` 0 chooses the segment there and goes there, 1 (Ctrl or
    /// Command) adds it to or takes it out of the choice, 2 (Shift) chooses everything from the
    /// last one chosen to it. The last two leave the playhead where it is, as 4 does (a press
    /// below the ruler: the part there is chosen, nothing moves, a result playing plays on).
    pub(super) fn video_edit_pick(&mut self, t: f64, mode: i32) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        if t > e.edl.duration() && mode == 0 && self.video_edit_tail_pick(t) {
            return;
        }
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let t = t.clamp(0.0, e.edl.duration());
        let i = e.edl.segment_at(t);
        // A right click inside the range keeps it (its menu acts on it).
        let range = e
            .parts
            .range
            .filter(|(a, b)| mode == 3 && t >= *a && t <= *b);
        e.let_go(Chosen::Parts);
        e.parts.range = range;
        e.sound.volume = None;
        // Going to a place while the result plays goes on playing the result from there.
        let keep_previewing = e.preview.on && matches!(mode, 0 | 3 | 4);
        match mode {
            1 => {
                match e.parts.selected.binary_search(&i) {
                    Ok(at) => {
                        e.parts.selected.remove(at);
                    }
                    Err(at) => e.parts.selected.insert(at, i),
                }
                e.parts.anchor = Some(i);
            }
            2 => {
                let from = e.parts.anchor.unwrap_or(i);
                e.parts.selected = (from.min(i)..=from.max(i)).collect();
                e.parts.anchor = Some(from);
            }
            // A right click: the part under the pointer, unless it is already among the chosen.
            3 => {
                if !e.parts.selected.contains(&i) {
                    e.select(vec![i]);
                }
            }
            _ => e.select(vec![i]),
        }
        e.preview.on = keep_previewing;
        if keep_previewing && mode != 4 {
            // The playing check starts over: the seek is no pause.
            e.preview.seek = None;
            e.preview.since = Some((Instant::now(), true));
        }
        e.pushed.forget();
        if mode == 0 || mode == 3 {
            if let Some(e) = self.front_editor_mut() {
                e.expect_at(t);
            }
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        self.video_edit_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::editor;
    use super::*;

    #[test]
    fn the_tools_act_on_the_chosen_segments_or_the_one_under_the_playhead() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert_eq!(e.targets(30.0), vec![1]);
        e.select(vec![0, 2]);
        assert_eq!(e.targets(30.0), vec![0, 2]);
        assert_eq!(e.parts.anchor, Some(0));
        // A change that leaves fewer segments drops the choice that no longer exists.
        e.parts.selected = vec![1, 7];
        e.parts.anchor = Some(7);
        e.changed();
        assert_eq!(e.parts.selected, vec![1]);
        assert_eq!(e.parts.anchor, None);
    }

    #[test]
    fn the_switch_reads_the_part_under_the_playhead_when_none_is_chosen() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert!(e.edl.set_kept_many(&[1], false));
        assert!(targets_kept(&e.edl, &[], 10.0));
        assert!(!targets_kept(&e.edl, &[], 30.0));
        assert!(targets_kept(&e.edl, &[], 50.0));
        // The chosen parts win over the playhead.
        assert!(!targets_kept(&e.edl, &[1], 10.0));
        assert!(targets_kept(&e.edl, &[0, 1], 30.0));
        // A choice that no longer exists counts as used.
        assert!(targets_kept(&e.edl, &[9], 30.0));
    }

    #[test]
    fn using_and_skipping_set_the_chosen_parts_instead_of_toggling() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert!(e.edl.set_kept_many(&[1], false));
        // Setting a part that is already skipped changes nothing, so the editor can offer both
        // sides of the switch.
        assert!(e.edl.set_kept_many(&[1], true));
        assert!(e.edl.segments()[1].kept);
        assert!(e.edl.set_kept_many(&[0, 2], false));
        assert_eq!(e.edl.kept_ranges(), vec![(20.0, 40.0)]);
    }

    #[test]
    fn one_thing_is_chosen_at_a_time_so_delete_removes_what_was_chosen_last() {
        use vuna_videoedit::{AudioClip, ClipKind};
        let mut e = editor();
        let mut clip = 0;
        e.edl.edit_audio(|a| {
            clip = a.add(AudioClip::new("t.wav", 4.0, 10.0, ClipKind::Recording));
            true
        });
        // A mask is chosen, then a clip is clicked: the clip is what Delete removes.
        e.add_mask(2.0);
        assert!(e.chosen(super::super::lanes::Kind::Mask).is_some());
        e.select_clip(Some(clip));
        assert_eq!(
            e.chosen(super::super::lanes::Kind::Mask),
            None,
            "the mask is no longer chosen"
        );
        assert_eq!(e.sound.selected, Some(clip));
        // Then a range is dragged: the range is what Delete removes.
        e.add_mask(30.0);
        e.set_range(10.0, 20.0);
        assert_eq!(e.sound.selected, None);
        assert_eq!(e.chosen(super::super::lanes::Kind::Mask), None);
        assert!(e.parts.range.is_some());
        // A clip clicked takes the range away again.
        e.select_clip(Some(clip));
        assert_eq!(e.parts.range, None);
    }
}
