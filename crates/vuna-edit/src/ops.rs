use serde::{Deserialize, Serialize};

/// An integer rectangle in the pixels of the picture at the point of the stack where the crop
/// sits (after the operations before it).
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
/// pixels (see [`crate::apply_ops`]).
///
/// Non exhaustive: the adjustments (brightness, contrast, saturation, temperature) join as new
/// variants in phase E3.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum EditOp {
    Crop {
        rect: Rect,
        aspect_lock: AspectLock,
    },
    /// Clockwise quarter turns. Any integer is fine, it counts modulo 4 (`-1` is a left turn).
    Rotate {
        quarter_turns: i8,
    },
    /// Rotates by an arbitrary angle, clockwise when positive, then crops to the largest
    /// rectangle with the picture's own aspect ratio that has no empty corners.
    Straighten {
        degrees: f32,
    },
    Flip {
        horizontal: bool,
        vertical: bool,
    },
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
            EditOp::Crop { .. } => false,
        }
    }

    /// The size of the picture after this step, without touching pixels.
    pub fn output_size(&self, (w, h): (u32, u32)) -> (u32, u32) {
        match *self {
            EditOp::Crop { rect, .. } => {
                let r = rect.clamped(w, h);
                (r.width, r.height)
            }
            EditOp::Rotate { quarter_turns } if quarter_turns.rem_euclid(2) == 1 => (h, w),
            EditOp::Straighten { degrees } => crate::transform::inner_size(w, h, degrees),
            _ => (w, h),
        }
    }
}

/// The size of the picture after all of `ops`.
pub fn output_size(ops: &[EditOp], size: (u32, u32)) -> (u32, u32) {
    ops.iter().fold(size, |s, op| op.output_size(s))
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
                rect: Rect::new(0, 0, 50, 10),
                aspect_lock: AspectLock::Free,
            },
        ];
        assert_eq!(output_size(&ops, (100, 40)), (40, 10));
    }
}
