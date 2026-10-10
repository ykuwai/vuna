//! Probing and remuxing real (tiny, synthetic) files with the ffmpeg that vuna-videoedit finds,
//! and a whole send of them to the fake device. Skipped with a note when there is no ffmpeg.

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use vuna_cast::fake::{Behavior, FakeCast, FakeEvent};
use vuna_cast::prepare::{
    self, Action, Container, DeviceTier, PrepareError, Risk, Target, Transcoding,
};
use vuna_cast::{
    CastSession, Device, Receiver, ReceiverKind, SessionError, SessionOptions, SessionSlot,
};
use vuna_videoedit::backend::CancelFlag;
use vuna_videoedit::ffmpeg::Ffmpeg;

const LOOP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn ffmpeg() -> Option<Ffmpeg> {
    match Ffmpeg::locate(None) {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!("skipped: {e}");
            None
        }
    }
}

/// A 2 second clip. `video` and `audio` are lists of ffmpeg output options per stream.
fn clip(
    ff: &Ffmpeg,
    dir: &Path,
    name: &str,
    video: &[&str],
    audios: &[&[&str]],
) -> Option<PathBuf> {
    let out = dir.join(name);
    let mut cmd = Command::new(&ff.ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=2:size=320x240:rate=15",
    ]);
    for _ in audios {
        cmd.args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"]);
    }
    cmd.args(["-map", "0:v"]);
    for (i, _) in audios.iter().enumerate() {
        cmd.args(["-map", &format!("{}:a", i + 1)]);
    }
    cmd.args(video);
    for (i, a) in audios.iter().enumerate() {
        // Per output audio stream options need the stream specifier added.
        let mut it = a.iter();
        while let (Some(k), Some(v)) = (it.next(), it.next()) {
            cmd.args([format!("{k}:a:{i}"), (*v).to_string()]);
        }
    }
    cmd.arg(&out);
    let status = cmd.status().ok()?;
    if !status.success() {
        eprintln!("skipped: ffmpeg could not make {name} (an encoder is missing?)");
        return None;
    }
    Some(out)
}

fn h264() -> Vec<&'static str> {
    vec![
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
    ]
}

fn streams(ff: &Ffmpeg, path: &Path) -> Vec<String> {
    let out = Command::new(&ff.ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .collect()
}

fn token() -> CancelFlag {
    CancelFlag::new()
}

#[test]
fn an_mkv_is_probed_decided_and_copied_into_an_mp4_with_the_index_up_front() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "a.mkv", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let facts = prepare::probe(&ff, &src, &token()).unwrap();
    assert_eq!(facts.container, Container::Matroska);
    assert_eq!(facts.video.as_ref().unwrap().codec, "h264");
    assert_eq!(facts.audio.len(), 1);
    assert!(
        facts.duration > 1.5 && facts.duration < 2.5,
        "{}",
        facts.duration
    );

    let mut seen = Vec::new();
    let p = prepare::prepare(&ff, &src, DeviceTier::Unknown, &token(), &mut |f| {
        seen.push(f)
    })
    .unwrap();
    assert!(matches!(p.decision.action, Action::Remux { .. }));
    assert_eq!(p.content_type, "video/mp4");
    assert!(p.decision.risks.is_empty());
    assert_eq!(seen.last(), Some(&1.0));
    assert!(
        seen.windows(2).all(|w| w[0] <= w[1]),
        "progress only goes forward: {seen:?}"
    );
    let temp_path = p.path.clone();
    assert!(
        temp_path.starts_with(std::env::temp_dir()),
        "the copy is in the temporary folder, not beside the source"
    );
    assert_ne!(temp_path.parent(), src.parent());
    assert_eq!(
        streams(&ff, &temp_path),
        ["h264,video", "aac,audio"],
        "copied, not re-encoded"
    );
    let bytes = std::fs::read(&temp_path).unwrap();
    let find = |needle: &[u8]| bytes.windows(4).position(|w| w == needle).unwrap();
    assert_eq!(&bytes[4..8], b"ftyp");
    assert!(
        find(b"moov") < find(b"mdat"),
        "faststart: the index comes first"
    );
    // The source is untouched and the copy goes away with the value.
    assert!(src.exists());
    drop(p);
    assert!(!temp_path.exists(), "the temporary copy is deleted");
}

#[test]
fn an_mp4_with_h264_and_aac_is_served_as_it_is() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "a.mp4", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let p = prepare::prepare(&ff, &src, DeviceTier::Unknown, &token(), &mut |_| {}).unwrap();
    assert_eq!(p.decision.action, Action::Direct);
    assert_eq!(p.path, src);
    assert!(p.temp.is_none());
    assert_eq!(p.content_type, "video/mp4");
}

