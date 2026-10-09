//! The Cast sender against the fake device: TLS, protobuf frames, the message flow, and a real
//! HTTP fetch by the fake of what the sender serves.

mod common;

use common::patterned_file;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vuna_cast::cast::Timing;
use vuna_cast::fake::{Behavior, FakeCast, FakeEvent};
use vuna_cast::subtitle::Subtitle;
use vuna_cast::{
    CastError, CastReceiver, MediaServer, MediaSpec, PlayState, Receiver, ReceiverEvent,
    ServeConfig, SessionSlot, SubtitleSpec,
};

const LOOP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const FILE_LEN: usize = 400_000;

struct Rig {
    fake: FakeCast,
    server: MediaServer,
    bytes: Vec<u8>,
    _dir: tempfile::TempDir,
    _slot: SessionSlot,
}

fn rig(subtitle: bool, behavior: Behavior) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (path, bytes): (PathBuf, Vec<u8>) = patterned_file(dir.path(), "clip.mp4", FILE_LEN);
    let slot = SessionSlot::new();
    let mut config = ServeConfig::new(LOOP, path);
    if subtitle {
        config.subtitle = Some(Subtitle {
            vtt: "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nこんにちは\n"
                .as_bytes()
                .to_vec(),
            language: "ja".into(),
        });
    }
    let server = MediaServer::start(&slot, config).unwrap();
    Rig {
        fake: FakeCast::start_with(behavior),
        server,
        bytes,
        _dir: dir,
        _slot: slot,
    }
}

fn fast() -> Timing {
    Timing {
        connect_timeout: Duration::from_secs(5),
        ping_interval: Duration::from_millis(300),
        dead_after: Duration::from_millis(1500),
        request_timeout: Duration::from_secs(3),
    }
}

fn connect(rig: &Rig) -> CastReceiver {
    CastReceiver::connect_with("fake-id", "Fake TV", rig.fake.addr(), fast()).unwrap()
}

fn spec(rig: &Rig, subtitle: bool) -> MediaSpec {
    MediaSpec {
        url: rig.server.video_url(),
        content_type: "video/mp4".into(),
        title: Some("clip".into()),
        subtitle: subtitle.then(|| SubtitleSpec {
            url: rig.server.subtitle_url().unwrap(),
            language: "ja".into(),
            name: "Japanese".into(),
        }),
    }
}

fn wait_state(r: &CastReceiver, want: PlayState) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if r.status().state == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn wait_event(r: &mut CastReceiver, want: &ReceiverEvent) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if r.take_events().contains(want) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn count(rig: &Rig, f: impl Fn(&FakeEvent) -> bool) -> usize {
    rig.fake.log().iter().filter(|e| f(e)).count()
}

#[test]
fn connecting_launches_the_default_media_receiver_over_tls_with_valid_frames() {
    let rig = rig(false, Behavior::default());
    let r = connect(&rig);
    let log = rig.fake.log();
    assert!(log.contains(&FakeEvent::Connected));
    assert!(log.contains(&FakeEvent::VirtualConnect("receiver-0".into())));
    assert!(log.contains(&FakeEvent::Launched("CC1AD845".into())));
    assert!(
        log.contains(&FakeEvent::VirtualConnect("transport-1".into())),
        "joins the app's transport"
    );
    assert!(
        !log.iter().any(|e| matches!(e, FakeEvent::BadFrame(_))),
        "{log:?}"
    );
    assert_eq!(r.status().state, PlayState::Idle);
    assert_eq!(r.id(), "fake-id");
    assert_eq!(r.kind(), vuna_cast::ReceiverKind::Cast);
}

#[test]
fn the_sender_answers_the_devices_ping() {
    let rig = rig(false, Behavior::default());
    let _r = connect(&rig);
    assert!(
        rig.fake
            .wait_for(Duration::from_secs(5), |e| (*e == FakeEvent::Pong)
                .then_some(()))
            .is_some()
    );
}

