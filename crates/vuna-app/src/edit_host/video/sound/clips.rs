//! The clips on the sound tracks: chosen, dragged (also onto another track, or below the last one
//! for a new track), trimmed by their edges, deleted, and sound files dropped on the band.

use super::*;

/// A press on a clip, while its drag lasts.
#[derive(Clone)]
pub(in crate::edit_host::video) struct Drag {
    pub(in crate::edit_host::video) id: u64,
    /// Tracks made by dragging the clip below the last one (removed again if left empty).
    pub(in crate::edit_host::video) made: Vec<u64>,
    /// 0 the whole clip, 1 its start edge, 2 its end edge.
    pub(in crate::edit_host::video) edge: i32,
    /// Where the pointer was pressed, timeline seconds.
    pub(in crate::edit_host::video) from: f64,
    /// The clip then: `at`, the start edge, the end edge.
    pub(in crate::edit_host::video) at: f64,
    pub(in crate::edit_host::video) start: f64,
    pub(in crate::edit_host::video) end: f64,
    /// An undo step was taken (on the first move).
    pub(in crate::edit_host::video) moved: bool,
}

/// Where on the timeline a file dropped at `pointer_x` (window points) goes: under the pointer
/// when it is over the strip (`left`, `strip_px` wide, showing `view`), else at the playhead.
/// Never NaN (a strip not laid out yet has no width), always within `[0, duration]`.
pub(in crate::edit_host::video) fn drop_time(
    pointer_x: Option<f64>,
    left: f64,
    strip_px: f64,
    view: (f64, f64),
    position: f64,
    duration: f64,
) -> f64 {
    let (a, b) = view;
    let t = match pointer_x {
        Some(x) if strip_px > 0.0 && x >= left && x <= left + strip_px => {
            a + (x - left) / strip_px * (b - a)
        }
        _ => position,
    };
    let t = if t.is_finite() { t } else { 0.0 };
    t.clamp(0.0, duration.max(0.0))
}

impl Editor {
    pub(in crate::edit_host::video) fn select_clip(&mut self, id: Option<u64>) {
        if self.sound.selected != id {
            self.sound.selected = id;
            self.sound.stamp += 1;
        }
        if let Some(id) = id {
            self.let_go(super::super::Chosen::Clip);
            if let Some(track) = self.edl.audio().clip(id).map(|c| c.track) {
                self.touch_lane(Some(track));
            }
        }
    }

    /// Ends a clip drag or a volume drag where it is (its release did not come: the editor was
    /// left, the pointer was taken away), as the release would.
    pub(in crate::edit_host::video) fn end_drags(&mut self) {
        self.end_mask_drag();
        self.end_trim();
        self.settle_new_region();
        if self.sound.drag.is_some() {
            self.release_clip();
            self.sound.stamp += 1;
        }
        if let Some(d) = self.sound.volume_drag.take() {
            if d.moved {
                if self.edl.drop_checkpoint_if_unchanged() {
                    self.version += 1;
                } else {
                    self.changed();
                }
            }
            self.sound.stamp += 1;
        }
    }

    /// A clip or a volume is being dragged.
    pub(in crate::edit_host::video) fn dragging(&self) -> bool {
        self.sound.drag.is_some() || self.sound.volume_drag.is_some() || self.masks.live.is_some()
    }

    /// Delete with a clip chosen: the clip goes (one undo step). `false` when none is chosen.
    pub(in crate::edit_host::video) fn delete_selected_clip(&mut self) -> bool {
        let Some(id) = self.sound.selected.take() else {
            return false;
        };
        if self.edl.edit_audio(|a| a.remove(id)) {
            self.changed();
        }
        self.sound.stamp += 1;
        true
    }

    /// A press on clip `id` (`edge`: 0 the clip, 1 its start, 2 its end) at `t`.
    pub(in crate::edit_host::video) fn press_clip(&mut self, id: u64, edge: i32, t: f64) {
        {
            let e = self;
            let Some(c) = e.edl.audio().clip(id) else {
                return;
            };
            e.sound.drag = Some(Drag {
                id: c.id,
                made: Vec::new(),
                edge,
                from: t,
                at: c.at,
                start: c.at,
                end: c.end(),
                moved: false,
            });
            e.select_clip(Some(c.id));
            // A press elsewhere puts the volume popover away.
            e.sound.volume = None;
        }
    }

