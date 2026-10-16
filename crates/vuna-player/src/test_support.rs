//! What the unit tests share: the media `cargo xtask testdata` makes, a player that draws
//! nowhere, waiting for it, grabbing its frames, and an ffmpeg to make clips with.

use crate::{Frame, OpenOptions, Player};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// `testdata/<rel>` of the repository, or `None` (with a note) when it was not made, so the test
/// skips instead of failing.
pub(crate) fn testdata(rel: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(rel);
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

/// A player that loads right away and draws nowhere: no video or audio output (the same
/// everywhere; without a device mpv would drop the audio track), software decoding.
/// `deinterlace` false is the player as it was before D-080.
pub(crate) fn headless(deinterlace: bool) -> Player {
    let player = Player::with_deinterlace(|| {}, deinterlace).expect("create player");
    let mpv = player.mpv();
    mpv.set_property("vo", "null").expect("vo=null");
    mpv.set_property("ao", "null").expect("ao=null");
    mpv.set_property("hwdec", "no").expect("hwdec=no");
    player.renderer_attached();
    player
}

/// Opens `path` paused at `start` and waits for its picture.
pub(crate) fn open_paused(player: &Player, path: &Path, start: Option<f64>) {
    player.open_with(
        path,
        OpenOptions {
            start,
            paused: true,
            ..OpenOptions::default()
        },
    );
    let sized = || {
        player
            .mpv()
            .get_property::<i64>("video-params/w")
            .is_ok_and(|w| w > 0)
    };
    assert!(
        wait_until(|| player.state().paused && sized()),
        "no picture"
    );
}

/// Waits until `check` holds; false after 15 s.
pub(crate) fn wait_until(check: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Waits until the frame on screen (with the subtitles or without) satisfies `ok`; fails the
/// test after 20 s, saying `what` it waited for.
pub(crate) fn grab_until(
    player: &Player,
    subtitles: bool,
    what: &str,
    ok: impl Fn(&Frame) -> bool,
) -> Frame {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(f) = grab(player, subtitles)
            && ok(&f)
        {
            return f;
        }
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The frame on screen (with the subtitles or without), `None` when the grab fails.
pub(crate) fn grab(player: &Player, subtitles: bool) -> Option<Frame> {
    let (tx, rx) = mpsc::channel();
    player.grab_frame_with(subtitles, move |f| {
        let _ = tx.send(f);
    });
    rx.recv_timeout(Duration::from_secs(10)).ok()?.ok()
}

/// The frame on screen, tried again for a while: panics when no grab works.
pub(crate) fn grab_retrying(player: &Player) -> Frame {
    for _ in 0..20 {
        if let Some(f) = grab(player, true) {
            return f;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the grab never worked");
}

/// Runs the ffmpeg on `PATH` quietly; false when there is none or it fails.
pub(crate) fn ffmpeg(args: &[&str]) -> bool {
    std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-v", "error", "-y"])
        .args(args)
        .status()
        .is_ok_and(|s| s.success())
}