#[test]
fn load_makes_the_device_fetch_the_file_with_ranges_and_the_track_with_cors() {
    let rig = rig(true, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, true), 3.0).unwrap();
    let log = rig.fake.log();
    let load = log
        .iter()
        .find_map(|e| match e {
            FakeEvent::Load {
                content_type,
                start,
                subtitle,
                ..
            } => Some((content_type.clone(), *start, *subtitle)),
            _ => None,
        })
        .expect("a LOAD");
    assert_eq!(load, ("video/mp4".to_string(), 3.0, true));
    let fetch = log
        .iter()
        .find_map(|e| match e {
            FakeEvent::Fetch(f) => Some(f.clone()),
            _ => None,
        })
        .expect("the device fetched the media");
    assert_eq!(fetch.range_sent, "bytes=0-");
    assert_eq!(fetch.status, 206);
    assert_eq!(
        fetch.content_range.as_deref(),
        Some(format!("bytes 0-{}/{FILE_LEN}", FILE_LEN - 1).as_str())
    );
    assert_eq!(fetch.content_type.as_deref(), Some("video/mp4"));
    assert_eq!(fetch.head, rig.bytes[..fetch.head.len()]);
    let sub = log
        .iter()
        .find_map(|e| match e {
            FakeEvent::SubtitleFetch { status, cors, body } => {
                Some((*status, cors.clone(), body.clone()))
            }
            _ => None,
        })
        .expect("the device fetched the track");
    assert_eq!(sub.0, 200);
    assert_eq!(sub.1.as_deref(), Some("*"), "the track needs CORS");
    assert!(sub.2.starts_with("WEBVTT") && sub.2.contains("こんにちは"));
    assert!(wait_state(&r, PlayState::Playing));
    assert!(r.take_events().contains(&ReceiverEvent::Loaded));
    let s = r.status();
    assert_eq!(s.duration, Some(10.0));
    assert!(s.position >= 3.0 && s.position < 5.0, "{}", s.position);
    assert!(rig.server.stats().range_requests >= 1);
}

#[test]
fn position_moves_while_playing_and_stops_when_paused() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    let a = r.status().position;
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.status().position > a + 0.2);
    r.pause().unwrap();
    assert!(wait_state(&r, PlayState::Paused));
    let p = r.status().position;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.status().position, p, "paused: the bar does not move");
    r.play().unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    assert!(
        rig.fake.log().contains(&FakeEvent::Pause) && rig.fake.log().contains(&FakeEvent::Play)
    );
}

#[test]
fn seek_moves_the_position_and_the_device_fetches_the_new_byte_range() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    r.pause().unwrap();
    r.seek(5.0).unwrap();
    let st = r.status();
    assert!((st.position - 5.0).abs() < 0.5, "{}", st.position);
    let seek = rig.fake.wait_for(Duration::from_secs(3), |e| match e {
        FakeEvent::Seek(t) => Some(*t),
        _ => None,
    });
    assert_eq!(seek, Some(5.0));
    let fetches: Vec<_> = rig
        .fake
        .log()
        .into_iter()
        .filter_map(|e| match e {
            FakeEvent::Fetch(f) => Some(f),
            _ => None,
        })
        .collect();
    let seek_fetch = fetches.last().unwrap();
    let offset = FILE_LEN / 2;
    assert_eq!(seek_fetch.range_sent, format!("bytes={offset}-"));
    assert_eq!(seek_fetch.status, 206);
    assert_eq!(
        seek_fetch.content_range.as_deref(),
        Some(format!("bytes {offset}-{}/{FILE_LEN}", FILE_LEN - 1).as_str())
    );
    assert_eq!(
        seek_fetch.head,
        rig.bytes[offset..offset + seek_fetch.head.len()],
        "the bytes are the right ones"
    );
}

