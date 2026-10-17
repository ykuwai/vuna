//! The whole way of a take into the preview, on real ffmpeg (skipped without it): a take on the
//! fake microphone (a 1 kHz tone) over part of a video whose own sound is a 440 Hz tone,
//! placed by the editor, the preview's mix rendered as the editor renders it, and the mix
//! measured where the take is and where it is not.

use super::*;
use crate::edit_host::video::Load;
use std::process::Command;
use vuna_record::fake::{FakeBackend, FakeInput};
use vuna_record::{CountIn, MicPermission, Recorder};
use vuna_videoedit::{Backend, Ffmpeg};

/// A 6 s video with a 440 Hz tone as its sound.
fn video(ff: &Ffmpeg, dir: &Path) -> PathBuf {
    let src = dir.join("clip.mp4");
    let codec: &[&str] = if ff.caps.libx264 {
        &[
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ]
    } else {
        &["-c:v", "mpeg4"]
    };
    let made = Command::new(&ff.ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=25:d=6",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
        ])
        .args(codec)
        .args(["-c:a", "aac", "-shortest", "-y"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    src
}

/// The strength of `hz` in `samples` (16 kHz mono), Goertzel, normalised to the amplitude.
fn tone(samples: &[f32], hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / 16_000.0;
    let (mut s1, mut s2) = (0.0f64, 0.0f64);
    for &x in samples {
        let s = f64::from(x) + 2.0 * w.cos() * s1 - s2;
        s2 = s1;
        s1 = s;
    }
    let power = s1 * s1 + s2 * s2 - 2.0 * w.cos() * s1 * s2;
    2.0 * power.sqrt() / samples.len().max(1) as f64
}

/// The mix from `from` to `to` seconds, 16 kHz mono.
fn decode(ff: &Ffmpeg, file: &Path, from: f64, to: f64) -> Vec<f32> {
    let out = Command::new(&ff.ffmpeg)
        .args([
            "-v",
            "error",
            "-ss",
            &format!("{from}"),
            "-t",
            &format!("{}", to - from),
            "-i",
        ])
        .arg(file)
        .args(["-ac", "1", "-ar", "16000", "-f", "f32le", "-"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// A take of `range` on the fake microphone (a 1 kHz tone), run to its end in real time.
fn take(video: &Path, range: (f64, f64), mode: ClipMode) -> Ended {
    let rec = Arc::new(Recorder::new(FakeBackend {
        input: FakeInput {
            tone_hz: 1000.0,
            ..FakeInput::default()
        },
        ..FakeBackend::default()
    }));
    let starter: record::Starter = Arc::new(move |req| rec.start(req));
    let stamp = format!("e2e-{}", range.0);
    let mut r = Recording::begin(
        range,
        mode,
        record::take_path(video, &stamp),
        DeviceChoice::Default,
        MicPermission::Granted,
        starter,
        Arc::new(|| {}),
    )
    .unwrap();
    r.count_in = CountIn {
        beats: 3,
        interval: Duration::from_millis(40),
        lead: Duration::from_millis(150),
        ..CountIn::default()
    }
    .lead_for_pre_roll(Duration::ZERO, Duration::from_millis(300));
    r.pre_roll = r.pre_roll.min(0.5);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let (_, Some(ended)) = r.pump(Instant::now()) {
            return ended;
        }
        assert!(Instant::now() < deadline, "the take never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Plays the result as Space does until the edited sound is attached; its file.
fn attached_mix(e: &mut Editor) -> PathBuf {
    e.preview.on = true;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        e.pick_up_sound();
        if let PreviewSound::Attach(file) = e.preview_sound() {
            e.sound.preview.attached = Some((Some(1), file.clone()));
            return file;
        }
        assert!(
            e.sound.preview.failed.is_none(),
            "the mix failed: {:?}",
            e.sound.message
        );
        assert!(Instant::now() < deadline, "the mix never came");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn editor_on(ff: &Ffmpeg, src: &Path) -> Editor {
    let index = ff.probe(src, &CancelFlag::new()).unwrap();
    let load = (
        Arc::new(Mutex::new(Load::Ready(Arc::new(index)))),
        CancelFlag::new(),
    );
    let mut e = Editor::with_load(1, src.to_path_buf(), 6.0, None, load);
    e.pick_up_index();
    assert!(e.index.is_some());
    e
}

// The heaviest of the app's tests (a whole take, a render, a comparison): run it with
// `cargo test -p vuna-app -- --ignored` (docs/research/video-edit-2026-10.md, section 13).
#[test]
#[ignore = "end to end with ffmpeg; cargo test -- --ignored"]
fn a_replacing_take_is_what_the_preview_plays_over_its_range() {
    let Ok(ff) = Ffmpeg::locate(None) else {
        vuna_core::tools_missing("no ffmpeg");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let src = video(&ff, dir.path());
    let mut e = editor_on(&ff, &src);
    // A take over 2 .. 3.5 s, replacing the original there.
    let ended = take(&src, (2.0, 3.5), ClipMode::Replace);
    let rewind = finish_take(&mut e, ended);
    let clip = e
        .edl
        .audio()
        .clips
        .last()
        .cloned()
        .expect("the take is a clip");
    // The player goes back to the take's start: the next Space plays it (the take stopped
    // after its range, where the original plays on).
    assert_eq!(rewind, Some(clip.at));
    assert_eq!(clip.mode, ClipMode::Replace);
    assert!(clip.at >= 2.0 && clip.at < 2.15, "{}", clip.at);
    assert!(e.edl.audio().clip_heard(0));
    let mix = attached_mix(&mut e);
    // Inside the take: the take's tone, none of the original's.
    let inside = decode(&ff, &mix, 2.4, 3.2);
    let (take_hz, original_hz) = (tone(&inside, 1000.0), tone(&inside, 440.0));
    assert!(take_hz > 0.1, "the take is heard: {take_hz}");
    assert!(
        original_hz < 0.01,
        "the original is silenced: {original_hz}"
    );
    // Outside: the original, and no take.
    let before = decode(&ff, &mix, 0.5, 1.5);
    assert!(tone(&before, 440.0) > 0.05, "{}", tone(&before, 440.0));
    assert!(tone(&before, 1000.0) < 0.01, "{}", tone(&before, 1000.0));
    // A second take over 4 .. 5 s: the mix is made again with both.
    let ended = take(&src, (4.0, 5.0), ClipMode::Replace);
    finish_take(&mut e, ended);
    e.preview.on = false;
    let _ = e.preview_sound();
    let second = attached_mix(&mut e);
    assert_ne!(second, mix);
    for (a, b) in [(2.4, 3.2), (4.3, 4.8)] {
        let s = decode(&ff, &second, a, b);
        assert!(tone(&s, 1000.0) > 0.1 && tone(&s, 440.0) < 0.01, "{a}..{b}");
    }
    let _ = std::fs::remove_file(&mix);
    let _ = std::fs::remove_file(&second);
}
