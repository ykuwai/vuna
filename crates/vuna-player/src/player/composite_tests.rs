//! The editor's composite on a real mpv (no window): an extra video track lined up with the main
//! video's timeline by an EDL, drawn over it by the graph, and taken off again. The clips are
//! made here with the ffmpeg on `PATH`; the test skips itself without one.

use super::*;
use crate::test_support::{ffmpeg, grab_until, headless, open_paused, wait_until};
use std::path::Path;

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
        vuna_core::tools_missing("no ffmpeg to make the clips");
        return;
    }
    let player = headless(true);
    let mpv = player.mpv();
    // Hardware decoding whose frames stay on the GPU, as the app has it: the composite holds
    // the copy-back kind while it is on and gives this back after.
    mpv.set_property("hwdec", "videotoolbox").expect("hwdec");
    open_paused(&player, &main, Some(4.0));
    let red = [255, 0, 0];
    let blue_rgb = [0, 0, 255];
    grab_until(&player, true, "the red video", |f| {
        near(colour(f, 0.5, 0.5), red)
    });
    // The blue clip from 2 s on, over the right half: at 4 s it shows.
    let graph =
        "[ext0]scale=160:180[o];[main][o]overlay=x=160:y=0:eof_action=pass:enable='gte(t,2)'[vo]";
    player.set_composite(Some(Composite {
        tracks: vec![edl(&blue, -2.0, 12.0)],
        graph: graph.into(),
    }));
    let f = grab_until(&player, true, "blue over the right half", |f| {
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
    let f = grab_until(&player, true, "blue over the left half", |f| {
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
    grab_until(&player, true, "the red video again", |f| {
        near(colour(f, 0.25, 0.5), red) && near(colour(f, 0.75, 0.5), red)
    });
    let cleared = || {
        mpv.get_property::<String>("lavfi-complex")
            .unwrap_or_default()
            .is_empty()
            && mpv.get_property::<String>("vid").unwrap_or_default() == "1"
            && !mpv
                .get_property::<String>("track-list")
                .unwrap_or_default()
                .contains("\"external\":true")
    };
    assert!(wait_until(cleared), "not cleared");
    // The copy-back hold is let go: the decoding the player had before comes back.
    assert!(
        wait_until(|| mpv.get_property::<String>("hwdec").unwrap_or_default() == "videotoolbox"),
        "hwdec {}",
        mpv.get_property::<String>("hwdec").unwrap_or_default()
    );
}

/// A single picture (a PNG, as an image or a text over the picture is) added as a track is
/// repeated by the graph and drawn over the main video from its time, with its transparency.
#[test]
fn a_png_track_is_repeated_and_drawn_with_its_transparency() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main.mp4");
    let png = dir.path().join("blue half.png");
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
        "color=c=black:s=160x90:r=1:d=1,format=gbrap,geq=r='0':g='0':b='255':a='if(lt(X,W/2),255,0)'",
        "-frames:v",
        "1",
        "-pix_fmt",
        "rgba",
        png.to_str().unwrap(),
    ]);
    if !made {
        vuna_core::tools_missing("no ffmpeg to make the clips");
        return;
    }
    let player = headless(true);
    open_paused(&player, &main, Some(4.0));
    let red = [255, 0, 0];
    grab_until(&player, true, "the red video", |f| {
        near(colour(f, 0.5, 0.5), red)
    });
    // The picture's left half is blue, its right half clear; it is placed at the left edge.
    let graph = "[ext0]format=rgba,loop=loop=-1:size=1:start=0,setpts=N/(2*TB),setpts=PTS+(2)/TB,trim=end=9,format=yuva420p[o];\
        [main][o]overlay=x=0:y=0:eof_action=pass:format=yuv420:enable='gte(t,2)'[vo]";
    player.set_composite(Some(Composite {
        tracks: vec![png.to_string_lossy().into_owned()],
        graph: graph.into(),
    }));
    let f = grab_until(&player, true, "blue where the picture is opaque", |f| {
        near(colour(f, 0.1, 0.25), [0, 0, 255])
    });
    assert!(
        near(colour(&f, 0.4, 0.25), red),
        "the clear half shows the video"
    );
    assert!(near(colour(&f, 0.75, 0.75), red));
}

/// A composite set right after another file is opened takes the forget's place in the
/// latest-wins slot: the forget is still done first, so the new file's track is added (not the
/// old file's track id used) and drawn.
#[test]
fn a_composite_set_right_after_a_load_is_drawn_on_the_new_file() {
    let dir = tempfile::tempdir().unwrap();
    let red = dir.path().join("red.mp4");
    let green = dir.path().join("green.mp4");
    let blue = dir.path().join("blue.mp4");
    let made = [
        ("red", &red, "320x180"),
        ("green", &green, "320x180"),
        ("blue", &blue, "160x90"),
    ]
    .iter()
    .all(|(c, p, s)| {
        ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={c}:s={s}:r=30:d=10"),
            "-pix_fmt",
            "yuv420p",
            p.to_str().unwrap(),
        ])
    });
    if !made {
        vuna_core::tools_missing("no ffmpeg to make the clips");
        return;
    }
    let player = headless(true);
    open_paused(&player, &red, Some(4.0));
    let composite = Composite {
        tracks: vec![edl(&blue, 0.0, 10.0)],
        graph: "[ext0]scale=160:180[o];[main][o]overlay=x=160:y=0:eof_action=pass[vo]".into(),
    };
    player.set_composite(Some(composite.clone()));
    grab_until(&player, true, "blue over red", |f| {
        near(colour(f, 0.75, 0.5), [0, 0, 255]) && near(colour(f, 0.25, 0.5), [255, 0, 0])
    });
    // Another file, and its composite handed over at once.
    player.open_with(
        &green,
        OpenOptions {
            start: Some(4.0),
            paused: true,
            ..OpenOptions::default()
        },
    );
    player.set_composite(Some(composite));
    grab_until(&player, true, "blue over green", |f| {
        near(colour(f, 0.75, 0.5), [0, 0, 255]) && near(colour(f, 0.25, 0.5), [0, 128, 0])
    });
}
