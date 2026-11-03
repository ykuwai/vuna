//! Integration tests for the seek-bar thumbnailer, using the synthetic media from
//! `cargo xtask testdata`. Each test skips (passes with a note) when its file is missing.
//!
//! Set `VUNA_THUMB_DUMP_DIR` to also write the decoded frames there as raw RGBA
//! (`<name>-<w>x<h>.rgba`) for visual inspection.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

mod common;
use common::testdata;

use vuna_player::{Thumbnail, Thumbnailer};

const WAIT: Duration = Duration::from_secs(10);

fn open(name: &str, width: u32) -> Option<(Thumbnailer, Receiver<Thumbnail>)> {
    let path = testdata(name)?;
    let (tx, rx) = mpsc::channel();
    let thumbnailer = Thumbnailer::new(&path, width, move |t| {
        let _ = tx.send(t);
    })
    .expect("create thumbnailer");
    Some((thumbnailer, rx))
}

/// Requests `time` and waits for its frame, returning it and the latency.
fn fetch(thumbnailer: &Thumbnailer, rx: &Receiver<Thumbnail>, time: f64) -> (Thumbnail, Duration) {
    let started = Instant::now();
    thumbnailer.request(time);
    let thumbnail = rx.recv_timeout(WAIT).expect("thumbnail in time");
    (thumbnail, started.elapsed())
}

fn check_frame(t: &Thumbnail, width: u32, height: u32) {
    assert_eq!((t.width, t.height), (width, height));
    assert_eq!(t.rgba.len(), (width * height * 4) as usize);
    assert!(
        t.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
        "alpha must be opaque"
    );
    let bright = t
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3].iter().any(|&c| c > 32))
        .count();
    assert!(
        bright > t.rgba.len() / 4 / 10,
        "frame is (almost) black: {bright} bright pixels"
    );
}

fn dump(name: &str, t: &Thumbnail) {
    if let Some(dir) = std::env::var_os("VUNA_THUMB_DUMP_DIR") {
        let path = PathBuf::from(dir).join(format!("{name}-{}x{}.rgba", t.width, t.height));
        std::fs::write(&path, &t.rgba).expect("write dump");
        eprintln!("wrote {} (actual {:.3}s)", path.display(), t.actual);
    }
}

#[test]
fn clip_4k_frames_sizes_positions_and_cache() {
    let Some((thumbnailer, rx)) = open("clip-4k.mkv", 320) else {
        return;
    };
    // Keyframes are every 2 s in this clip.
    let mut uncached = Vec::new();
    for (i, time) in [10.0, 31.0, 45.5, 3.2, 58.0].into_iter().enumerate() {
        let (t, latency) = fetch(&thumbnailer, &rx, time);
        eprintln!(
            "4k: requested {time:>5.1}s -> actual {:>6.3}s in {latency:?}{}",
            t.actual,
            if i == 0 { " (includes open)" } else { "" }
        );
        check_frame(&t, 320, 180);
        assert_eq!(t.requested, time);
        assert!(
            (t.actual - time).abs() <= 2.1,
            "actual {} too far from {time}",
            t.actual
        );
        if i > 0 {
            uncached.push(latency);
        }
        if time == 31.0 {
            dump("clip-4k-31s", &t);
        }
    }
    eprintln!("4k: uncached latencies {uncached:?}");
    assert_eq!(thumbnailer.duration().map(f64::round), Some(60.0));

    // Same 0.5 s bucket as before: served from the cache without seeking.
    let (t, latency) = fetch(&thumbnailer, &rx, 31.1);
    eprintln!("4k: cached 31.1s -> {:.3}s in {latency:?}", t.actual);
    check_frame(&t, 320, 180);
    assert!(
        latency < Duration::from_millis(20),
        "cache hit took {latency:?}"
    );

    // The right edge of the seek bar: exactly the duration, and beyond it.
    let duration = thumbnailer.duration().expect("duration");
    for time in [duration, 1e9] {
        let (t, latency) = fetch(&thumbnailer, &rx, time);
        eprintln!("4k: end {time}s -> {:.3}s in {latency:?}", t.actual);
        check_frame(&t, 320, 180);
        assert!(t.actual >= 56.0, "end frame at {}", t.actual);
        assert!(latency < Duration::from_secs(1), "end took {latency:?}");
    }

    let started = Instant::now();
    drop(thumbnailer);
    eprintln!("4k: drop after use took {:?}", started.elapsed());
}

#[test]
fn latest_request_wins() {
    let Some((thumbnailer, rx)) = open("clip-1080p.mp4", 320) else {
        return;
    };
    for time in [1.0, 5.0, 9.0, 13.0, 17.0, 21.0] {
        thumbnailer.request(time);
    }
    let mut last = rx.recv_timeout(WAIT).expect("a thumbnail");
    while let Ok(t) = rx.recv_timeout(Duration::from_secs(2)) {
        last = t;
    }
    assert_eq!(
        last.requested, 21.0,
        "the newest request must be served last"
    );
    check_frame(&last, 320, 180);
}

#[test]
fn hevc_10bit() {
    let Some((thumbnailer, rx)) = open("hevc-10bit.mkv", 320) else {
        return;
    };
    // Sparse keyframes (0 s and ~8.3 s), so don't check the position closely.
    let (t, latency) = fetch(&thumbnailer, &rx, 5.0);
    eprintln!("hevc: 5.0s -> {:.3}s in {latency:?}", t.actual);
    check_frame(&t, 320, 180);
    assert!((0.0..=10.0).contains(&t.actual));
    dump("hevc-10bit-5s", &t);
}

#[test]
fn sparse_keyframes_show_the_hovered_moment() {
    let Some((thumbnailer, rx)) = open("scenes-longgop.mp4", 320) else {
        return;
    };
    // Keyframes only at 0, 20 and 40 s: the keyframe before would be up to 20 s off.
    for time in [10.0, 27.0, 33.5, 52.0] {
        let (t, latency) = fetch(&thumbnailer, &rx, time);
        eprintln!("longgop: {time:>4.1}s -> {:.3}s in {latency:?}", t.actual);
        check_frame(&t, 320, 180);
        assert!(
            (t.actual - time).abs() <= 0.1,
            "actual {} too far from {time}",
            t.actual
        );
    }
}

#[test]
fn larger_width_for_visual_check() {
    let Some((thumbnailer, rx)) = open("clip-4k.mkv", 640) else {
        return;
    };
    let (t, _) = fetch(&thumbnailer, &rx, 20.0);
    check_frame(&t, 640, 360);
    dump("clip-4k-20s", &t);
}

#[test]
fn audio_only_yields_nothing_and_drops_quickly() {
    let Some((thumbnailer, rx)) = open("audio-only.flac", 320) else {
        return;
    };
    thumbnailer.request(1.0);
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_err());
    let started = Instant::now();
    drop(thumbnailer);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn drop_while_busy_and_bad_input() {
    let Some((thumbnailer, _rx)) = open("clip-4k.mkv", 320) else {
        return;
    };
    thumbnailer.request(f64::NAN);
    thumbnailer.request(-5.0);
    thumbnailer.request(1e9);
    let started = Instant::now();
    drop(thumbnailer);
    eprintln!("drop while busy took {:?}", started.elapsed());
    assert!(started.elapsed() < Duration::from_secs(2));

    assert!(Thumbnailer::new(&PathBuf::from("x.mkv"), 0, |_| {}).is_err());
}