#[test]
fn volume_and_mute_go_to_the_receiver_not_the_media() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.set_volume(0.25).unwrap();
    r.set_mute(true).unwrap();
    let s = r.status();
    assert_eq!((s.volume, s.muted), (0.25, true));
    // Neither call waits for the device, so what it received is waited for here.
    let seen = |want: FakeEvent| {
        rig.fake
            .wait_for(Duration::from_secs(3), |e| (*e == want).then_some(()))
            .is_some()
    };
    assert!(seen(FakeEvent::Volume(0.25)));
    assert!(seen(FakeEvent::Muted(true)));
    r.set_volume(7.0).unwrap();
    assert_eq!(r.status().volume, 1.0, "clamped");
}

#[test]
fn media_commands_before_a_load_say_nothing_is_loaded() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    assert_eq!(r.pause(), Err(CastError::NotLoaded));
    assert_eq!(r.seek(1.0), Err(CastError::NotLoaded));
}

#[test]
fn the_end_of_the_media_is_an_event_once() {
    let rig = rig(
        false,
        Behavior {
            duration: 0.6,
            ..Behavior::default()
        },
    );
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Ended));
    let events = r.take_events();
    assert_eq!(
        events
            .iter()
            .filter(|e| **e == ReceiverEvent::Finished)
            .count(),
        1,
        "{events:?}"
    );
    std::thread::sleep(Duration::from_millis(1300));
    assert!(
        !r.take_events().contains(&ReceiverEvent::Finished),
        "reported once"
    );
}

#[test]
fn a_refused_load_is_a_media_error_the_ui_can_act_on() {
    let rig = rig(
        false,
        Behavior {
            reject_load: true,
            ..Behavior::default()
        },
    );
    let mut r = connect(&rig);
    let err = r.load(&spec(&rig, false), 0.0).unwrap_err();
    assert!(err.is_media_problem(), "{err:?}");
    assert_eq!(r.status().state, PlayState::Idle);
    assert!(
        !r.take_events()
            .iter()
            .any(|e| matches!(e, ReceiverEvent::Failed(_))),
        "not reported twice"
    );
    // The device is still usable.
    rig.fake.set_behavior(|b| b.reject_load = false);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Playing));
}

#[test]
fn a_device_that_gives_up_after_the_load_is_a_failed_event() {
    let rig = rig(
        false,
        Behavior {
            fail_after_load: true,
            ..Behavior::default()
        },
    );
    let mut r = connect(&rig);
    let res = r.load(&spec(&rig, false), 0.0);
    let events = r.take_events();
    assert!(
        matches!(res, Err(ref e) if e.is_media_problem())
            || events
                .iter()
                .any(|e| matches!(e, ReceiverEvent::Failed(CastError::Media(_)))),
        "{res:?} {events:?}"
    );
    assert_eq!(r.status().state, PlayState::Failed);
}

#[test]
fn a_dead_url_makes_the_device_fail() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    let mut bad = spec(&rig, false);
    bad.url = bad.url.replacen("/c/", "/c/wrong", 1);
    let res = r.load(&bad, 0.0);
    assert!(res.is_err() || r.status().state == PlayState::Failed);
    assert_eq!(rig.server.stats().not_found, 1);
}

#[test]
fn a_dropped_connection_is_noticed_and_the_next_command_rejoins_without_a_new_launch_or_load() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    let loads = count(&rig, |e| matches!(e, FakeEvent::Load { .. }));
    let launches = count(&rig, |e| matches!(e, FakeEvent::Launched(_)));

    rig.fake.drop_connection();
    assert!(wait_event(&mut r, &ReceiverEvent::Disconnected));
    assert_eq!(r.status().state, PlayState::Disconnected);
    assert!(
        rig.fake.app_running(),
        "the session outlives the connection"
    );

    // A command on the dead connection rejoins on its own.
    r.pause().unwrap();
    assert!(wait_state(&r, PlayState::Paused));
    assert!(r.take_events().contains(&ReceiverEvent::Reconnected));
    assert_eq!(
        count(&rig, |e| matches!(e, FakeEvent::Load { .. })),
        loads,
        "no second LOAD"
    );
    assert_eq!(
        count(&rig, |e| matches!(e, FakeEvent::Launched(_))),
        launches,
        "no second LAUNCH"
    );
    assert!(
        rig.fake
            .log()
            .iter()
            .filter(|e| **e == FakeEvent::Connected)
            .count()
            >= 2
    );
    assert!(
        r.status().duration.is_some(),
        "the running media was found again"
    );
}

