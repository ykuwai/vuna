//! Camcorder clips from `cargo xtask testdata` (D-080): the file probe reads them and the
//! seek-bar thumbnailer makes clean pictures of them. Each test skips (passes with a note) when
//! its clip is missing.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use vuna_player::{Thumbnailer, probe};

struct Clip {
    name: &'static str,
    width: u32,
    height: u32,
    codec: &'static str,
    seconds: f64,
    interlaced: bool,
}

const CLIPS: [Clip; 5] = [
    Clip {
        name: "PRIVATE/AVCHD/BDMV/STREAM/00001.MTS",
        width: 1440,
        height: 1080,
        codec: "h264",
        seconds: 5.0,
        interlaced: true,
    },
    Clip {
        name: "hdv.m2t",
        width: 1440,
        height: 1080,
        codec: "mpeg2video",
        seconds: 5.0,
        interlaced: true,
    },
    Clip {
        name: "dv.dv",
        width: 720,
        height: 480,
        codec: "dvvideo",
        seconds: 1.0,
        interlaced: true,
    },
    Clip {
        name: "xavc-s.mp4",
        width: 1920,
        height: 1080,
        codec: "h264",
        seconds: 5.0,
        interlaced: false,
    },
    Clip {
        name: "MOD/MOV001.MOD",
        width: 720,
        height: 480,
        codec: "mpeg2video",
        seconds: 3.0,
        interlaced: true,
    },
];

fn clip(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/camcorder")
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

#[test]
fn probe_reads_size_codec_and_length() {
    for c in &CLIPS {
        let Some(path) = clip(c.name) else { continue };
        let p = probe(&path).unwrap_or_else(|| panic!("{} opens", c.name));
        assert_eq!(
            (p.width, p.height),
            (Some(c.width), Some(c.height)),
            "{}",
            c.name
        );
        assert_eq!(p.codec.as_deref(), Some(c.codec), "{}", c.name);
        let d = p.duration.unwrap_or(0.0);
        assert!(
            (c.seconds - 0.5..c.seconds + 0.6).contains(&d),
            "{}: {d} s",
            c.name
        );
    }
}

/// The `.mod` that only has the name of a video does not open as media.
#[test]
fn a_tracker_style_mod_is_not_media() {
    if let Some(path) = clip("MOD/tracker.mod") {
        assert_eq!(probe(&path), None);
    }
}

/// A thumbnail of every clip at its own size (the width of the picture as shown, so no vertical
/// scaling that would blur combing): a real picture, and no combing on the interlaced ones.
#[test]
fn thumbnails_of_camcorder_clips_are_clean() {
    for c in &CLIPS {
        let Some(path) = clip(c.name) else { continue };
        // The display width, with the pixel aspect ratio the clip was made with.
        let width = match c.name {
            "dv.dv" => 640,
            "PRIVATE/AVCHD/BDMV/STREAM/00001.MTS" | "hdv.m2t" => 1920,
            _ => c.width,
        };
        let (tx, rx) = mpsc::channel();
        let thumbnailer = Thumbnailer::new(&path, width, move |t| {
            let _ = tx.send(t);
        })
        .expect("create thumbnailer");
        thumbnailer.request(1.0);
        let t = rx
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{}: a thumbnail in time", c.name));
        let bright = t
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3].iter().any(|&v| v > 32))
            .count();
        assert!(bright > t.rgba.len() / 40, "{}: (almost) black", c.name);
        let combed = combed_pixels(&t.rgba, t.width as usize, t.height as usize);
        eprintln!(
            "{}: {}x{}, combed pixels {combed}",
            c.name, t.width, t.height
        );
        if c.interlaced && t.width == width {
            assert!(combed < 300, "{}: combed thumbnail ({combed})", c.name);
        }
    }
}

/// As the player test's metric: pixels brighter or darker than the rows above and below.
fn combed_pixels(rgba: &[u8], w: usize, h: usize) -> usize {
    let luma = |x: usize, y: usize| {
        let p = &rgba[(y * w + x) * 4..];
        (i32::from(p[0]) * 299 + i32::from(p[1]) * 587 + i32::from(p[2]) * 114) / 1000
    };
    let mut count = 0;
    for y in 1..h.saturating_sub(1) {
        for x in 0..w {
            let here = luma(x, y);
            let (up, down) = (luma(x, y - 1) - here, luma(x, y + 1) - here);
            if (up > 40 && down > 40) || (up < -40 && down < -40) {
                count += 1;
            }
        }
    }
    count
}
