//! Phone videos carry a rotation in their metadata. libmpv 0.37's software render API aborts the
//! whole process on a frame rotated by 90 or 270 degrees (D-103), so every software path has to
//! cope with such files and hand out upright pictures.
//!
//! The clips come from `cargo xtask testdata` (`testdata/rotated/`): a 640x360 picture with a red,
//! green, blue and yellow box in its top left, top right, bottom left and bottom right corner, and
//! a display matrix saying how it is to be shown. The expected corners were taken from FFmpeg's
//! own auto-rotation. Each test skips (passes with a note) when its clip is missing.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use vuna_player::{SceneDetector, SceneEvent, Thumbnailer};

const WAIT: Duration = Duration::from_secs(20);

/// `(file, shown width, shown height, corners)`: the corners are the boxes seen at the top left,
/// top right, bottom left and bottom right when the clip is shown the right way up (R, G, B, Y).
const CLIPS: [(&str, u32, u32, &str); 4] = [
    ("base.mp4", 640, 360, "RGBY"),
    ("rot90.mp4", 360, 640, "GYRB"),
    ("rot180.mp4", 640, 360, "YBGR"),
    ("rot270.mp4", 360, 640, "BRYG"),
];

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

/// Which box sits at each corner of an RGBA picture.
pub fn corners(rgba: &[u8], w: u32, h: u32) -> String {
    let (w, h) = (w as usize, h as usize);
    let inset = (w.min(h) / 12).max(1);
    let at = |x: usize, y: usize| {
        let p = &rgba[(y * w + x) * 4..][..3];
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

fn thumbnail_of(path: &Path, width: u32, time: f64) -> vuna_player::Thumbnail {
    let (tx, rx) = mpsc::channel();
    let thumbnailer = Thumbnailer::new(path, width, move |t| {
        let _ = tx.send(t);
    })
    .expect("create thumbnailer");
    thumbnailer.request(time);
    rx.recv_timeout(WAIT).expect("a thumbnail in time")
}

/// The seek-bar preview, the chapter thumbnails and the Home cards all use `Thumbnailer`.
#[test]
fn thumbnailer_survives_and_straightens_rotated_clips() {
    for (name, w, h, expect) in CLIPS {
        let Some(path) = clip(name) else { return };
        let t = thumbnail_of(&path, 320, 1.0);
        let want_h = (320.0 * f64::from(h) / f64::from(w) / 2.0).round() as u32 * 2;
        assert_eq!((t.width, t.height), (320, want_h), "{name}: size");
        assert_eq!(t.rgba.len(), (t.width * t.height * 4) as usize, "{name}");
        assert_eq!(
            corners(&t.rgba, t.width, t.height),
            expect,
            "{name}: corners"
        );
    }
}

/// libmpv 0.37 reports the angle of a matrix with a mirror in it and leaves the mirror out, so
/// only the size is checked here, not the corners.
#[test]
fn thumbnailer_survives_mirrored_clips() {
    for (name, w, h) in [
        ("flip.mp4", 640, 360),
        ("vflip.mp4", 640, 360),
        ("rot90flip.mp4", 360, 640),
    ] {
        let Some(path) = clip(name) else { return };
        let t = thumbnail_of(&path, 320, 1.0);
        let want_h = (320.0 * f64::from(h) / f64::from(w) / 2.0).round() as u32 * 2;
        assert_eq!((t.width, t.height), (320, want_h), "{name}: size");
        assert_eq!(t.rgba.len(), (t.width * t.height * 4) as usize, "{name}");
    }
}

#[test]
fn thumbnailer_serves_several_positions_of_a_rotated_clip() {
    let Some(path) = clip("rot90.mp4") else {
        return;
    };
    let (tx, rx) = mpsc::channel();
    let thumbnailer = Thumbnailer::new(&path, 192, move |t| {
        let _ = tx.send(t);
    })
    .expect("create thumbnailer");
    for time in [0.0, 1.6, 3.1, 0.5] {
        thumbnailer.request(time);
        let t = rx.recv_timeout(WAIT).expect("a thumbnail in time");
        assert_eq!(t.width, 192);
        assert_eq!(t.height, 342);
        assert_eq!(corners(&t.rgba, t.width, t.height), "GYRB", "at {time}");
    }
}

/// Scene detection scores frames as decoded, so what matters is that it finishes.
#[test]
fn scene_detection_finishes_on_rotated_clips() {
    for (name, ..) in CLIPS {
        let Some(path) = clip(name) else { return };
        let (tx, rx) = mpsc::channel();
        let detector = SceneDetector::start(&path, move |e| {
            let _ = tx.send(e);
        })
        .expect("start scene detection");
        loop {
            match rx
                .recv_timeout(WAIT)
                .unwrap_or_else(|e| panic!("{name}: {e}"))
            {
                SceneEvent::Done => break,
                SceneEvent::Cut(t) => panic!("{name}: a cut at {t} in a single shot"),
                SceneEvent::Progress(_) => {}
            }
        }
        drop(detector);
    }
}
