//! Rotated phone videos (D-103): the frame grab (`screenshot-raw`) of a clip with a display
//! matrix has to come out upright and must not take the process down. Clips are made by
//! `cargo xtask testdata` (`testdata/rotated/`); each test skips when its clip is missing.

use crate::test_support::{grab_retrying, headless, open_paused, testdata};
use std::path::PathBuf;

fn clip(name: &str) -> Option<PathBuf> {
    testdata(&format!("rotated/{name}"))
}

/// Which box (R, G, B, Y) sits at each corner of an RGBA picture, `.` for the background.
fn corners(f: &crate::Frame) -> String {
    let (w, h) = (f.width as usize, f.height as usize);
    let inset = (w.min(h) / 12).max(1);
    let at = |x: usize, y: usize| {
        let p = &f.rgba[(y * w + x) * 4..][..3];
        let (r, g, b) = (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]));
        [
            ('R', (255, 0, 0)),
            ('G', (0, 255, 0)),
            ('B', (0, 0, 255)),
            ('Y', (255, 255, 0)),
            ('.', (64, 64, 64)),
        ]
        .into_iter()
        .min_by_key(|&(_, (cr, cg, cb))| (r - cr).pow(2) + (g - cg).pow(2) + (b - cb).pow(2))
        .map_or('?', |(c, _)| c)
    };
    [
        (inset, inset),
        (w - 1 - inset, inset),
        (inset, h - 1 - inset),
        (w - 1 - inset, h - 1 - inset),
    ]
    .into_iter()
    .map(|(x, y)| at(x, y))
    .collect()
}

fn grab(name: &str) -> Option<crate::Frame> {
    let path = clip(name)?;
    let player = headless(true);
    open_paused(&player, &path, None);
    Some(grab_retrying(&player))
}

#[test]
fn grabbed_frames_of_rotated_clips_are_upright() {
    for (name, w, h, expect) in [
        ("base.mp4", 640, 360, "RGBY"),
        ("rot90.mp4", 360, 640, "GYRB"),
        ("rot180.mp4", 640, 360, "YBGR"),
        ("rot270.mp4", 360, 640, "BRYG"),
    ] {
        let Some(frame) = grab(name) else { return };
        assert_eq!((frame.width, frame.height), (w, h), "{name}: size");
        assert_eq!(corners(&frame), expect, "{name}: corners");
    }
}
