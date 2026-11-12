//! Turning a frame upright by hand (D-103).
//!
//! libmpv 0.37's software render API aborts the process when it is asked to draw a frame that is
//! rotated by 90 or 270 degrees (an assertion in `mp_image_crop`). Every instance that renders
//! into CPU memory therefore sets `video-rotate=no`, which keeps the rotation out of the render
//! path, and straightens the pixels itself with [`Orientation::apply`].

use crate::mpv::Mpv;

/// How a decoded frame has to be turned to be shown the right way up: mirrored left to right
/// first when `flip_x`, then rotated clockwise by `rotate` degrees.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Orientation {
    /// Clockwise, one of 0, 90, 180 and 270.
    pub(crate) rotate: u16,
    pub(crate) flip_x: bool,
}

impl Orientation {
    /// The rotation the file's metadata asks for, clockwise. It is read from the track
    /// (`current-tracks/video/demux-rotation`): with `video-rotate=no` mpv zeroes the rotation in
    /// `video-params/rotate`, and the track keeps the file's own value. Missing means none.
    /// libmpv 0.37 knows no mirror flag, so `flip_x` stays off.
    pub(crate) fn of_video_track(mpv: &Mpv) -> Self {
        let degrees = mpv
            .get_property::<i64>("current-tracks/video/demux-rotation")
            .unwrap_or(0)
            .rem_euclid(360);
        Self {
            rotate: (degrees / 90 * 90) as u16,
            flip_x: false,
        }
    }

    /// Whether width and height trade places.
    pub(crate) fn swaps_axes(self) -> bool {
        self.rotate % 180 == 90
    }

    pub(crate) fn is_identity(self) -> bool {
        self.rotate == 0 && !self.flip_x
    }

    /// The size of an upright frame made from one of `w` x `h`.
    pub(crate) fn size(self, w: u32, h: u32) -> (u32, u32) {
        if self.swaps_axes() { (h, w) } else { (w, h) }
    }

