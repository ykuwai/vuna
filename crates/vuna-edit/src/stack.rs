use serde::{Deserialize, Serialize};

use crate::ops::{EditOp, output_size};

/// The history of an edit: the steps taken and how many of them are in force. Pure data, so it
/// can be saved next to a picture or sent over a channel.
///
/// `ops[..cursor]` is the edit, `ops[cursor..]` is what undo set aside and redo can bring back.
/// Pushing a new step discards that redo tail.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "StackRepr")]
pub struct EditStack {
    ops: Vec<EditOp>,
    cursor: usize,
}

#[derive(Deserialize)]
struct StackRepr {
    ops: Vec<EditOp>,
    cursor: usize,
}

impl From<StackRepr> for EditStack {
    fn from(r: StackRepr) -> Self {
        let cursor = r.cursor.min(r.ops.len());
        Self { ops: r.ops, cursor }
    }
}

impl EditStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a step and drops the redo tail. A step that changes nothing is not recorded
    /// (`false`). A `Straighten` straight after a `Straighten` replaces it, so dragging the
    /// slider is one undo step.
    pub fn push(&mut self, op: EditOp) -> bool {
        if op.is_noop() {
            return false;
        }
        self.ops.truncate(self.cursor);
        if let (Some(EditOp::Straighten { .. }), EditOp::Straighten { .. }) = (self.ops.last(), &op)
        {
            self.ops.pop();
            self.cursor -= 1;
        }
        self.ops.push(op);
        self.cursor += 1;
        true
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor < self.ops.len()
    }

    /// Steps back one. `false` when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        let ok = self.can_undo();
        if ok {
            self.cursor -= 1;
        }
        ok
    }

    /// Steps forward one. `false` when there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        let ok = self.can_redo();
        if ok {
            self.cursor += 1;
        }
        ok
    }

    /// The steps in force, in order.
    pub fn active(&self) -> &[EditOp] {
        &self.ops[..self.cursor]
    }

    /// Every recorded step, including the redo tail.
    pub fn all(&self) -> &[EditOp] {
        &self.ops
    }

    /// Whether the picture differs from the original (what the "unsaved changes" question asks).
    pub fn is_modified(&self) -> bool {
        self.cursor > 0
    }

    /// Forgets everything, as when the edit is cancelled.
    pub fn clear(&mut self) {
        self.ops.clear();
        self.cursor = 0;
    }
}

/// One editing session on one picture: the history plus the size of the original. Pure data.
///
/// The "hold to see the original" view needs no state here: render with `&[]` while the key is
/// down.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditSession {
    pub source_width: u32,
    pub source_height: u32,
    pub stack: EditStack,
}

impl EditSession {
    pub fn new(source_width: u32, source_height: u32) -> Self {
        Self {
            source_width,
            source_height,
            stack: EditStack::new(),
        }
    }

    /// The size of the picture with the steps in force applied.
    pub fn output_size(&self) -> (u32, u32) {
        output_size(self.stack.active(), (self.source_width, self.source_height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{AspectLock, Rect};

    fn turn() -> EditOp {
        EditOp::Rotate { quarter_turns: 1 }
    }
    fn flip() -> EditOp {
        EditOp::Flip {
            horizontal: true,
            vertical: false,
        }
    }

    #[test]
    fn undo_and_redo() {
        let mut s = EditStack::new();
        assert!(!s.undo() && !s.redo() && !s.is_modified());
        assert!(s.push(turn()));
        assert!(s.push(flip()));
        assert_eq!(s.active(), [turn(), flip()]);
        assert!(s.undo());
        assert_eq!(s.active(), [turn()]);
        assert!(s.can_redo() && s.can_undo());
        assert!(s.redo());
        assert_eq!(s.active(), [turn(), flip()]);
        assert!(!s.redo());
        assert!(s.undo() && s.undo());
        assert!(!s.undo());
        assert!(!s.is_modified());
        assert_eq!(s.all().len(), 2);
    }

    #[test]
    fn push_discards_the_redo_tail() {
        let mut s = EditStack::new();
        s.push(turn());
        s.push(flip());
        s.undo();
        s.push(EditOp::Rotate { quarter_turns: 2 });
        assert!(!s.can_redo());
        assert_eq!(s.all(), [turn(), EditOp::Rotate { quarter_turns: 2 }]);
    }

    #[test]
    fn noops_are_not_recorded() {
        let mut s = EditStack::new();
        assert!(!s.push(EditOp::Rotate { quarter_turns: 0 }));
        assert!(!s.push(EditOp::Straighten { degrees: 0.0 }));
        assert!(!s.is_modified());
    }

    #[test]
    fn a_slider_drag_is_one_step() {
        let mut s = EditStack::new();
        s.push(turn());
        for d in [1.0, 2.0, 3.5] {
            s.push(EditOp::Straighten { degrees: d });
        }
        assert_eq!(s.active(), [turn(), EditOp::Straighten { degrees: 3.5 }]);
        // Straighten, then something else, then straighten again: two separate steps.
        s.push(flip());
        s.push(EditOp::Straighten { degrees: -1.0 });
        assert_eq!(s.active().len(), 4);
        // Undoing the redo-less tail then straightening replaces nothing it should not.
        s.undo();
        s.undo();
        s.push(EditOp::Straighten { degrees: 9.0 });
        assert_eq!(s.active(), [turn(), EditOp::Straighten { degrees: 9.0 }]);
    }

    #[test]
    fn serde_round_trip_and_bad_cursor() {
        let mut s = EditStack::new();
        s.push(EditOp::Crop {
            rect: Rect::new(1, 2, 3, 4),
            aspect_lock: AspectLock::Ratio(16, 9),
        });
        s.push(flip());
        s.undo();
        let json = serde_json::to_string(&s).unwrap();
        let back: EditStack = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        // A cursor past the end is clamped instead of panicking later.
        let bad: EditStack = serde_json::from_str(r#"{"ops":[],"cursor":9}"#).unwrap();
        assert_eq!(bad.active(), []);
        assert!(!bad.can_undo());
    }

    #[test]
    fn session_tracks_the_output_size() {
        let mut session = EditSession::new(400, 300);
        assert_eq!(session.output_size(), (400, 300));
        session.stack.push(turn());
        assert_eq!(session.output_size(), (300, 400));
        session.stack.undo();
        assert_eq!(session.output_size(), (400, 300));
        let json = serde_json::to_string(&session).unwrap();
        assert_eq!(serde_json::from_str::<EditSession>(&json).unwrap(), session);
    }
}
