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
    }
}

/// Whether the popover's sound is muted (its own switch, not a solo elsewhere).
pub(in crate::edit_host::video) fn muted_of(e: &Editor, target: VolumeOf) -> bool {
    let a = e.edl.audio();
    match target {
        VolumeOf::Original => a.original.muted,
        VolumeOf::Clip(id) => a.clip(id).is_some_and(|c| c.muted),
        VolumeOf::Track(id) => a.track(id).is_some_and(|t| t.muted),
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
                _ => {}
            }
            e.sound.volume = Some(target);
            e.sound.volume_drag = None;
            e.sound.stamp += 1;
        });
    }

    pub(in crate::edit_host::video) fn close_volume(&mut self) {
        self.with_sound(|e| {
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
            if !drag.moved {
                e.edl.checkpoint();
                drag.moved = true;
            }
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
            let done = e.edl.edit_audio(|a| set_volume(a, target, 0.0));
            if done {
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
            if e.edl.edit_audio(|a| toggle_mute(a, target)) {
                e.changed_keeping_range();
            }
            e.sound.stamp += 1;
        });
    }
}
