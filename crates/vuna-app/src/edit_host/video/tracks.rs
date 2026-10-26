//! The sound tracks in the editor (`vuna_videoedit::Track`): the header column beside the lanes
//! (name, mute, solo, volume, the track a take goes to) and its menu (rename, add above or below,
//! move, delete). Every change is one step of the edit list's undo history; which track is armed
//! for the next take is the editor's alone (not saved).

use super::Editor;
use crate::app::App;
use crate::{AppWindow, ClipSpan, EditTrack, VideoSoundState};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use vuna_videoedit::{AudioTimeline, TrackKind};

/// The Original track's id in the window's callbacks.
const ORIGINAL: i32 = -1;

/// The tracks' rows and the Original's state for the window.
pub(super) fn push(a: &AudioTimeline, armed: Option<u64>, ui: &AppWindow) {
    let st = ui.global::<VideoSoundState>();
    let rows: Vec<EditTrack> = a
        .tracks
        .iter()
        .map(|t| EditTrack {
            id: t.id as i32,
            name: t.name.clone().into(),
            voice: t.kind == TrackKind::Voice,
            number: t.number as i32,
            muted: t.muted,
            solo: t.solo,
            heard: a.track_heard(t.id),
            db: t.gain_db as f32,
            clips: a.clips.iter().filter(|c| c.track == t.id).count() as i32,
            armed: armed == Some(t.id),
        })
        .collect();
    set_rows(&st, rows);
    st.set_original_solo(a.original.solo);
    st.set_original_heard(a.original_heard());
    // Where the replacing clips that are heard silence the Original.
    let silenced: Vec<ClipSpan> = a
        .silenced_original(f64::INFINITY)
        .into_iter()
        .map(|(s, e)| ClipSpan {
            start: s as f32,
            end: e as f32,
        })
        .collect();
    st.set_silenced(ModelRc::new(VecModel::from(silenced)));
}

/// Hands the window the rows. The same tracks (as when a volume or a mute changes) are updated
/// where they are: the headers under the pointer stay, with their tips and sliders.
fn set_rows(st: &VideoSoundState, rows: Vec<EditTrack>) {
    use slint::Model;
    let model = st.get_tracks();
    if let Some(vec) = model.as_any().downcast_ref::<VecModel<EditTrack>>()
        && vec.row_count() == rows.len()
        && vec.iter().zip(&rows).all(|(old, new)| old.id == new.id)
    {
        for (i, row) in rows.into_iter().enumerate() {
            if vec.row_data(i).as_ref() != Some(&row) {
                vec.set_row_data(i, row);
            }
        }
        return;
    }
    st.set_tracks(ModelRc::new(VecModel::from(rows)));
}

/// Puts the headers' own state back (a rename, a menu, the scroll): it belongs to the editor
/// that was open, and track ids repeat from one video to the next.
pub(super) fn reset_ui(ui: &AppWindow) {
    let st = ui.global::<VideoSoundState>();
    st.set_renaming(-2);
    st.set_track_menu(-2);
    st.set_lanes_scroll(0.0);
    // The settings sheet and the volume slider are the editor's: another one starts without
    // them.
    st.set_settings_open(false);
    st.set_volume_pin(false);
}

impl Editor {
    /// One undo step of a change to the tracks; `false` when nothing changed.
    fn edit_tracks(&mut self, f: impl FnOnce(&mut AudioTimeline) -> bool) -> bool {
        let done = self.edl.edit_audio(f);
        if done {
            // A track's header leaves the timeline as it is: the range stays.
            self.changed_keeping_range();
        }
        self.sound.stamp += 1;
        done
    }
}