#[test]
fn the_playable_audio_track_is_the_one_kept() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    // AC-3 first (a gamble), AAC second (certain): the AAC one is kept.
    let Some(src) = clip(
        &ff,
        dir.path(),
        "two.mkv",
        &h264(),
        &[&["-c", "ac3"], &["-c", "aac"]],
    ) else {
        return;
    };
    let p = prepare::prepare(&ff, &src, DeviceTier::Unknown, &token(), &mut |_| {}).unwrap();
    assert!(
        matches!(
            p.decision.action,
            Action::Remux {
                audio_stream: Some(2)
            }
        ),
        "{:?}",
        p.decision
    );
    assert_eq!(streams(&ff, &p.path), ["h264,video", "aac,audio"]);
}

#[test]
fn hevc_is_a_gamble_on_an_unknown_model_and_refused_on_a_display() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(
        &ff,
        dir.path(),
        "h.mkv",
        &[
            "-c:v",
            "libx265",
            "-x265-params",
            "log-level=none",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ],
        &[&["-c", "aac"]],
    ) else {
        return;
    };
    let p = prepare::prepare(&ff, &src, DeviceTier::Unknown, &token(), &mut |_| {}).unwrap();
    assert!(matches!(p.decision.action, Action::Remux { .. }));
    assert_eq!(p.decision.risks, vec![Risk::Hevc]);
    assert!(p.decision.is_a_gamble());
    assert_eq!(streams(&ff, &p.path)[0], "hevc,video");
    match prepare::prepare(&ff, &src, DeviceTier::Basic, &token(), &mut |_| {}) {
        Err(PrepareError::NeedsReencode(b)) => assert!(!b.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn ten_bit_h264_is_refused_without_running_ffmpeg_for_a_copy() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(
        &ff,
        dir.path(),
        "t.mkv",
        &[
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p10le",
        ],
        &[&["-c", "aac"]],
    ) else {
        return;
    };
    assert!(matches!(
        prepare::prepare(&ff, &src, DeviceTier::Ultra, &token(), &mut |_| {}),
        Err(PrepareError::NeedsReencode(_))
    ));
}

#[test]
fn ten_bit_h264_and_hevc_become_8_bit_h264_with_aac_when_transcoding_is_allowed() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(ten) = clip(
        &ff,
        dir.path(),
        "t.mkv",
        &[
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p10le",
        ],
        &[&["-c:a", "ac3"]],
    ) else {
        return;
    };
    let target = Target::Cast(DeviceTier::Ultra);
    let made = prepare::prepare_with(
        &ff,
        &ten,
        &target,
        Transcoding::Needed,
        &token(),
        &mut |_| {},
    )
    .unwrap();
    assert!(matches!(
        made.decision.action,
        Action::Transcode { video: true, .. }
    ));
    assert_eq!(made.content_type, "video/mp4");
    assert_eq!(
        streams(&ff, &made.path),
        ["h264,video", "aac,audio"].map(String::from)
    );
    let facts = prepare::probe(&ff, &made.path, &token()).unwrap();
    assert_eq!(facts.video.unwrap().pix_fmt.as_deref(), Some("yuv420p"));

    // Always: even a file that plays as it is is made over (a device refused it).
    let Some(plain) = clip(&ff, dir.path(), "p.mp4", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let again = prepare::prepare_with(
        &ff,
        &plain,
        &target,
        Transcoding::Always,
        &token(),
        &mut |_| {},
    )
    .unwrap();
    assert!(matches!(again.decision.action, Action::Transcode { .. }));
    assert_ne!(again.path, plain);
    // And Never refuses what needs it, as before.
    assert!(matches!(
        prepare::prepare_with(
            &ff,
            &ten,
            &target,
            Transcoding::Never,
            &token(),
            &mut |_| {}
        ),
        Err(PrepareError::NeedsReencode(_))
    ));
}

#[test]
fn a_cancelled_remux_stops_and_leaves_nothing() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "a.mkv", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let cancel = CancelFlag::new();
    cancel.cancel();
    assert!(matches!(
        prepare::prepare(&ff, &src, DeviceTier::Unknown, &cancel, &mut |_| {}),
        Err(PrepareError::Cancelled)
    ));
}

#[test]
fn a_file_that_is_not_media_is_a_probe_error() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("x.mp4");
    std::fs::write(&bad, b"not a video").unwrap();
    assert!(matches!(
        prepare::probe(&ff, &bad, &token()),
        Err(PrepareError::Probe(_))
    ));
    assert!(prepare::probe(&ff, &dir.path().join("missing.mp4"), &token()).is_err());
}

