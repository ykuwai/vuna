//! A whole DLNA send with `CastSession`: tiny synthetic files made with ffmpeg (skipped with a
//! note when there is none), the fake renderer on this machine, and the real server in
//! between. Nothing here leaves the loopback address.

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use vuna_cast::dlna::{self, DlnaProfile, DlnaTiming, xml};
use vuna_cast::fake::{DmrBehavior, DmrEvent, FakeDmr};
use vuna_cast::{
    CastError, CastSession, Device, PlayState, Receiver, ReceiverKind, SessionError,
    SessionOptions, SessionSlot,
};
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

/// A 2 second 320x240 clip with a sine tone. `codecs` are the ffmpeg output options.
fn clip(ff: &Ffmpeg, dir: &Path, name: &str, codecs: &[&str]) -> Option<PathBuf> {
    let out = dir.join(name);
    let status = Command::new(&ff.ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg("testsrc=duration=2:size=320x240:rate=15")
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
        .args(codecs)
        .arg(&out)
        .status()
        .ok()?;
    if !status.success() {
        eprintln!("skipped: ffmpeg could not make {name}");
        return None;
    }
    Some(out)
}

const H264_AAC: &[&str] = &[
    "-c:v",
    "libx264",
    "-preset",
    "ultrafast",
    "-pix_fmt",
    "yuv420p",
    "-c:a",
    "aac",
];

fn device(fake: &FakeDmr) -> Device {
    let url = dlna::http::HttpUrl::parse(&fake.description_url()).unwrap();
    let info = dlna::describe(&url, Duration::from_secs(3)).unwrap();
    dlna::register(info)
}

fn options(profile: Option<DlnaProfile>) -> SessionOptions {
    SessionOptions {
        bind: Some(LOOP),
        dlna_profile: profile,
        dlna_timing: Some(DlnaTiming {
            poll: Duration::from_millis(40),
            request_timeout: Duration::from_secs(3),
            poll_timeout: Duration::from_secs(2),
            failures_to_disconnect: 3,
            start_grace: Duration::from_millis(800),
            seek_window: Duration::from_secs(10),
        }),
        ..SessionOptions::default()
    }
}

fn wait_playing(s: &mut CastSession) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if s.receiver().status().state == PlayState::Playing {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the renderer never played");
}

fn first_uri(fake: &FakeDmr) -> (String, String) {
    fake.log()
        .into_iter()
        .find_map(|e| match e {
            DmrEvent::SetUri { url, metadata } => Some((url, metadata)),
            _ => None,
        })
        .expect("SetAVTransportURI")
}

#[test]
fn an_mkv_with_a_subtitle_is_copied_into_an_mp4_and_the_renderer_gets_it_and_the_srt() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "movie & friends.mkv", H264_AAC) else {
        return;
    };
    std::fs::write(
        dir.path().join("movie & friends.srt"),
        "1\n00:00:00,500 --> 00:00:01,500\nHello, there\n",
    )
    .unwrap();
    let fake = FakeDmr::start_with(DmrBehavior {
        duration: 2.0,
        ..DmrBehavior::default()
    });
    let dev = device(&fake);
    let slot = SessionSlot::new();
    let mut s =
        CastSession::start(&slot, &dev, &src, 0.0, &ff, &options(None), &mut |_| {}).unwrap();
    assert!(s.was_remuxed(), "an unknown renderer gets an mp4");
    assert!(slot.is_busy());
    wait_playing(&mut s);

    let (url, meta) = first_uri(&fake);
    assert_eq!(url, s.server().video_url());
    assert!(
        url.ends_with("/video.mp4"),
        "the remuxed copy is served as an mp4"
    );
    let didl = xml::parse(&meta).unwrap();
    assert_eq!(didl.find("title").unwrap().text, "movie & friends");
    let ress: Vec<_> = didl.find("item").unwrap().children_named("res").collect();
    assert_eq!(ress.len(), 2);
    assert_eq!(ress[0].attr("resolution"), Some("320x240"));
    assert!(
        ress[0]
            .attr("protocolInfo")
            .unwrap()
            .starts_with("http-get:*:video/mp4:")
    );
    assert!(ress[0].attr("duration").unwrap().starts_with("0:00:0"));
    assert_eq!(ress[1].attr("protocolInfo"), Some("http-get:*:text/srt:*"));
    // The subtitle resource is real.
    let srt = common::request(
        s.server().addr(),
        "GET",
        &common::path_of(&ress[1].text),
        &[],
    )
    .unwrap();
    assert_eq!(srt.status, 200);
    assert!(String::from_utf8_lossy(&srt.body).contains("00:00:00,500 --> 00:00:01,500"));

    let fetch = fake
        .log()
        .into_iter()
        .find_map(|e| match e {
            DmrEvent::Fetch(f) if f.method == "GET" => Some(f),
            _ => None,
        })
        .unwrap();
    assert_eq!(fetch.status, 206);
    assert_eq!(&fetch.head[4..8], b"ftyp");
    assert!(fetch.content_features.unwrap().contains("DLNA.ORG_OP=01"));

    // A second send is refused at once; closing frees the slot and the port.
    let second = CastSession::start(&slot, &dev, &src, 0.0, &ff, &options(None), &mut |_| {});
    assert!(matches!(
        second,
        Err(SessionError::Serve(vuna_cast::ServeError::Busy))
    ));
    let addr = s.server().addr();
    s.receiver().pause().unwrap();
    s.close();
    assert!(!slot.is_busy());
    assert!(common::request(addr, "GET", "/c/x/video.mp4", &[]).is_err());
}

