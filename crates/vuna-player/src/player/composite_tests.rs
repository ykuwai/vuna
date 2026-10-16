//! The editor's composite on a real mpv (no window): an extra video track lined up with the main
//! video's timeline by an EDL, drawn over it by the graph, and taken off again. The clips are
//! made here with the ffmpeg on `PATH`; the test skips itself without one.

use super::*;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn ffmpeg(args: &[&str]) -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-v", "error", "-y"])
        .args(args)
        .status()
        .is_ok_and(|s| s.success())
}

fn grab(player: &Player) -> Option<crate::Frame> {
    let (tx, rx) = mpsc::channel();
    player.grab_frame(move |f| {
        let _ = tx.send(f);
    });
    rx.recv_timeout(Duration::from_secs(10)).ok()?.ok()
}

/// The colour around `(x, y)` (fractions of the picture).
fn colour(f: &crate::Frame, x: f64, y: f64) -> [u8; 3] {
    let (w, h) = (f.width as usize, f.height as usize);
    let (px, py) = ((x * w as f64) as usize, (y * h as f64) as usize);
    let p = &f.rgba[(py * w + px) * 4..][..3];
    [p[0], p[1], p[2]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) < 40)
}

/// Waits until the frame on screen satisfies `ok`.
fn until(player: &Player, what: &str, ok: impl Fn(&crate::Frame) -> bool) -> crate::Frame {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(f) = grab(player)
            && ok(&f)
        {
            return f;
        }
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn edl(path: &Path, start: f64, length: f64) -> String {
    let p = path.to_string_lossy();
    format!("edl://%{}%{p},start={start:.6},length={length:.6}", p.len())
}

#[test]
fn an_extra_track_is_drawn_over_the_main_video_and_taken_off_again() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.mp4");
    let blue = dir.path().join("über blue.mp4");
    let made = ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "color=c=red:s=320x180:r=30:d=10",
        "-pix_fmt",
        "yuv420p",
        main.to_str().unwrap(),
    ]) && ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "color=c=blue:s=160x90:r=30:d=10",
        "-pix_fmt",
        "yuv420p",
        blue.to_str().unwrap(),
    ]);
    if !made {
        eprintln!("skipped: no ffmpeg to make the clips");
        return;
    }
    let player = Player::new(|| {}).expect("create player");
    let mpv = player.mpv();
    mpv.set_property("vo", "null").expect("vo=null");
    mpv.set_property("ao", "null").expect("ao=null");
    mpv.set_property("hwdec", "no").expect("hwdec=no");
    player.renderer_attached();
    player.open_with(
        &main,
        OpenOptions {
            start: Some(4.0),
            paused: true,
            ..OpenOptions::default()
        },
    );
    let red = [255, 0, 0];
    let blue_rgb = [0, 0, 255];
    until(&player, "the red video", |f| near(colour(f, 0.5, 0.5), red));
    // The blue clip from 2 s on, over the right half: at 4 s it shows.
    let graph =
        "[ext0]scale=160:180[o];[main][o]overlay=x=160:y=0:eof_action=pass:enable='gte(t,2)'[vo]";
    player.set_composite(Some(Composite {
        tracks: vec![edl(&blue, -2.0, 12.0)],
        graph: graph.into(),
    }));
    let f = until(&player, "blue over the right half", |f| {
        near(colour(f, 0.75, 0.5), blue_rgb)
    });
    assert!(
        near(colour(&f, 0.25, 0.5), red),
        "the left half is the video"
    );
    // The same graph again changes nothing; a new place for it is set without a new track.
    let tracks_before = mpv.get_property::<String>("track-list").unwrap();
    player.set_composite(Some(Composite {
        tracks: vec![edl(&blue, -2.0, 12.0)],
        graph: graph.replace("x=160", "x=0"),
    }));
    let f = until(&player, "blue over the left half", |f| {
        near(colour(f, 0.25, 0.5), blue_rgb)
    });
    assert!(near(colour(&f, 0.75, 0.5), red));
    let tracks_after = mpv.get_property::<String>("track-list").unwrap();
    assert_eq!(
        tracks_before.matches("\"video\"").count(),
        tracks_after.matches("\"video\"").count()
    );
    // Taken off: the video alone, selected again, the extra track gone.
    player.set_composite(None);
    until(&player, "the red video again", |f| {
        near(colour(f, 0.25, 0.5), red) && near(colour(f, 0.75, 0.5), red)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while mpv
        .get_property::<String>("lavfi-complex")
        .unwrap_or_default()
        != ""
        || mpv.get_property::<String>("vid").unwrap_or_default() != "1"
        || mpv
            .get_property::<String>("track-list")
            .unwrap_or_default()
            .contains("\"external\":true")
    {
        assert!(Instant::now() < deadline, "not cleared");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(mpv.get_property::<String>("hwdec").unwrap(), "no");
}
