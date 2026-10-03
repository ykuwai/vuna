//! Integration tests for scene-cut detection, using the synthetic media from
//! `cargo xtask testdata`. Each test skips (passes with a note) when its file is missing.
//!
//! `scenes.mp4` has 9 shots (8 cuts, times in `scenes.txt`) encoded with default x264 settings;
//! `scenes-longgop.mp4` is the same picture with a keyframe only every 20 s. `scenes-rooms.mp4`
//! is 6 minutes with about 36 cuts between shots of an indoor, an outdoor and an indoor place
//! (D-093). `scenes-soft.mp4` is 20 minutes of soft cuts between nine muted places (D-100).
//! `scenes-fades.mp4` (default x264) and `scenes-fades-longgop.mp4` (a keyframe every 37 s) are a
//! 100 second film that breaks its chapters with black; `scenes-fades-long.mp4` is the same kind of
//! film in ten minutes, with hard cuts inside each place.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use vuna_player::{SceneDetector, SceneEvent};

const WAIT: Duration = Duration::from_secs(60);
/// A detected cut matches a true one if it is this close (seconds).
const TOLERANCE: f64 = 0.5;

fn testdata(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    if path.exists() {
        Some(path)
    } else {
        eprintln!(
            "skipping: {} missing (run `cargo xtask testdata`)",
            path.display()
        );
        None
    }
}

struct Scan {
    cuts: Vec<f64>,
    elapsed: Duration,
}

/// Runs a whole scan and checks the event contract along the way.
fn scan(path: &Path) -> Scan {
    scan_checked(path, true)
}

/// `completes`: the file is scannable, so progress must end at 1.0.
fn scan_checked(path: &Path, completes: bool) -> Scan {
    let started = Instant::now();
    let (tx, rx) = mpsc::channel();
    let detector = SceneDetector::start(path, move |e| {
        let _ = tx.send(e);
    })
    .expect("start scene detection");
    let mut cuts: Vec<f64> = Vec::new();
    let mut progress: Vec<f32> = Vec::new();
    loop {
        match rx.recv_timeout(WAIT).expect("the scan finishes") {
            SceneEvent::Cut(t) => {
                let last = cuts.last().copied().unwrap_or(0.0);
                assert!(t - last >= 2.0, "cut {t} too close to {last}");
                cuts.push(t);
            }
            SceneEvent::Progress(p) => {
                assert!((0.0..=1.0).contains(&p), "progress {p}");
                assert!(progress.last().is_none_or(|&l| p > l), "progress went back");
                progress.push(p);
            }
            SceneEvent::Done => break,
        }
    }
    let elapsed = started.elapsed();
    drop(detector);
    assert!(rx.try_recv().is_err(), "nothing after Done");
    if completes {
        assert_eq!(progress.last(), Some(&1.0), "progress ends at 1.0");
    }
    Scan { cuts, elapsed }
}

fn truth() -> Option<Vec<f64>> {
    times("scenes.txt")
}

/// The changes of place of `scenes-rooms.mp4`.
fn places() -> Option<Vec<f64>> {
    times("scenes-rooms.txt")
}

fn times(name: &str) -> Option<Vec<f64>> {
    let text = std::fs::read_to_string(testdata(name)?).expect("read the times");
    Some(
        text.lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| l.trim().parse().expect("a time"))
            .collect(),
    )
}

/// Returns (true cuts found, false positives) and prints the comparison.
fn compare(name: &str, found: &[f64], truth: &[f64]) -> (usize, usize) {
    let hits = truth
        .iter()
        .filter(|&&t| found.iter().any(|&f| (f - t).abs() <= TOLERANCE))
        .count();
    let false_positives: Vec<f64> = found
        .iter()
        .copied()
        .filter(|&f| !truth.iter().any(|&t| (f - t).abs() <= TOLERANCE))
        .collect();
    let errors: Vec<String> = found
        .iter()
        .filter_map(|&f| {
            truth
                .iter()
                .find(|&&t| (f - t).abs() <= TOLERANCE)
                .map(|&t| format!("{:+.3}", f - t))
        })
        .collect();
    eprintln!(
        "{name}: found {hits}/{} cuts, false positives {false_positives:?}, errors [{}]\n  \
         detected {found:?}\n  truth    {truth:?}",
        truth.len(),
        errors.join(" ")
    );
    (hits, false_positives.len())
}