#[test]
fn reconnect_can_be_asked_for_explicitly() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    rig.fake.drop_connection();
    assert!(wait_event(&mut r, &ReceiverEvent::Disconnected));
    r.reconnect().unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    r.seek(2.0).unwrap();
}

#[test]
fn a_device_that_vanishes_without_closing_is_declared_gone_by_the_heartbeat() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    rig.fake.set_behavior(|b| b.mute = true);
    assert!(
        wait_event(&mut r, &ReceiverEvent::Disconnected),
        "no message for dead_after"
    );
    assert_eq!(r.status().state, PlayState::Disconnected);
}

#[test]
fn a_request_to_a_silent_device_times_out_instead_of_hanging() {
    let rig = rig(false, Behavior::default());
    let timing = Timing {
        request_timeout: Duration::from_millis(400),
        dead_after: Duration::from_secs(30),
        ..fast()
    };
    let mut r = CastReceiver::connect_with("id", "n", rig.fake.addr(), timing).unwrap();
    r.load(&spec(&rig, false), 0.0).unwrap();
    rig.fake.set_behavior(|b| b.mute = true);
    let t = Instant::now();
    assert_eq!(r.pause(), Err(CastError::Timeout));
    assert!(t.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_stopped_app_from_outside_is_an_event() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r, PlayState::Playing));
    rig.fake.stop_app_from_outside();
    // The sender learns it from its next status poll or from the receiver status.
    let mut r2 = r;
    r2.set_mute(false).ok();
    assert!(
        wait_event(&mut r2, &ReceiverEvent::Stopped),
        "{:?}",
        r2.status()
    );
    assert_eq!(r2.status().state, PlayState::Idle);
    // A new load starts the app again.
    r2.load(&spec(&rig, false), 0.0).unwrap();
    assert!(wait_state(&r2, PlayState::Playing));
}

#[test]
fn stop_closes_the_app_and_close_leaves_it_running() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    r.stop().unwrap();
    assert_eq!(r.status().state, PlayState::Idle);
    // Stop does not wait for the device's answers: what it did is waited for here.
    for want in [FakeEvent::StopMedia, FakeEvent::StopApp] {
        assert!(
            rig.fake
                .wait_for(Duration::from_secs(3), |e| (*e == want).then_some(()))
                .is_some(),
            "{want:?}"
        );
    }
    assert!(!rig.fake.app_running());

    let mut r = connect(&rig);
    r.load(&spec(&rig, false), 0.0).unwrap();
    r.close();
    assert!(
        rig.fake
            .wait_for(Duration::from_secs(3), |e| (*e == FakeEvent::Closed)
                .then_some(()))
            .is_some()
    );
    assert!(
        rig.fake.app_running(),
        "closing the connection does not stop the TV"
    );
    assert_eq!(
        r.pause(),
        Err(CastError::Disconnected),
        "no rejoining after close"
    );
}

#[test]
fn the_first_pings_after_connect_keep_the_connection_alive_for_long_enough() {
    let rig = rig(false, Behavior::default());
    let mut r = connect(&rig);
    // Longer than dead_after (1.5 s): only the heartbeat keeps it up.
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!r.take_events().contains(&ReceiverEvent::Disconnected));
    r.set_volume(0.5).unwrap();
}

#[test]
fn connecting_to_nothing_is_a_clear_error() {
    // A port nobody listens on (a listener that was just closed).
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let err =
        CastReceiver::connect_with("id", "n", ([127, 0, 0, 1], port).into(), fast()).unwrap_err();
    assert!(matches!(err, CastError::Connect(_)), "{err:?}");
}
