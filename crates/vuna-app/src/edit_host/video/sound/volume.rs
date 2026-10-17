//! The volume popover of the original sound, a clip or a track: its slider (one undo step per
//! drag) and its mute.

use super::*;

/// A press on the volume slider, while it lasts: the first change takes the undo step.
#[derive(Clone, Copy, Default)]
pub(in crate::edit_host::video) struct VolumeDrag {
    pub(in crate::edit_host::video) moved: bool,
}

/// Whose volume the popover shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::edit_host::video) enum VolumeOf {
    Original,
    Clip(u64),
    Track(u64),
    /// A part of a lane turned down or up (a gain region), by its id.
    Region(u64),
}

/// A volume as the slider gives it: whole percents from 0 to 200 (100 is the sound as it is),
/// as decibels. 100 gives exactly 0 dB, and 0 the lowest gain (silent).
pub(in crate::edit_host::video) fn slider_db(percent: f64) -> f64 {
    if !percent.is_finite() {
        return 0.0;
    }
    percent_to_db(percent.round().clamp(0.0, MAX_PERCENT))
}

/// The volume of a clip, a track or the original sound, dB.
pub(in crate::edit_host::video) fn volume_of(e: &Editor, target: VolumeOf) -> f64 {
    let a = e.edl.audio();
    match target {
        VolumeOf::Original => a.original.gain_db,
        VolumeOf::Clip(id) => a.clip(id).map_or(0.0, |c| c.gain_db),
        VolumeOf::Track(id) => a.track(id).map_or(0.0, |t| t.gain_db),
        VolumeOf::Region(id) => a.region(id).map_or(0.0, |(_, r)| r.gain_db),
    }
}

/// Whether the popover's sound is muted (its own switch, not a solo elsewhere).
pub(in crate::edit_host::video) fn muted_of(e: &Editor, target: VolumeOf) -> bool {
    let a = e.edl.audio();
    match target {
        VolumeOf::Original => a.original.muted,
        VolumeOf::Clip(id) => a.clip(id).is_some_and(|c| c.muted),
        VolumeOf::Track(id) => a.track(id).is_some_and(|t| t.muted),
        VolumeOf::Region(id) => a.region(id).is_some_and(|(_, r)| r.muted),
    }
}

/// Mutes the popover's sound, or turns it on again: one undo step.
pub(in crate::edit_host::video) fn toggle_mute(a: &mut AudioTimeline, target: VolumeOf) -> bool {
    match target {
        VolumeOf::Original => {
            let m = a.original.muted;
            a.set_original_muted(!m)
        }
        VolumeOf::Clip(id) => {
            let m = a.clip(id).is_some_and(|c| c.muted);
            a.set_muted(id, !m)
        }
        VolumeOf::Track(id) => {
            let m = a.track(id).is_some_and(|t| t.muted);
            a.set_track_muted(id, !m)
        }
        VolumeOf::Region(id) => {
            let m = a.region(id).is_some_and(|(_, r)| r.muted);
            a.set_region_muted(id, !m)
        }
    }
}

/// Sets the volume of `target` (the caller decides about the undo step).
pub(in crate::edit_host::video) fn set_volume(
    a: &mut AudioTimeline,
    target: VolumeOf,
    db: f64,
) -> bool {
    match target {
        VolumeOf::Original => a.set_original_gain(db),
        VolumeOf::Clip(id) => a.set_gain(id, db),
        VolumeOf::Track(id) => a.set_track_gain(id, db),
        VolumeOf::Region(id) => a.set_region_gain(id, db),
    }
}

impl App {
    /// The volume slider of a clip, a track or the original sound (the pointer on its button,
    /// or a right click on a clip). Asking again for the one showing changes nothing; closing
    /// is `close_volume`'s.
    pub(in crate::edit_host::video) fn open_volume_of(&mut self, target: VolumeOf) {
        self.with_sound(|e| {
            if e.sound.recording() {
                return;
            }
            if e.sound.volume == Some(target) {
                return;
            }
            match target {
                VolumeOf::Clip(id) => {
                    if e.edl.audio().clip(id).is_none() {
                        return;
                    }
                    e.select_clip(Some(id));
                }
                VolumeOf::Track(id) if e.edl.audio().track(id).is_none() => return,
                VolumeOf::Region(id) => {
                    if e.edl.audio().region(id).is_none() {
                        return;
                    }
                    e.select_region(Some(id));
                }
                _ => {}
            }
            e.sound.volume = Some(target);
            e.sound.volume_drag = None;
            e.sound.stamp += 1;
        });
    }