fn device(fake: &FakeCast, model: Option<&str>) -> Device {
    Device {
        id: "fake-id".into(),
        name: "Fake TV".into(),
        kind: ReceiverKind::Cast,
        model: model.map(str::to_string),
        addrs: vec![LOOP],
        port: fake.addr().port(),
    }
}

fn options() -> SessionOptions {
    SessionOptions {
        bind: Some(LOOP),
        ..SessionOptions::default()
    }
}

#[test]
fn a_whole_send_of_an_mkv_with_a_subtitle_reaches_the_fake_device_intact() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "movie.mkv", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    std::fs::write(
        dir.path().join("movie.srt"),
        "1\n00:00:00,500 --> 00:00:01,500\nHello, there\n",
    )
    .unwrap();
    let fake = FakeCast::start();
    let slot = SessionSlot::new();
    let mut session = CastSession::start(
        &slot,
        &device(&fake, Some("Chromecast")),
        &src,
        0.5,
        &ff,
        &options(),
        &mut |_| {},
    )
    .unwrap();
    assert!(session.was_remuxed());
    assert!(slot.is_busy());

    let log = fake.log();
    let load = log.iter().find_map(|e| match e {
        FakeEvent::Load {
            content_type,
            start,
            subtitle,
            ..
        } => Some((content_type.clone(), *start, *subtitle)),
        _ => None,
    });
    assert_eq!(load, Some(("video/mp4".to_string(), 0.5, true)));
    let fetch = log
        .iter()
        .find_map(|e| match e {
            FakeEvent::Fetch(f) => Some(f.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        (fetch.status, fetch.content_type.as_deref()),
        (206, Some("video/mp4"))
    );
    assert_eq!(
        &fetch.head[4..8],
        b"ftyp",
        "what the device got is the remuxed mp4"
    );
    let sub = log
        .iter()
        .find_map(|e| match e {
            FakeEvent::SubtitleFetch { status, cors, body } => {
                Some((*status, cors.clone(), body.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(sub.0, 200);
    assert_eq!(sub.1.as_deref(), Some("*"));
    assert!(
        sub.2.contains("00:00:00.500 --> 00:00:01.500") && sub.2.contains("Hello, there"),
        "{}",
        sub.2
    );

    // A second send while this one runs is refused at once.
    let second = CastSession::start(
        &slot,
        &device(&fake, None),
        &src,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    );
    assert!(matches!(
        second,
        Err(SessionError::Serve(vuna_cast::ServeError::Busy))
    ));

    // Closing frees the slot and the port, and deletes the copy.
    let addr = session.server().addr();
    session.receiver().pause().unwrap();
    session.close();
    assert!(!slot.is_busy());
    assert!(common::request(addr, "GET", "/c/x/video.mp4", &[]).is_err());
}

#[test]
fn the_next_file_goes_over_the_same_connection_without_a_new_launch() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(a) = clip(&ff, dir.path(), "a.mp4", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let Some(b) = clip(&ff, dir.path(), "b.mp4", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let fake = FakeCast::start();
    let slot = SessionSlot::new();
    let dev = device(&fake, Some("Chromecast"));
    let first = CastSession::start(&slot, &dev, &a, 0.0, &ff, &options(), &mut |_| {}).unwrap();
    let second = CastSession::start_after(
        Some(first),
        &slot,
        &dev,
        &b,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    )
    .unwrap();
    let log = fake.log();
    let count = |f: &dyn Fn(&FakeEvent) -> bool| log.iter().filter(|e| f(e)).count();
    assert_eq!(count(&|e| matches!(e, FakeEvent::Load { .. })), 2);
    assert_eq!(count(&|e| matches!(e, FakeEvent::Connected)), 1, "{log:?}");
    assert_eq!(
        count(&|e| matches!(e, FakeEvent::Launched(_))),
        1,
        "{log:?}"
    );
    assert_eq!(count(&|e| matches!(e, FakeEvent::StopApp)), 0, "{log:?}");
    assert!(slot.is_busy());
    second.close();
    assert!(!slot.is_busy());
}

#[test]
fn the_old_send_lets_go_of_the_slot_when_the_next_one_cannot_use_its_connection() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(a) = clip(&ff, dir.path(), "a.mp4", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let fake = FakeCast::start();
    let slot = SessionSlot::new();
    let first_device = device(&fake, Some("Chromecast"));
    let first =
        CastSession::start(&slot, &first_device, &a, 0.0, &ff, &options(), &mut |_| {}).unwrap();
    // Another device id: the connection is not kept, and the old server must not hold the slot.
    let mut other = first_device.clone();
    other.id = "another-id".into();
    let second = CastSession::start_after(
        Some(first),
        &slot,
        &other,
        &a,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    );
    assert!(second.is_ok(), "{:?}", second.err());
}

#[test]
fn a_refused_hevc_is_reported_as_a_failed_gamble_and_a_refused_h264_as_a_plain_media_error() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(hevc) = clip(
        &ff,
        dir.path(),
        "h.mp4",
        &[
            "-c:v",
            "libx265",
            "-x265-params",
            "log-level=none",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ],
        &[&["-c", "aac"]],
    ) else {
        return;
    };
    let Some(avc) = clip(&ff, dir.path(), "a.mp4", &h264(), &[&["-c", "aac"]]) else {
        return;
    };
    let fake = FakeCast::start_with(Behavior {
        reject_load: true,
        ..Behavior::default()
    });
    let slot = SessionSlot::new();
    let r = CastSession::start(
        &slot,
        &device(&fake, None),
        &hevc,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    );
    assert!(
        matches!(r, Err(SessionError::GambleFailed(_))),
        "{:?}",
        r.err()
    );
    assert!(!slot.is_busy(), "a failed send frees the slot");
    let r = CastSession::start(
        &slot,
        &device(&fake, None),
        &avc,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    );
    assert!(
        matches!(r, Err(SessionError::Cast(ref e)) if e.is_media_problem()),
        "{:?}",
        r.err()
    );
}

#[test]
fn a_file_that_needs_a_reencode_never_connects() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(
        &ff,
        dir.path(),
        "m.mkv",
        &["-c:v", "mpeg4"],
        &[&["-c", "aac"]],
    ) else {
        return;
    };
    let fake = FakeCast::start();
    let slot = SessionSlot::new();
    let r = CastSession::start(
        &slot,
        &device(&fake, None),
        &src,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    );
    assert!(matches!(
        r,
        Err(SessionError::Prepare(PrepareError::NeedsReencode(_)))
    ));
    std::thread::sleep(Duration::from_millis(200));
    assert!(fake.log().is_empty(), "nothing touched the device");
}

fn testdata(name: &str) -> Option<PathBuf> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata")
        .join(name);
    if p.exists() {
        Some(p)
    } else {
        eprintln!("skipped: run `cargo xtask testdata` first ({name})");
        None
    }
}

/// The synthetic videos of `cargo xtask testdata`, when they have been made.
#[test]
fn the_xtask_testdata_files_are_decided_as_expected() {
    let Some(ff) = ffmpeg() else { return };
    let (Some(mkv), Some(mp4)) = (testdata("clip-4k.mkv"), testdata("clip-1080p.mp4")) else {
        return;
    };
    let c = token();
    let direct = prepare::prepare(&ff, &mp4, DeviceTier::Unknown, &c, &mut |_| {}).unwrap();
    assert_eq!(direct.decision.action, Action::Direct);
    let facts = prepare::probe(&ff, &mkv, &c).unwrap();
    assert_eq!(facts.container, Container::Matroska);
    assert!(matches!(
        prepare::decide(&facts, DeviceTier::Unknown).action,
        Action::Remux { .. }
    ));
    if let Some(hevc) = testdata("hevc-10bit.mkv") {
        let f = prepare::probe(&ff, &hevc, &c).unwrap();
        let d = prepare::decide(&f, DeviceTier::Unknown);
        assert!(
            matches!(d.action, Action::Remux { .. }) && d.risks == vec![Risk::Hevc],
            "{d:?}"
        );
        assert!(matches!(
            prepare::decide(&f, DeviceTier::Ultra).action,
            Action::Remux { .. }
        ));
    }
}

#[test]
fn the_xtask_4k_mkv_with_its_srt_goes_through_the_whole_send() {
    let Some(ff) = ffmpeg() else { return };
    let Some(mkv) = testdata("clip-4k.mkv") else {
        return;
    };
    let fake = FakeCast::start();
    let slot = SessionSlot::new();
    let started = std::time::Instant::now();
    let mut s = CastSession::start(
        &slot,
        &device(&fake, None),
        &mkv,
        0.0,
        &ff,
        &options(),
        &mut |_| {},
    )
    .unwrap();
    println!("remux and load took {:?}", started.elapsed());
    assert!(s.was_remuxed());
    let log = fake.log();
    assert!(
        log.iter()
            .any(|e| matches!(e, FakeEvent::Fetch(f) if f.status == 206))
    );
    let has_srt = mkv.with_extension("srt").exists();
    assert_eq!(
        log.iter()
            .any(|e| matches!(e, FakeEvent::SubtitleFetch { status: 200, .. })),
        has_srt
    );
    s.receiver().seek(3.0).unwrap();
}
