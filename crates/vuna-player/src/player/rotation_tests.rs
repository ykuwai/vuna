//! Rotated phone videos (D-103): the frame grab (`screenshot-raw`) of a clip with a display
//! matrix has to come out upright and must not take the process down. Clips are made by
//! `cargo xtask testdata` (`testdata/rotated/`); each test skips when its clip is missing.

use super::*;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn clip(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/rotated")
        .join(name);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!(
            "skipping: {} missing (run `cargo xtask testdata`)",
            path.display()
        );
        None
    }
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
    let player = Player::new(|| {}).expect("create player");
    let mpv = player.mpv();
    mpv.set_property("vo", "null").expect("vo=null");
    mpv.set_property("ao", "null").expect("ao=null");
    mpv.set_property("hwdec", "no").expect("hwdec=no");
    player.renderer_attached();
    player.open_with(
        &path,
        OpenOptions {
            paused: true,
            ..OpenOptions::default()
        },
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    while !mpv
        .get_property::<i64>("video-params/w")
        .is_ok_and(|w| w > 0)
    {
        assert!(Instant::now() < deadline, "no picture");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut last = String::new();
    for _ in 0..20 {
        let (tx, rx) = mpsc::channel();
        player.grab_frame(move |f| {
            let _ = tx.send(f);
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(frame)) => return Some(frame),
            Ok(Err(e)) => last = e.to_string(),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the grab never worked: {last}");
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