    pub(in crate::edit_host::video) fn close_volume(&mut self) {
        self.with_sound(|e| {
            e.settle_new_region();
            e.sound.volume = None;
            e.sound.volume_drag = None;
            e.sound.stamp += 1;
        });
    }

    pub(in crate::edit_host::video) fn volume_begin(&mut self) {
        self.with_sound(|e| {
            if e.sound.volume.is_some() {
                e.sound.volume_drag = Some(VolumeDrag::default());
            }
        });
    }

    /// The slider moved to `percent`: one undo step for the whole drag, taken on its first
    /// change.
    pub(in crate::edit_host::video) fn volume_set(&mut self, percent: f64) {
        self.with_sound(|e| {
            let Some(target) = e.sound.volume else { return };
            let db = slider_db(percent);
            let current = volume_of(e, target);
            if (current - db).abs() < 1e-9 {
                return;
            }
            let mut drag = e.sound.volume_drag.unwrap_or_default();
            // A region made for this popover: its making's step takes the change too.
            let fresh = matches!(target, VolumeOf::Region(id) if e.sound.new_region == Some(id));
            if !drag.moved && !fresh {
                e.edl.checkpoint();
            }
            drag.moved = !fresh;
            e.sound.volume_drag = Some(drag);
            let changed = set_volume(&mut e.edl.untracked().audio, target, db);
            if changed {
                e.version += 1;
                e.sound.stamp += 1;
            }
        });
    }

    pub(in crate::edit_host::video) fn volume_end(&mut self) {
        self.with_sound(|e| {
            e.end_drags();
            e.sound.stamp += 1;
        });
    }

    pub(in crate::edit_host::video) fn volume_reset(&mut self) {
        self.with_sound(|e| {
            let Some(target) = e.sound.volume else { return };
            e.sound.volume_drag = None;
            if matches!(target, VolumeOf::Region(id) if e.sound.new_region == Some(id)) {
                set_volume(&mut e.edl.untracked().audio, target, 0.0);
                e.version += 1;
            } else if e.edl.edit_audio(|a| set_volume(a, target, 0.0)) {
                e.changed_keeping_range();
            }
            e.sound.stamp += 1;
        });
    }

    /// The mute switch at the bottom of the volume popover: the popover's own sound.
    pub(in crate::edit_host::video) fn volume_mute(&mut self) {
        self.with_sound(|e| {
            let Some(target) = e.sound.volume else { return };
            e.sound.volume_drag = None;
            if matches!(target, VolumeOf::Region(id) if e.sound.new_region == Some(id)) {
                toggle_mute(&mut e.edl.untracked().audio, target);
                e.version += 1;
            } else if e.edl.edit_audio(|a| toggle_mute(a, target)) {
                e.changed_keeping_range();
            }
            e.sound.stamp += 1;
        });
    }
}

impl Editor {
    /// Chooses the gain region `id` (or none): the other choices are let go.
    pub(in crate::edit_host::video) fn select_region(&mut self, id: Option<u64>) {
        if self.sound.region != id {
            self.sound.region = id;
            self.sound.stamp += 1;
        }
        if id.is_some() {
            self.let_go(super::super::Chosen::Region);
        }
    }

    /// "Volume of this part" over the dragged range: a region over it on the Original (or the
    /// one there already, exactly over it), whose volume the popover then shows. A region
    /// left at 100% when the popover closes goes again, leaving no step.
    pub(in crate::edit_host::video) fn range_region(&mut self) -> Option<u64> {
        let (a, b) = self.parts.range?;
        if self.sound.recording() {
            return None;
        }
        let existing = self
            .edl
            .audio()
            .regions(None)
            .iter()
            .find(|r| (r.start - a).abs() < 1e-6 && (r.end - b).abs() < 1e-6)
            .map(|r| r.id);
        let id = match existing {
            Some(id) => id,
            None => {
                self.edl.checkpoint();
                let id = self.edl.untracked().audio.add_region(None, a, b, 0.0)?;
                self.sound.new_region = Some(id);
                id
            }
        };
        self.sound.region = Some(id);
        self.sound.volume = Some(VolumeOf::Region(id));
        self.sound.volume_drag = None;
        self.sound.stamp += 1;
        self.version += 1;
        Some(id)
    }