#[test]
fn scenes_default_x264() {
    let (Some(path), Some(truth)) = (testdata("scenes.mp4"), truth()) else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes.mp4 scanned in {:?}", s.elapsed);
    let (hits, false_positives) = compare("scenes.mp4", &s.cuts, &truth);
    // Keyframe mode finds the cuts x264 marked with a keyframe, and looks closer between
    // keyframes that differ: that finds the cut from the noisy "life" shot to a plain colour,
    // which is cheap to code as a P-frame and gets no keyframe. The cut at 30 s is a real one
    // too, but only 3 s later than that: too close, so one of the two is left out.
    assert!(hits >= 7, "only {hits} of {} cuts found", truth.len());
    assert!(false_positives <= 1, "{false_positives} false positives");
    // Keyframe times are exact; a cut found between keyframes is placed within a few frames
    // (the frames without B-frames are the ones looked at).
    for cut in &s.cuts {
        let error = truth
            .iter()
            .map(|t| (cut - t).abs())
            .fold(f64::MAX, f64::min);
        assert!(
            error < 0.15 || error > TOLERANCE,
            "cut {cut} is {error}s off"
        );
    }
}

#[test]
fn scenes_long_gop_falls_back_to_dense_decoding() {
    let (Some(path), Some(truth)) = (testdata("scenes-longgop.mp4"), truth()) else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes-longgop.mp4 scanned in {:?}", s.elapsed);
    let (hits, false_positives) = compare("scenes-longgop.mp4", &s.cuts, &truth);
    assert_eq!(
        hits,
        truth.len(),
        "every cut is found when all frames are decoded"
    );
    assert!(false_positives <= 1, "{false_positives} false positives");
}

#[test]
fn many_cuts_in_one_place_make_one_chapter() {
    let (Some(path), Some(places)) = (testdata("scenes-rooms.mp4"), places()) else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes-rooms.mp4 scanned in {:?}: {:?}", s.elapsed, s.cuts);
    // Indoor, outdoor, indoor: the two changes of place and nothing else. The keyframe is the
    // first picture of the new shot, which can be a moment after the cut.
    assert_eq!(s.cuts.len(), places.len(), "chapter starts {:?}", s.cuts);
    for (cut, place) in s.cuts.iter().zip(&places) {
        assert!((cut - place).abs() <= TOLERANCE, "{cut} is not at {place}");
    }
    // A chapter is at least a twentieth of the video long.
    let mut starts = vec![0.0];
    starts.extend(&s.cuts);
    starts.push(361.0);
    assert!(starts.windows(2).all(|w| w[1] - w[0] >= 18.0));
}

#[test]
fn soft_cuts_in_long_footage_still_make_chapters() {
    // D-100: 20 minutes whose cuts all look alike (a muted palette per place, soft differences).
    // D-093 asked a change of 0.45 of such a video and ended with no chapters.
    let (Some(path), Some(places)) = (testdata("scenes-soft.mp4"), times("scenes-soft.txt")) else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes-soft.mp4 scanned in {:?}: {:?}", s.elapsed, s.cuts);
    // Chapters count 5 to 12 (cuts plus the first chapter).
    assert!(
        (4..=11).contains(&s.cuts.len()),
        "chapter starts {:?}",
        s.cuts
    );
    // Some changes of place are found (a keyframe can come up to 10 s after the cut).
    let found = places
        .iter()
        .filter(|&&p| s.cuts.iter().any(|&c| (c - p).abs() <= 12.0))
        .count();
    assert!(
        found >= 3,
        "only {found} of {} places: {:?}",
        places.len(),
        s.cuts
    );
    let mut starts = vec![0.0];
    starts.extend(&s.cuts);
    starts.push(1200.0);
    assert!(starts.windows(2).all(|w| w[1] - w[0] >= 25.0));
}

/// Checks that the chapter starts are the true ones, no more and no fewer, each within
/// `tolerance` seconds.
fn assert_chapters(name: &str, found: &[f64], truth: &[f64], tolerance: f64) {
    eprintln!("{name}: detected {found:?}, truth {truth:?}");
    assert_eq!(found.len(), truth.len(), "{name}: chapter starts {found:?}");
    for (f, t) in found.iter().zip(truth) {
        assert!(
            (f - t).abs() <= tolerance,
            "{name}: {f} is not at {t} ({found:?})"
        );
    }
}