    /// Turns tightly packed 4-byte pixels (`w` x `h`) upright; returns them with the new size.
    pub(crate) fn apply(self, pixels: &[u8], w: u32, h: u32) -> (Vec<u8>, u32, u32) {
        let (w, h) = (w as usize, h as usize);
        debug_assert_eq!(pixels.len(), w * h * 4);
        let (ow, oh) = if self.swaps_axes() { (h, w) } else { (w, h) };
        let mut out = vec![0u8; pixels.len()];
        for y in 0..oh {
            for x in 0..ow {
                // The source pixel of output (x, y), undoing the rotation, then the mirror.
                let (sx, sy) = match self.rotate {
                    90 => (y, h - 1 - x),
                    180 => (w - 1 - x, h - 1 - y),
                    270 => (w - 1 - y, x),
                    _ => (x, y),
                };
                let sx = if self.flip_x { w - 1 - sx } else { sx };
                out[(y * ow + x) * 4..][..4].copy_from_slice(&pixels[(sy * w + sx) * 4..][..4]);
            }
        }
        (out, ow as u32, oh as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `w` x `h` picture whose pixel (x, y) is `[x, y, 7, 255]`.
    fn picture(w: u32, h: u32) -> Vec<u8> {
        (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| [x as u8, y as u8, 7, 255]))
            .collect()
    }

    fn pixel(p: &[u8], w: u32, x: u32, y: u32) -> (u8, u8) {
        let i = ((y * w + x) * 4) as usize;
        (p[i], p[i + 1])
    }

    const ROTATIONS: [u16; 4] = [0, 90, 180, 270];

    fn turn(rotate: u16, flip_x: bool) -> Orientation {
        Orientation { rotate, flip_x }
    }

    #[test]
    fn identity_changes_nothing() {
        let p = picture(5, 3);
        let (out, w, h) = Orientation::default().apply(&p, 5, 3);
        assert_eq!((out, w, h), (p, 5, 3));
        assert!(Orientation::default().is_identity());
    }

    #[test]
    fn quarter_turns_move_the_corners_clockwise() {
        // 4 x 2: top left (0,0), top right (3,0), bottom left (0,1), bottom right (3,1).
        let p = picture(4, 2);
        let (out, w, h) = turn(90, false).apply(&p, 4, 2);
        assert_eq!((w, h), (2, 4));
        assert_eq!(
            pixel(&out, w, 0, 0),
            (0, 1),
            "bottom left goes to the top left"
        );
        assert_eq!(
            pixel(&out, w, 1, 0),
            (0, 0),
            "top left goes to the top right"
        );
        assert_eq!(
            pixel(&out, w, 0, 3),
            (3, 1),
            "bottom right goes to the bottom left"
        );
        assert_eq!(
            pixel(&out, w, 1, 3),
            (3, 0),
            "top right goes to the bottom right"
        );

        let (out, w, h) = turn(270, false).apply(&p, 4, 2);
        assert_eq!((w, h), (2, 4));
        assert_eq!(
            pixel(&out, w, 0, 0),
            (3, 0),
            "top right goes to the top left"
        );
        assert_eq!(
            pixel(&out, w, 1, 0),
            (3, 1),
            "bottom right goes to the top right"
        );
        assert_eq!(
            pixel(&out, w, 0, 3),
            (0, 0),
            "top left goes to the bottom left"
        );
        assert_eq!(
            pixel(&out, w, 1, 3),
            (0, 1),
            "bottom left goes to the bottom right"
        );

        let (out, w, h) = turn(180, false).apply(&p, 4, 2);
        assert_eq!((w, h), (4, 2));
        assert_eq!(pixel(&out, w, 0, 0), (3, 1));
        assert_eq!(pixel(&out, w, 3, 1), (0, 0));
    }

    #[test]
    fn mirror_flips_left_and_right_before_the_turn() {
        let p = picture(4, 2);
        let (out, w, _) = turn(0, true).apply(&p, 4, 2);
        assert_eq!(pixel(&out, w, 0, 0), (3, 0));
        assert_eq!(pixel(&out, w, 3, 1), (0, 1));
        // Mirrored, then 90 clockwise: the top left of the result is the bottom right.
        let (out, w, h) = turn(90, true).apply(&p, 4, 2);
        assert_eq!((w, h), (2, 4));
        assert_eq!(pixel(&out, w, 0, 0), (3, 1));
        assert_eq!(pixel(&out, w, 1, 3), (0, 0));
    }

    #[test]
    fn odd_sizes_keep_every_pixel() {
        for (w, h) in [(1, 1), (3, 5), (7, 2), (1, 6)] {
            let p = picture(w, h);
            for rotate in ROTATIONS {
                for flip_x in [false, true] {
                    let o = turn(rotate, flip_x);
                    let (out, ow, oh) = o.apply(&p, w, h);
                    assert_eq!((ow, oh), o.size(w, h));
                    assert_eq!(out.len(), p.len());
                    let mut seen: Vec<_> = out.chunks(4).map(|c| (c[0], c[1])).collect();
                    let mut want: Vec<_> = p.chunks(4).map(|c| (c[0], c[1])).collect();
                    seen.sort_unstable();
                    want.sort_unstable();
                    assert_eq!(seen, want, "{w}x{h} rotate {rotate} flip {flip_x}");
                }
            }
        }
    }

    #[test]
    fn four_quarter_turns_are_the_identity() {
        let p = picture(5, 3);
        let q = turn(90, false);
        let (a, w, h) = q.apply(&p, 5, 3);
        let (a, w, h) = q.apply(&a, w, h);
        let (a, w, h) = q.apply(&a, w, h);
        let (a, w, h) = q.apply(&a, w, h);
        assert_eq!((a, w, h), (p, 5, 3));
    }

    #[test]
    fn opposite_turns_cancel() {
        let p = picture(6, 4);
        let (a, w, h) = turn(90, false).apply(&p, 6, 4);
        let (a, w, h) = turn(270, false).apply(&a, w, h);
        assert_eq!((a, w, h), (p, 6, 4));
    }
}