    /// A region made for the popover and left as it was (100%, not muted) goes again, its
    /// step with it; one that was changed keeps the step of its making.
    pub(in crate::edit_host::video) fn settle_new_region(&mut self) {
        let Some(id) = self.sound.new_region.take() else {
            return;
        };
        let unchanged = self
            .edl
            .audio()
            .region(id)
            .is_none_or(|(_, r)| !r.changes());
        if unchanged {
            self.edl.untracked().audio.remove_region(id);
            if self.sound.region == Some(id) {
                self.sound.region = None;
            }
            self.edl.drop_checkpoint_if_unchanged();
            self.version += 1;
        } else {
            self.changed_keeping_range();
        }
        self.sound.stamp += 1;
    }

    /// Delete with a region chosen: it goes (one undo step). `false` when none is chosen.
    pub(in crate::edit_host::video) fn delete_selected_region(&mut self) -> bool {
        let Some(id) = self.sound.region.take() else {
            return false;
        };
        if self.sound.volume == Some(VolumeOf::Region(id)) {
            self.sound.volume = None;
        }
        self.settle_new_region();
        if self.edl.edit_audio(|a| a.remove_region(id)) {
            self.changed_keeping_range();
        }
        self.sound.stamp += 1;
        true
    }

    /// A region's edges dragged to `[start, end)` and let go: one undo step.
    pub(in crate::edit_host::video) fn region_span(
        &mut self,
        id: u64,
        start: f64,
        end: f64,
    ) -> bool {
        self.settle_new_region();
        if self.edl.edit_audio(|a| a.set_region_span(id, start, end)) {
            self.changed_keeping_range();
            self.sound.stamp += 1;
            return true;
        }
        false
    }
}

impl App {
    /// The button over the dragged range: its volume, in the popover above the button at
    /// (`x`, `y`) in the window.
    pub(in crate::edit_host::video) fn range_volume(&mut self) {
        self.with_sound(|e| {
            e.range_region();
        });
    }

    /// A press on a region's band (choose it), and its edges let go at new places.
    pub(in crate::edit_host::video) fn region_press(&mut self, id: u64) {
        self.with_sound(|e| {
            if e.edl.audio().region(id).is_some() {
                e.select_region(Some(id));
            }
        });
    }

    pub(in crate::edit_host::video) fn region_span_to(&mut self, id: u64, start: f64, end: f64) {
        self.with_sound(|e| {
            e.region_span(id, start, end);
        });
    }
}

#[cfg(test)]
mod region_tests {
    use super::super::super::testing::editor;
    use super::*;

    #[test]
    fn the_volume_of_a_range_is_a_region_kept_only_when_changed() {
        let mut e = editor();
        assert_eq!(e.range_region(), None, "no range");
        e.parts.range = Some((2.0, 3.0));
        // Opened and closed without a change: nothing is left, no step.
        let id = e.range_region().unwrap();
        assert_eq!(e.sound.volume, Some(VolumeOf::Region(id)));
        e.settle_new_region();
        assert!(e.edl.audio().regions(None).is_empty());
        assert_eq!(e.edl.undo_steps(), 0);
        // Muted: one step, and it is chosen.
        let id = e.range_region().unwrap();
        toggle_mute(&mut e.edl.untracked().audio, VolumeOf::Region(id));
        e.settle_new_region();
        assert_eq!(e.edl.undo_steps(), 1);
        assert!(muted_of(&e, VolumeOf::Region(id)));
        assert_eq!(e.sound.region, Some(id));
        // The same range again finds it.
        assert_eq!(e.range_region(), Some(id));
        // Its edges moved, then Delete: a step each, and Undo brings it back.
        assert!(e.region_span(id, 1.5, 3.0));
        e.sound.region = Some(id);
        assert!(e.delete_selected_region());
        assert!(e.edl.audio().regions(None).is_empty());
        assert!(e.undo_step());
        assert_eq!(e.edl.audio().regions(None)[0].start, 1.5);
        // Choosing another thing lets the region go.
        e.select_region(Some(id));
        e.let_go(super::super::super::Chosen::Parts);
        assert_eq!(e.sound.region, None);
    }
}
