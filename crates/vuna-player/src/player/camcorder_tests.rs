//! Camcorder clips from `cargo xtask testdata` (D-080): interlaced footage is deinterlaced,
//! progressive footage is not touched. Each test skips (passes with a note) when its clip is
//! missing. Software decoding and no video output keep the pictures the same on every machine;
//! what the hardware path does is checked by hand (see D-080).

use super::*;
use crate::Frame;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const AVCHD: &str = "PRIVATE/AVCHD/BDMV/STREAM/00001.MTS";
const INTERLACED: [&str; 4] = [AVCHD, "hdv.m2t", "dv.dv", "MOD/MOV001.MOD"];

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

/// A player that draws nowhere. `deinterlace` false is the player as it was before D-080.
fn headless_player(deinterlace: bool) -> Player {
    let player = Player::with_deinterlace(|| {}, deinterlace).expect("create player");
    let mpv = player.mpv();
    mpv.set_property("vo", "null").expect("vo=null");
    mpv.set_property("ao", "null").expect("ao=null");
    mpv.set_property("hwdec", "no").expect("hwdec=no");
    player.renderer_attached();
    player
}

fn wait_until(check: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Opens `path` paused at its start and grabs the frame shown there, as the app does when it
/// copies a scene to the clipboard.
fn grab_first_frame(player: &Player, path: &Path) -> Frame {
    player.open_with(
        path,
        OpenOptions {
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
    // Let the deinterlacer, when it switches on, redo the frame.
    std::thread::sleep(Duration::from_millis(500));
    let mut last = String::new();
    for _ in 0..20 {
        let (tx, rx) = mpsc::channel();
        player.grab_frame(move |f| {
            let _ = tx.send(f);
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(frame)) => {
                dump(&frame);
                return frame;
            }
            Ok(Err(e)) => last = e.to_string(),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("the grab never worked: {last}");
}

/// Writes the frame as a PPM into `$VUNA_THUMB_DUMP_DIR` (when set), for looking at.
fn dump(frame: &Frame) {
    let Some(dir) = std::env::var_os("VUNA_THUMB_DUMP_DIR") else {
        return;
    };
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let mut ppm = format!("P6 {} {} 255\n", frame.width, frame.height).into_bytes();
    ppm.extend(frame.rgba.chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
    let _ = std::fs::write(PathBuf::from(dir).join(format!("grab-{n}.ppm")), ppm);
}

/// How many pixels look combed: brighter (or darker) than the rows above and below by more than
/// a threshold, the pattern two fields of a moving edge make. Static picture detail hardly
/// counts, since both fields have it in the same place.
fn combed_pixels(frame: &Frame) -> usize {
    const THRESHOLD: i32 = 40;
    let (w, h) = (frame.width as usize, frame.height as usize);
    let luma = |x: usize, y: usize| {
        let p = &frame.rgba[(y * w + x) * 4..];
        (i32::from(p[0]) * 299 + i32::from(p[1]) * 587 + i32::from(p[2]) * 114) / 1000
    };
    let mut count = 0;
    for y in 1..h - 1 {
        for x in 0..w {
            let here = luma(x, y);
            let (up, down) = (luma(x, y - 1) - here, luma(x, y + 1) - here);
            if (up > THRESHOLD && down > THRESHOLD) || (up < -THRESHOLD && down < -THRESHOLD) {
                count += 1;
            }
        }
    }
    count
}

/// Every interlaced camcorder clip has combing when it is played the old way and almost none
/// with the deinterlacer.
#[test]
fn interlaced_clips_are_deinterlaced() {
    for name in INTERLACED {
        let Some(path) = clip(name) else { continue };
        let raw = combed_pixels(&grab_first_frame(&headless_player(false), &path));
        let clean = combed_pixels(&grab_first_frame(&headless_player(true), &path));
        eprintln!("{name}: combed pixels without {raw}, with deinterlacing {clean}");
        assert!(raw > 1000, "{name}: the clip should show combing ({raw})");
        assert!(
            clean * 10 < raw,
            "{name}: deinterlacing left {clean} combed pixels of {raw}"
        );
    }
}

/// Progressive footage comes out exactly as it does without the deinterlacer, and the
/// deinterlacer switches off again for the next file.
#[test]
fn progressive_clips_are_not_touched() {
    let (Some(progressive), Some(interlaced)) = (clip("xavc-s.mp4"), clip(AVCHD)) else {
        return;
    };
    let off = grab_first_frame(&headless_player(false), &progressive);
    let player = headless_player(true);
    let on = grab_first_frame(&player, &progressive);
    assert_eq!((on.width, on.height), (off.width, off.height));
    assert!(
        on.rgba == off.rgba,
        "the deinterlacer changed a progressive picture"
    );
    // Not a blank picture that would match trivially.
    assert!(on.rgba.iter().filter(|&&b| b > 32).count() > on.rgba.len() / 10);

    // An interlaced file on the same player switches it on, a progressive one after it off.
    let combed = combed_pixels(&grab_first_frame(&player, &interlaced));
    assert!(combed < 200, "{combed} combed pixels on the same player");
    let again = grab_first_frame(&player, &progressive);
    assert!(
        again.rgba == off.rgba,
        "the deinterlacer stayed on for the next file"
    );
}

/// Each clip plays, seeks and has the audio track its camera would have written.
#[test]
fn camcorder_clips_play_and_seek_with_audio() {
    for name in [AVCHD, "hdv.m2t", "dv.dv", "xavc-s.mp4", "MOD/MOV001.MOD"] {
        let Some(path) = clip(name) else { continue };
        let player = headless_player(true);
        player.apply(PlayerCommand::Open {
            path: path.clone(),
            start: None,
        });
        let played = wait_until(|| {
            let st = player.state();
            st.media.is_some() && st.position > 0.2 && st.tracks_of(TrackKind::Audio).count() >= 1
        });
        assert!(
            played,
            "{name} did not play with audio: {:?}",
            player.state()
        );
        let st = player.state();
        assert_eq!(st.tracks_of(TrackKind::Audio).count(), 1, "{name}");
        let duration = st.media.as_ref().and_then(|m| m.duration).unwrap_or(0.0);
        if duration > 2.5 {
            player.apply(PlayerCommand::Seek(SeekTarget::Absolute(duration - 1.5)));
            assert!(
                wait_until(|| player.state().position > duration - 1.6),
                "{name} did not seek: {:?}",
                player.state()
            );
        }
    }
}