/// Fades to black are chapter breaks, whether the keyframes can see them or not. The truth is the
/// end of the hold of black (the picture comes back), the bottom of a dip to black with no hold
/// and a hard cut to a dark scene (which is not black). There is no chapter for the opening fade
/// in, for the flash of two black frames inside a scene, nor for the closing fade out.
#[test]
fn fades_to_black_are_chapters_in_keyframe_mode() {
    let (Some(path), Some(truth)) = (testdata("scenes-fades.mp4"), times("scenes-fades.txt"))
    else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes-fades.mp4 scanned in {:?}", s.elapsed);
    assert_chapters("scenes-fades.mp4", &s.cuts, &truth, 0.75);
}

#[test]
fn fades_to_black_are_chapters_when_every_frame_is_decoded() {
    let (Some(path), Some(truth)) = (
        testdata("scenes-fades-longgop.mp4"),
        times("scenes-fades.txt"),
    ) else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes-fades-longgop.mp4 scanned in {:?}", s.elapsed);
    assert_chapters("scenes-fades-longgop.mp4", &s.cuts, &truth, 0.75);
}

#[test]
fn fades_beat_the_cuts_inside_a_place_in_a_long_film() {
    // Ten minutes have room for 5 chapters. A hard cut every 30 s inside each place scores
    // about as high as the change of place, but the fades and the cut to the dark scene win.
    let (Some(path), Some(truth)) = (
        testdata("scenes-fades-long.mp4"),
        times("scenes-fades-long.txt"),
    ) else {
        return;
    };
    let s = scan(&path);
    eprintln!("scenes-fades-long.mp4 scanned in {:?}", s.elapsed);
    assert_chapters("scenes-fades-long.mp4", &s.cuts, &truth, 0.75);
}

#[test]
fn single_shots_have_no_cuts() {
    // Continuous testsrc2 shots with periodic keyframes (2 s, and 8.3 s for HEVC).
    for name in ["clip-1080p.mp4", "clip-4k.mkv", "hevc-10bit.mkv"] {
        let Some(path) = testdata(name) else { continue };
        let s = scan(&path);
        eprintln!("{name}: {:?}, cuts {:?}", s.elapsed, s.cuts);
        assert!(s.cuts.is_empty(), "{name}: unexpected cuts {:?}", s.cuts);
    }
}

#[test]
fn unusable_files_just_finish() {
    let missing = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("no-such-video.mp4");
    let mut paths = vec![missing];
    paths.extend(testdata("audio-only.flac"));
    for path in paths {
        let s = scan_checked(&path, false);
        assert!(s.cuts.is_empty());
        assert!(s.elapsed < Duration::from_secs(5), "{:?}", s.elapsed);
    }
}

#[test]
fn drop_cancels_quickly() {
    // The long-GOP clip takes the slow path, so the scan is surely still running.
    let Some(path) = testdata("scenes-longgop.mp4") else {
        return;
    };
    for ms in [0, 5, 10, 20, 30, 50, 80, 120, 200, 400] {
        let delay = Duration::from_millis(ms);
        let (tx, rx) = mpsc::channel();
        let detector = SceneDetector::start(&path, move |e| {
            let _ = tx.send(e);
        })
        .expect("start scene detection");
        std::thread::sleep(delay);
        let started = Instant::now();
        drop(detector);
        let took = started.elapsed();
        eprintln!("drop after {delay:?} took {took:?}");
        // Typically 2-25 ms; the bound leaves room for a busy machine.
        assert!(took < Duration::from_millis(250), "drop took {took:?}");
        let events: Vec<SceneEvent> = rx.try_iter().collect();
        assert!(
            !events.contains(&SceneEvent::Done),
            "cancelled scans send no Done"
        );
    }
}

/// Timing harness: `VUNA_SCENE_BENCH=<file> cargo test --release --test scene bench -- --ignored`,
/// e.g. under `/usr/bin/time -v`.
#[test]
#[ignore = "benchmark; needs VUNA_SCENE_BENCH"]
fn bench() {
    let path = PathBuf::from(std::env::var_os("VUNA_SCENE_BENCH").expect("VUNA_SCENE_BENCH"));
    let s = scan(&path);
    eprintln!(
        "bench {}: {:.3} s, {} cuts {:?}",
        path.display(),
        s.elapsed.as_secs_f64(),
        s.cuts.len(),
        &s.cuts[..s.cuts.len().min(12)]
    );
}
