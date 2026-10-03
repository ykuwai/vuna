use serde::{Deserialize, Serialize};

use crate::adjust::Adjustments;
use crate::geometry::Recipe;

/// An integer rectangle in pixels. For a crop: in the canvas, the picture after its quarter turns
/// and flips (see [`crate::geometry`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The part of this rectangle that lies inside a `width` x `height` picture, at least 1x1.
    /// A rectangle fully outside collapses to the nearest corner pixel. The picture must not be
    /// empty.
    pub fn clamped(self, width: u32, height: u32) -> Rect {
        let x = self.x.min(width.saturating_sub(1));
        let y = self.y.min(height.saturating_sub(1));
        Rect {
            x,
            y,
            width: self.width.clamp(1, (width - x).max(1)),
            height: self.height.clamp(1, (height - y).max(1)),
        }
    }
}

/// What the crop frame was locked to when it was drawn. Only a hint for the UI (so reopening the
/// edit shows the same lock); the pixels come from the rectangle alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AspectLock {
    #[default]
    Free,
    /// The aspect ratio of the picture before the crop.
    Original,
    /// A fixed ratio, width to height (`Ratio(16, 9)`).
    Ratio(u32, u32),
}

/// One step of an edit, as plain data. A stack of these is the whole edit; nothing here touches
/// pixels. The steps fold into one [`Recipe`] (geometry in a fixed order, then the adjustments),
/// so a turn after a crop turns the crop with the picture, and a straighten sets the angle.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum EditOp {
    /// Sets the crop: a rectangle of the canvas, fitted inside the straightened picture.
    Crop {
        rect: Rect,
        aspect_lock: AspectLock,
    },
    /// Clockwise quarter turns. Any integer is fine, it counts modulo 4 (`-1` is a left turn).
    Rotate {
        quarter_turns: i8,
    },
    /// Sets the straightening angle (clockwise when positive, at most 45 degrees either way).
    /// Without a crop the largest rectangle with no empty corners is kept; a crop is shrunk to
    /// fit.
    Straighten {
        degrees: f32,
    },
    Flip {
        horizontal: bool,
        vertical: bool,
    },
    /// Sets every adjustment at once (a slider let go, 自動補正).
    Adjust(Adjustments),
    /// Back to the picture as it was, keeping the adjustments (the crop tool's reset).
    ResetGeometry,
    /// Back to the picture as it was (リセット; undo brings the edit back).
    Reset,
}

impl EditOp {
    /// Whether the step changes nothing (turns by a multiple of 4, an angle of 0, a flip of
    /// neither axis). The stack does not record such steps.
    pub fn is_noop(&self) -> bool {
        match *self {
            EditOp::Rotate { quarter_turns } => quarter_turns.rem_euclid(4) == 0,
            EditOp::Straighten { degrees } => !degrees.is_finite() || degrees.abs() < 1e-4,
            EditOp::Flip {
                horizontal,
                vertical,
            } => !horizontal && !vertical,
            EditOp::Crop { .. } | EditOp::Adjust(_) | EditOp::ResetGeometry | EditOp::Reset => {
                false
            }
        }
    }
}

/// The size of the picture after all of `ops`, for a source of `size` pixels.
pub fn output_size(ops: &[EditOp], size: (u32, u32)) -> (u32, u32) {
    Recipe::from_ops(ops, size).output_size(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamping() {
        let r = Rect::new(90, 90, 50, 50).clamped(100, 80);
        assert_eq!(r, Rect::new(90, 79, 10, 1));
        assert_eq!(Rect::new(0, 0, 0, 0).clamped(10, 10), Rect::new(0, 0, 1, 1));
        assert_eq!(Rect::new(5, 5, 3, 3).clamped(10, 10), Rect::new(5, 5, 3, 3));
        assert_eq!(
            Rect::new(u32::MAX, u32::MAX, u32::MAX, u32::MAX).clamped(10, 10),
            Rect::new(9, 9, 1, 1)
        );
    }

    #[test]
    fn noops() {
        assert!(EditOp::Rotate { quarter_turns: 4 }.is_noop());
        assert!(EditOp::Rotate { quarter_turns: -8 }.is_noop());
        assert!(!EditOp::Rotate { quarter_turns: -1 }.is_noop());
        assert!(EditOp::Straighten { degrees: 0.0 }.is_noop());
        assert!(EditOp::Straighten { degrees: f32::NAN }.is_noop());
        assert!(!EditOp::Straighten { degrees: 0.1 }.is_noop());
        assert!(
            EditOp::Flip {
                horizontal: false,
                vertical: false
            }
            .is_noop()
        );
    }

    #[test]
    fn sizes_without_pixels() {
        let ops = [
            EditOp::Rotate { quarter_turns: 1 },
            EditOp::Crop {
                rect: Rect::new(0, 0, 30, 10),
                aspect_lock: AspectLock::Free,
            },
        ];
        assert_eq!(output_size(&ops, (100, 40)), (30, 10));
        // A crop wider than the canvas is cut to it.
        let ops = [
            EditOp::Rotate { quarter_turns: 1 },
            EditOp::Crop {
                rect: Rect::new(0, 0, 50, 10),
                aspect_lock: AspectLock::Free,
            },
        ];
        assert_eq!(output_size(&ops, (100, 40)), (40, 10));
        assert_eq!(output_size(&[EditOp::Reset], (100, 40)), (100, 40));
    }
}
