//! Frame stepping against generated clips (`testdata/step`, made by ffmpeg: `gop250.mp4` is
//! H.264 with one keyframe every 250 frames, `intra.mp4` has only keyframes). Each test skips
//! when its clip is missing.

use super::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FPS: f64 = 30.0;

fn clip(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/step")
        .join(name);
    path.is_file().then_some(path).or_else(|| {
        eprintln!("skipping: {name} missing in testdata/step");
        None
    })
}

fn paused_at(path: &Path, start: f64) -> Player {
    let player = Player::new(|| {}).expect("create player");
    player.mpv().set_property("vo", "null").unwrap();
    player.mpv().set_property("ao", "null").unwrap();
    player.mpv().set_property("hwdec", "no").unwrap();
    player.renderer_attached();
    player.open_with(
        path,
        OpenOptions {
            start: Some(start),
            paused: true,
            ..OpenOptions::default()
        },
    );
    settle(&player, Duration::from_millis(800));
    player
}

/// Waits until the position has not changed for `quiet`.
fn settle(player: &Player, quiet: Duration) -> f64 {
    let mut last = player.state().position;
    let mut since = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(30);
    while since.elapsed() < quiet && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        let now = player.state().position;
        if (now - last).abs() > 1e-6 {
            last = now;
            since = Instant::now();
        }
    }
    last
}

fn presses(player: &Player, forward: bool, count: usize, gap_ms: u64) {
    for _ in 0..count {
        player.apply(PlayerCommand::FrameStep { forward });
        std::thread::sleep(Duration::from_millis(gap_ms));
    }
}

/// Presses `count` steps `gap_ms` apart from `start` and returns how many frames the position
/// moved (negative backward), after it has stopped moving.
fn moved(name: &str, forward: bool, count: usize, gap_ms: u64, start: f64) -> Option<i64> {
    let player = paused_at(&clip(name)?, start);
    let before = settle(&player, Duration::from_millis(300));
    presses(&player, forward, count, gap_ms);
    let after = settle(&player, Duration::from_millis(1000));
    assert!(player.state().paused, "stepping leaves the video paused");
    Some(((after - before) * FPS).round() as i64)
}

/// Held key repeat and quick taps: every press counts, long GOP or not (before the steps were
/// serialized, ten presses 33 ms apart moved nine frames and ten at once moved one).
#[test]
fn rapid_back_steps_all_count() {
    for name in ["intra.mp4", "gop250.mp4"] {
        for (count, gap) in [(1, 0), (10, 100), (10, 33), (30, 33), (10, 0)] {
            if let Some(frames) = moved(name, false, count, gap, 20.0) {
                assert_eq!(frames, -(count as i64), "{name} x{count} every {gap} ms");
            }
        }
    }
}

#[test]
fn forward_steps_are_unchanged() {
    if let Some(frames) = moved("gop250.mp4", true, 10, 0, 20.0) {
        assert_eq!(frames, 10);
    }
}

#[test]
fn back_and_forward_presses_keep_their_order() {
    let Some(path) = clip("gop250.mp4") else {
        return;
    };
    let player = paused_at(&path, 20.0);
    let before = settle(&player, Duration::from_millis(300));
    // 6 back, 2 forward, 3 back, 1 forward: net 6 frames back.
    for forward in [
        false, false, false, false, false, false, true, true, false, false, false, true,
    ] {
        player.apply(PlayerCommand::FrameStep { forward });
        std::thread::sleep(Duration::from_millis(20));
    }
    let after = settle(&player, Duration::from_millis(1000));
    assert_eq!(((after - before) * FPS).round() as i64, -6);
}

/// Stepping back while playing pauses, like the single step does.
#[test]
fn back_steps_pause_a_playing_video() {
    let Some(path) = clip("gop250.mp4") else {
        return;
    };
    let player = paused_at(&path, 20.0);
    player.apply(PlayerCommand::Play);
    std::thread::sleep(Duration::from_millis(600));
    for _ in 0..5 {
        player.apply(PlayerCommand::FrameStep { forward: false });
    }
    settle(&player, Duration::from_millis(1000));
    assert!(player.state().paused);
}

/// At the first frame there is nothing to step back to, and the steps stay responsive.
#[test]
fn back_steps_at_the_start_do_not_wedge() {
    let Some(path) = clip("intra.mp4") else {
        return;
    };
    let player = paused_at(&path, 0.0);
    presses(&player, false, 5, 30);
    settle(&player, Duration::from_millis(500));
    assert!(player.state().position < 0.04);
    presses(&player, true, 3, 100);
    let at = settle(&player, Duration::from_millis(500));
    presses(&player, false, 2, 100);
    let back = settle(&player, Duration::from_millis(500));
    assert_eq!(((at - back) * FPS).round() as i64, 2, "at {at} then {back}");
}