impl App {
    fn with_tracks(&mut self, f: impl FnOnce(&mut Editor)) {
        if let Some(e) = self.front_editor_mut() {
            if e.sound.recording() {
                return;
            }
            f(e);
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    fn track_mute(&mut self, id: i32) {
        self.with_tracks(|e| {
            if id == ORIGINAL {
                let m = e.edl.audio().original.muted;
                e.edit_tracks(|a| a.set_original_muted(!m));
            } else if let Some(t) = e.edl.audio().track(id as u64) {
                let m = t.muted;
                e.edit_tracks(|a| a.set_track_muted(id as u64, !m));
            }
        });
    }

    /// Solo on or off; with `only`, this track becomes the only one soloed.
    fn track_solo(&mut self, id: i32, only: bool) {
        self.with_tracks(|e| {
            let a = e.edl.audio();
            let on = if id == ORIGINAL {
                a.original.solo
            } else {
                match a.track(id as u64) {
                    Some(t) => t.solo,
                    None => return,
                }
            };
            e.edit_tracks(|a| {
                let mut changed = false;
                if only && !on {
                    changed |= a.set_original_solo(false);
                    let ids: Vec<u64> = a.tracks.iter().map(|t| t.id).collect();
                    for t in ids {
                        changed |= a.set_track_solo(t, false);
                    }
                }
                changed
                    | if id == ORIGINAL {
                        a.set_original_solo(!on)
                    } else {
                        a.set_track_solo(id as u64, !on)
                    }
            });
        });
    }

    fn track_rename(&mut self, id: i32, name: &str) {
        self.with_tracks(|e| {
            e.edit_tracks(|a| a.rename_track(id as u64, name));
        });
    }

    fn track_delete(&mut self, id: i32) {
        self.with_tracks(|e| {
            let id = id as u64;
            if e.edit_tracks(|a| a.remove_track(id)) {
                if e.sound.armed == Some(id) {
                    e.sound.armed = None;
                }
                if e.sound
                    .selected
                    .is_some_and(|c| e.edl.audio().clip(c).is_none())
                {
                    e.sound.selected = None;
                }
            }
        });
    }

    /// A new empty track at `index` (top to bottom; past the end is the bottom).
    fn track_add(&mut self, index: i32) {
        self.with_tracks(|e| {
            e.edit_tracks(|a| {
                a.add_track(TrackKind::Audio, index.max(0) as usize);
                true
            });
        });
    }

    fn track_move(&mut self, id: i32, by: i32) {
        self.with_tracks(|e| {
            let Some(i) = e.edl.audio().track_index(id as u64) else {
                return;
            };
            let to = (i as i64 + i64::from(by)).max(0) as usize;
            e.edit_tracks(|a| a.move_track(id as u64, to));
        });
    }

    /// The track the next take goes to, or back to the automatic choice (the same one again,
    /// or -1).
    fn track_arm(&mut self, id: i32) {
        self.with_tracks(|e| {
            let id = (id >= 0).then_some(id as u64);
            e.sound.armed = if e.sound.armed == id { None } else { id };
            if id.is_some() {
                e.touch_lane(id);
            }
            e.sound.stamp += 1;
        });
    }
}

/// Connects the track headers' callbacks.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoSoundState>();
    on!(app, st.on_track_mute, |a, id| a.track_mute(id));
    on!(app, st.on_track_solo, |a, id, only| a.track_solo(id, only));
    on!(app, st.on_track_rename, |a, id, name| a
        .track_rename(id, &name));
    on!(app, st.on_track_delete, |a, id| a.track_delete(id));
    on!(app, st.on_track_add, |a, index| a.track_add(index));
    on!(app, st.on_track_move, |a, id, by| a.track_move(id, by));
    on!(app, st.on_track_arm, |a, id| a.track_arm(id));
}

#[cfg(test)]
mod tests {
    use super::super::sound;
    use super::super::testing::editor;
    use vuna_videoedit::{AudioClip, ClipKind};

    #[test]
    fn a_tracks_mute_or_name_keeps_the_dragged_range_and_its_play() {
        let mut e = editor();
        e.edl.edit_audio(|a| {
            a.place(
                AudioClip::new("t1.wav", 3.0, 5.0, ClipKind::Recording),
                None,
            );
            true
        });
        let track = e.edl.audio().tracks[0].id;
        e.set_range(10.0, 20.0);
        e.range_released(10.0, true);
        e.range_play_press(10.0, true);
        assert!(e.edit_tracks(|a| a.set_track_muted(track, true)));
        assert!(e.edit_tracks(|a| a.rename_track(track, "Retake")));
        assert_eq!(e.parts.range, Some((10.0, 20.0)));
        assert!(e.range_playing(false), "the range plays on");
    }

    #[test]
    fn track_changes_are_undone_one_by_one_and_a_rename_keeps_the_preview_mix() {
        let mut e = editor();
        e.edl.edit_audio(|a| {
            a.place(
                AudioClip::new("t1.wav", 3.0, 5.0, ClipKind::Recording),
                None,
            );
            a.place(
                AudioClip::new("t2.wav", 3.0, 6.0, ClipKind::Recording),
                None,
            );
            true
        });
        let tracks: Vec<u64> = e.edl.audio().tracks.iter().map(|t| t.id).collect();
        assert_eq!(tracks.len(), 2);
        let mix = sound::plan_audio(&e).unwrap();
        assert!(e.edit_tracks(|a| a.rename_track(tracks[1], "Retake")));
        assert_eq!(
            sound::plan_audio(&e).unwrap(),
            mix,
            "a name is no new sound"
        );
        assert!(e.edit_tracks(|a| a.set_track_muted(tracks[0], true)));
        assert_ne!(sound::plan_audio(&e).unwrap(), mix);
        assert!(e.edit_tracks(|a| a.remove_track(tracks[1])));
        assert_eq!(e.edl.audio().clips.len(), 1);
        assert!(!e.edit_tracks(|a| a.remove_track(tracks[1])));
        // Undo brings the track and its take back, then the mute, then the name.
        assert!(e.edl.undo());
        assert_eq!(e.edl.audio().clips.len(), 2);
        assert!(e.edl.undo());
        assert!(!e.edl.audio().tracks[0].muted);
        assert!(e.edl.undo());
        assert_eq!(e.edl.audio().tracks[1].name, "");
    }
}
