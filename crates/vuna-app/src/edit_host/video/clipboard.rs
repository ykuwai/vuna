//! Copy and paste of a mask, a zoom, a video, a picture or a text over the picture: the chosen
//! one is copied (Ctrl or Cmd with C, or the panel's button), and pasted (Ctrl or Cmd with V, or
//! the strip's menu) so that it starts where the playhead is, on the lowest lane free there,
//! with its look and its motion (the motion points move along with it). The copy is the app's,
//! so it can go to another video's editor too; a video's sound goes with it as a new clip.

use super::lanes::Kind;
use super::{App, Editor};
use std::cell::RefCell;
use vuna_videoedit::lane;
use vuna_videoedit::{Mask, OverlayClip, keyframe, overlay};

/// What was copied.
#[derive(Clone)]
enum Copied {
    Mask(Mask),
    /// The overlay, and whether it played its sound.
    Overlay(Box<OverlayClip>, bool),
}

thread_local! {
    static COPIED: RefCell<Option<Copied>> = const { RefCell::new(None) };
}

/// Whether something has been copied that can be pasted.
pub(super) fn has_copy() -> bool {
    COPIED.with(|c| c.borrow().is_some())
}

impl Editor {
    /// Copies the chosen mask or overlay. `false` when none is chosen.
    pub(super) fn copy_track(&self) -> bool {
        let copied = if let Some(m) = self
            .chosen(Kind::Mask)
            .and_then(|id| lane::get(self.edl.masks(), id))
        {
            Copied::Mask(m.clone())
        } else if let Some(o) = self
            .chosen(Kind::Overlay)
            .and_then(|id| lane::get(self.edl.overlays(), id))
        {
            Copied::Overlay(Box::new(o.clone()), overlay::has_sound(o, self.edl.audio()))
        } else {
            return false;
        };
        COPIED.with(|c| *c.borrow_mut() = Some(copied));
        true
    }

    /// Pastes the copy so that it starts at `at`: a new one, chosen, on the lowest free lane.
    /// `false` when there is no copy (or the picture is not read yet).
    pub(super) fn paste_track(&mut self, at: f64) -> bool {
        // A song is only cut: a mask or an overlay copied from a video is not pasted on it.
        if self.index.is_none() || self.sound.recording() || self.audio {
            return false;
        }
        let Some(copied) = COPIED.with(|c| c.borrow().clone()) else {
            return false;
        };
        let duration = self.edl.duration();
        match copied {
            Copied::Mask(mut m) => {
                m.id = lane::next_id(self.edl.masks());
                m.shift(at - m.start, duration);
                m.lane = lane::free_lane(self.edl.masks(), (m.start, m.end), 0, None);
                let id = m.id;
                self.edit_layers(Kind::Mask, |l| {
                    l.masks.push(m);
                    true
                });
                self.choose(Kind::Mask, Some(id));
            }
            Copied::Overlay(o, sound) => {
                let mut o = *o;
                let at = at.clamp(0.0, (duration - self.frame).max(0.0));
                keyframe::shift(&mut o.keyframes, at - o.at);
                o.at = at;
                let mut id = 0;
                self.edit_layers(Kind::Overlay, |l| {
                    id = overlay::add(l, o, sound);
                    true
                });
                self.choose(Kind::Overlay, Some(id));
                // A text is drawn again for its new self.
                self.ensure_texts();
            }
        }
        true
    }
}

impl App {
    /// Ctrl or Cmd with C while editing, with a mask, a zoom or an overlay chosen: it is copied.
    /// `false` when none is chosen (the key then copies the frame, as it always did).
    pub fn video_edit_copy_track(&mut self) -> bool {
        self.front_editor().is_some_and(Editor::copy_track)
    }

    /// Ctrl or Cmd with V (or the strip's menu): the copy is pasted at the playhead.
    pub fn video_edit_paste(&mut self) {
        let position = self.state().position;
        let Some(e) = self.picture_editor() else {
            return;
        };
        e.end_typing();
        if e.paste_track(position) {
            self.video_edit_sync();
        }
    }

    /// Whether a copy waits to be pasted (for the strip's menu).
    pub fn video_edit_can_paste(&self) -> bool {
        has_copy()
            && self
                .front_editor()
                .is_some_and(|e| e.index.is_some() && !e.audio)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{editor, video_index};
    use super::*;
    use std::sync::Arc;
    use vuna_videoedit::mask::Rect;

    fn ready() -> Editor {
        let mut e = editor();
        e.index = Some(Arc::new(video_index()));
        e
    }

    #[test]
    fn a_mask_is_pasted_where_the_playhead_is_with_its_motion_and_on_a_free_lane() {
        let mut e = ready();
        COPIED.with(|c| *c.borrow_mut() = None);
        assert!(!e.copy_track(), "nothing is chosen");
        assert!(!e.paste_track(5.0), "nothing was copied");
        let id = e.add_mask(10.0);
        let m = lane::get_mut(&mut e.edl.untracked().masks, id).unwrap();
        m.keyframes.push(vuna_videoedit::MaskKey::at(
            m.start + 3.0,
            Rect::new(0.5, 0.5, 0.3, 0.3),
        ));
        assert!(e.copy_track());
        // Pasted over itself: a second lane; at the playhead: the same lane.
        assert!(e.paste_track(10.0));
        let pasted = e.chosen(Kind::Mask).unwrap();
        assert_ne!(pasted, id);
        assert_eq!(lane::get(e.edl.masks(), pasted).unwrap().lane, 1);
        assert!(e.paste_track(30.0));
        let far = lane::get(e.edl.masks(), e.chosen(Kind::Mask).unwrap()).unwrap();
        assert_eq!((far.start, far.lane), (30.0, 0));
        assert_eq!(far.keyframes.len(), 2);
        assert!(
            (far.keyframes[1].t - 33.0).abs() < 1e-9,
            "its motion came along"
        );
        assert_eq!(e.edl.masks().len(), 3);
        // Each paste is one undo step.
        assert!(e.undo_step());
        assert_eq!(e.edl.masks().len(), 2);
    }

    #[test]
    fn an_overlay_and_a_text_are_pasted_at_the_playhead() {
        let mut e = ready();
        let id = e.add_text(4.0, "Hello").unwrap();
        assert!(e.copy_track());
        assert!(e.paste_track(20.0));
        let o = lane::get(e.edl.overlays(), e.chosen(Kind::Overlay).unwrap()).unwrap();
        assert_ne!(o.id, id);
        assert_eq!((o.at, o.len()), (20.0, 5.0));
        assert!(o.is_drawable(), "its picture is drawn for it");
        assert_eq!(o.keyframes[0].t, 20.0);
    }
}