#[test]
fn an_mp4_goes_as_it_is_and_the_profile_name_is_sent_only_when_the_profile_says_so() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "a.mp4", H264_AAC) else {
        return;
    };
    let fake = FakeDmr::start();
    let dev = device(&fake);
    let profile = DlnaProfile {
        send_profile_name: true,
        ..DlnaProfile::default()
    };
    let mut s = CastSession::start(
        &SessionSlot::new(),
        &dev,
        &src,
        0.0,
        &ff,
        &options(Some(profile)),
        &mut |_| {},
    )
    .unwrap();
    assert!(!s.was_remuxed());
    wait_playing(&mut s);
    let (_, meta) = first_uri(&fake);
    assert!(
        meta.contains("DLNA.ORG_PN=AVC_MP4_MP_SD_AAC_MULT5"),
        "{meta}"
    );
    let head = fake
        .log()
        .into_iter()
        .find_map(|e| match e {
            DmrEvent::Fetch(f) if f.method == "HEAD" => Some(f),
            _ => None,
        })
        .unwrap();
    assert!(
        head.content_features
            .unwrap()
            .starts_with("DLNA.ORG_PN=AVC_MP4_MP_SD_AAC_MULT5;")
    );
    s.close();

    let fake = FakeDmr::start();
    let dev = device(&fake);
    let s = CastSession::start(
        &SessionSlot::new(),
        &dev,
        &src,
        0.0,
        &ff,
        &options(None),
        &mut |_| {},
    )
    .unwrap();
    assert!(!first_uri(&fake).1.contains("DLNA.ORG_PN"));
    s.close();
}

#[test]
fn a_renderer_known_to_take_mkv_gets_the_mkv_itself() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "a.mkv", H264_AAC) else {
        return;
    };
    let fake = FakeDmr::start();
    let dev = device(&fake);
    let profile = DlnaProfile {
        mkv_direct: true,
        ..DlnaProfile::default()
    };
    let mut s = CastSession::start(
        &SessionSlot::new(),
        &dev,
        &src,
        0.0,
        &ff,
        &options(Some(profile)),
        &mut |_| {},
    )
    .unwrap();
    assert!(!s.was_remuxed());
    wait_playing(&mut s);
    assert!(first_uri(&fake).0.ends_with("/video.mkv"));
    let get = fake
        .log()
        .into_iter()
        .find_map(|e| match e {
            DmrEvent::Fetch(f) if f.method == "GET" => Some(f),
            _ => None,
        })
        .unwrap();
    assert_eq!(get.content_type.as_deref(), Some("video/x-matroska"));
}

#[test]
fn a_refusal_of_a_guess_is_a_failed_gamble_and_of_a_certain_file_a_plain_media_error() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(avi) = clip(
        &ff,
        dir.path(),
        "old.avi",
        &["-c:v", "mpeg4", "-c:a", "mp2"],
    ) else {
        return;
    };
    let Some(mp4) = clip(&ff, dir.path(), "new.mp4", H264_AAC) else {
        return;
    };
    let fake = FakeDmr::start_with(DmrBehavior {
        reject_set_uri: Some(714),
        ..DmrBehavior::default()
    });
    let dev = device(&fake);
    let slot = SessionSlot::new();
    let r = CastSession::start(&slot, &dev, &avi, 0.0, &ff, &options(None), &mut |_| {});
    assert!(
        matches!(r, Err(SessionError::GambleFailed(_))),
        "{:?}",
        r.err()
    );
    assert!(!slot.is_busy(), "a failed send gives the slot back");
    let r = CastSession::start(&slot, &dev, &mp4, 0.0, &ff, &options(None), &mut |_| {});
    assert!(
        matches!(r, Err(SessionError::Cast(CastError::Media(_)))),
        "{:?}",
        r.err()
    );
}

#[test]
fn what_cannot_be_sent_is_an_error_not_a_hang() {
    let Some(ff) = ffmpeg() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(src) = clip(&ff, dir.path(), "a.mp4", H264_AAC) else {
        return;
    };
    let slot = SessionSlot::new();
    let nobody = Device {
        id: "uuid:never-seen".into(),
        name: "x".into(),
        kind: ReceiverKind::Dlna,
        model: None,
        addrs: vec![LOOP],
        port: 9,
    };
    let r = CastSession::start(&slot, &nobody, &src, 0.0, &ff, &options(None), &mut |_| {});
    assert!(matches!(r, Err(SessionError::Cast(CastError::Connect(_)))));
    let airplay = Device {
        kind: ReceiverKind::AirPlay,
        ..nobody
    };
    let r = CastSession::start(&slot, &airplay, &src, 0.0, &ff, &options(None), &mut |_| {});
    assert!(matches!(r, Err(SessionError::Cast(CastError::Other(_)))));
    // Known, then gone.
    let fake = FakeDmr::start();
    let dev = device(&fake);
    drop(fake);
    let r = CastSession::start(&slot, &dev, &src, 0.0, &ff, &options(None), &mut |_| {});
    assert!(
        matches!(r, Err(SessionError::Cast(CastError::Connect(_)))),
        "{:?}",
        r.err()
    );
    assert!(!slot.is_busy());
}