    /// The pointer moved by `t` seconds from the press, over the lane `row` (0 the first clip
    /// track; -1 when the clip is not moved to another track, past the last one a new track).
    pub(in crate::edit_host::video) fn drag_clip(&mut self, t: f64, row: i32) {
        {
            let e = self;
            let Some(mut d) = e.sound.drag.clone() else {
                return;
            };
            let by = t - d.from;
            // An end (or the clip) stops on the playhead, a cut or an end of another bar.
            let spp = (e.strip.view.1 - e.strip.view.0) / e.strip.px.max(1.0);
            let id = d.id as i64;
            let by = match d.edge {
                1 => super::super::snap::near(d.start + by, spp, super::super::snap::CLIP, id)
                    .map_or(by, |p| p - d.start),
                2 => super::super::snap::near(d.end + by, spp, super::super::snap::CLIP, id)
                    .map_or(by, |p| p - d.end),
                _ => {
                    by + super::super::snap::move_by(
                        d.at + by,
                        d.end + by,
                        spp,
                        super::super::snap::CLIP,
                        id,
                    )
                }
            };
            let current = e.edl.audio().clip(d.id).map(|c| c.track);
            let wanted = if d.edge == 0 && row >= 0 {
                let rows = &e.edl.audio().tracks;
                match rows.get(row as usize) {
                    Some(tr) => Some(tr.id),
                    // Below the last track: a new one (made once per drag).
                    None => Some(0),
                }
            } else {
                None
            };
            let to_track = wanted.filter(|w| Some(*w) != current);
            if !d.moved {
                if by.abs() < 1e-6 && to_track.is_none() {
                    return;
                }
                e.edl.checkpoint();
                d.moved = true;
            }
            let a = &mut e.edl.untracked().audio;
            let mut changed = match d.edge {
                1 => a.trim_start(d.id, d.start + by),
                2 => a.trim_end(d.id, d.end + by),
                _ => a.move_clip(d.id, d.at + by),
            };
            if let Some(mut track) = to_track {
                if track == 0 {
                    // Below the last track: one made during this drag, or a new one.
                    let kind = match a.clip(d.id).map(|c| c.kind) {
                        Some(ClipKind::Recording) => vuna_videoedit::TrackKind::Voice,
                        _ => vuna_videoedit::TrackKind::Audio,
                    };
                    track = match d.made.last() {
                        Some(&m) if Some(m) != current => m,
                        Some(_) => 0,
                        None => {
                            let id = a.add_track(kind, usize::MAX);
                            d.made.push(id);
                            id
                        }
                    };
                }
                if track != 0 {
                    changed |= a.set_clip_track(d.id, track);
                }
            }
            e.sound.drag = Some(d);
            if changed {
                e.version += 1;
                e.sound.stamp += 1;
            }
        }
    }

    /// What reads the length of a sound file to place at a time, on a worker, and hands it to
    /// `pick_up_sound`.
    fn sound_reader(
        &self,
        weak: slint::Weak<AppWindow>,
    ) -> impl FnOnce(PathBuf, f64) + Send + 'static {
        let (slot, cancel) = (self.sound.imports.clone(), self.sound.cancel.clone());
        move |file, at| {
            let secs = find_tools().ok().and_then(|t| t.audio_secs(&file, &cancel));
            slot.locked().push((file, at, secs));
            crate::app::notify::tick(&weak);
        }
    }

    /// The press ends: one undo step for the whole drag (none when it ended where it began).
    pub(in crate::edit_host::video) fn release_clip(&mut self) {
        {
            let e = self;
            if let Some(d) = e.sound.drag.take()
                && d.moved
            {
                // Tracks this drag made and left empty go again.
                let a = &mut e.edl.untracked().audio;
                for id in &d.made {
                    if !a.clips.iter().any(|c| c.track == *id) {
                        a.remove_track(*id);
                    }
                }
                // One undo step for the drag (noted in the editor's order of steps), or none
                // when it ended where it began.
                if e.edl.drop_checkpoint_if_unchanged() {
                    e.version += 1;
                } else {
                    // The clip moved is the one heard where it now overlaps another of its
                    // track.
                    e.edl.untracked().audio.raise_clip(d.id);
                    e.changed();
                }
            }
        }
    }
}

impl App {
    /// A file dropped while the editor shows: a sound file becomes a clip where it was dropped
    /// on the strip (or at the playhead). `false` when the editor is not in front, so the drop
    /// goes its usual way.
    pub fn video_edit_drop_sound(&mut self, path: &Path) -> bool {
        // A song is only cut: a file dropped on it goes its usual way.
        if self.front_editor().is_none_or(|e| e.audio) {
            return false;
        }
        let ui = self.ui();
        let pointer_x = crate::pointer::in_points(&ui).map(|(x, _)| x);
        let left = f64::from(ui.global::<VideoSoundState>().get_strip_left());
        let position = self.state().position;
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        let at = drop_time(
            pointer_x,
            left,
            e.strip.px,
            e.strip.view,
            position,
            e.edl.duration(),
        );
        e.sound.importing += 1;
        let (read, file) = (e.sound_reader(weak), path.to_path_buf());
        crate::spawn::named("vuna-edit-import", move || read(file, at));
        true
    }

    /// The "add a sound file" button: a file dialog, then the file goes in like a dropped one,
    /// at the playhead.
    pub(in crate::edit_host::video) fn video_edit_add_sound(&mut self) {
        let position = self.state().position;
        let (dialog, parent) = crate::dialog::parented(&self.ui(), rfd::AsyncFileDialog::new());
        let future = dialog.set_title("Sound").pick_file();
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut().filter(|e| !e.audio) else {
            return;
        };
        let at = position.clamp(0.0, e.edl.duration());
        let read = e.sound_reader(weak);
        crate::spawn::named("vuna-edit-add-sound", move || {
            if let Some(file) = pollster::block_on(future) {
                // The edit names the sound file: the next export reads it again.
                crate::access::keep(file.path());
                read(file.path().to_path_buf(), at);
            }
        });
    }

    pub(in crate::edit_host::video) fn clip_press(&mut self, id: i32, edge: i32, t: f64) {
        self.with_clips(|e| e.press_clip(id as u64, edge, t));
    }

    pub(in crate::edit_host::video) fn clip_drag(&mut self, t: f64, row: i32) {
        self.with_clips(|e| e.drag_clip(t, row));
    }

    pub(in crate::edit_host::video) fn clip_release(&mut self) {
        self.with_sound(|e| e.release_clip());
    }

    pub(in crate::edit_host::video) fn clip_set_replace(&mut self, replace: bool) {
        self.with_clips(|e| {
            let Some(id) = e.sound.selected else { return };
            let mode = if replace {
                ClipMode::Replace
            } else {
                ClipMode::Mix
            };
            if e.edl.edit_audio(|a| a.set_mode(id, mode)) {
                e.changed();
            }
            e.sound.stamp += 1;
        });
    }
}
