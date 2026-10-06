//! DLNA against the fake renderer: discovery with a unicast `M-SEARCH` to a socket on this
//! machine, description and SOAP over HTTP, a renderer that really fetches the URL it is
//! given, and a whole send. Nothing here touches a network: the search target is always the
//! fake's own loopback address (a multicast address is refused by `SsdpConfig::unicast`).

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::mpsc::Receiver as Channel;
use std::time::{Duration, Instant};
use vuna_cast::dlna::{self, DlnaProfile, DlnaReceiver, DlnaTiming, Search, SsdpConfig, xml};
use vuna_cast::fake::{DmrBehavior, DmrEvent, FakeDmr};
use vuna_cast::{
    CastError, Device, DiscoveryEvent, DiscoveryOptions, DlnaHints, DlnaServe, MediaServer,
    MediaSpec, PlayState, Receiver, ReceiverEvent, ReceiverKind, ServeConfig, SessionSlot,
};

const LOOP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn timing() -> DlnaTiming {
    DlnaTiming {
        poll: Duration::from_millis(40),
        request_timeout: Duration::from_secs(3),
        poll_timeout: Duration::from_secs(2),
        failures_to_disconnect: 3,
        start_grace: Duration::from_millis(600),
        seek_window: Duration::from_secs(10),
    }
}

fn search_config(fake: &FakeDmr) -> SsdpConfig {
    let mut c = SsdpConfig::unicast(fake.ssdp_addr(), Ipv4Addr::LOCALHOST);
    c.round_every = Duration::from_millis(150);
    c.sends_per_round = 1;
    c.lost_after = Duration::from_millis(1200);
    c
}

fn wait_until(limit: Duration, what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for: {what}");
}

fn next_event(rx: &Channel<DiscoveryEvent>) -> DiscoveryEvent {
    rx.recv_timeout(Duration::from_secs(5))
        .expect("a discovery event")
}

struct Rig {
    fake: FakeDmr,
    receiver: DlnaReceiver,
    server: MediaServer,
    file: Vec<u8>,
    _dir: tempfile::TempDir,
}

fn rig(behavior: DmrBehavior, profile: DlnaProfile) -> Rig {
    let fake = FakeDmr::start_with(behavior);
    let url = dlna::http::HttpUrl::parse(&fake.description_url()).unwrap();
    let info = dlna::describe(&url, Duration::from_secs(3)).unwrap();
    let receiver = DlnaReceiver::connect_with(&info, profile, timing()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (path, file) = common::patterned_file(dir.path(), "clip.mp4", 400_000);
    let mut config = ServeConfig::new(LOOP, path);
    config.dlna = Some(DlnaServe::new(None));
    let server = MediaServer::start(&SessionSlot::new(), config).unwrap();
    Rig {
        fake,
        receiver,
        server,
        file,
        _dir: dir,
    }
}

fn spec(rig: &Rig, title: &str) -> MediaSpec {
    MediaSpec {
        url: rig.server.video_url(),
        content_type: "video/mp4".into(),
        title: Some(title.into()),
        subtitle: None,
    }
}

fn set_uri_events(fake: &FakeDmr) -> Vec<(String, String)> {
    fake.log()
        .into_iter()
        .filter_map(|e| match e {
            DmrEvent::SetUri { url, metadata } => Some((url, metadata)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_unicast_search_finds_the_renderer_reads_its_description_and_reports_it_lost() {
    let fake = FakeDmr::start();
    let (tx, rx) = std::sync::mpsc::channel();
    let search = Search::start(search_config(&fake), tx).unwrap();
    let DiscoveryEvent::DeviceFound(device) = next_event(&rx) else {
        panic!("expected a device");
    };
    assert_eq!(device.kind, ReceiverKind::Dlna);
    assert_eq!(device.name, "Fake DMR");
    assert_eq!(device.id, fake.udn());
    assert_eq!(device.model.as_deref(), Some("FakeDmr 1"));
    assert_eq!(device.port, fake.http_addr().port());
    assert_eq!(device.preferred_address(), Some(LOOP));
    let info = dlna::lookup(&device.id).expect("the device is in the table");
    assert_eq!(info.av_transport.control_url.path, "/ctl/avt");
    assert_eq!(
        info.rendering_control.as_ref().unwrap().control_url.path,
        "/ctl/rc"
    );
    assert!(
        fake.log()
            .iter()
            .any(|e| matches!(e, DmrEvent::Search(st) if st.contains("MediaRenderer")))
    );

    // Asking again does not report it again; falling silent does report it lost.
    fake.set_behavior(|b| b.ssdp_silent = true);
    match next_event(&rx) {
        DiscoveryEvent::DeviceLost(id) => assert_eq!(id, fake.udn()),
        DiscoveryEvent::DeviceFound(d) => panic!("reported twice: {d:?}"),
    }
    // And it comes back when it answers again, as a new find.
    fake.set_behavior(|b| b.ssdp_silent = false);
    assert!(matches!(next_event(&rx), DiscoveryEvent::DeviceFound(_)));
    drop(search);
}

#[test]
fn discovery_has_one_door_for_both_kinds_and_stops_when_dropped() {
    let fake = FakeDmr::start();
    let options = DiscoveryOptions {
        cast: false,
        dlna: Some(search_config(&fake)),
    };
    let (discovery, rx) = vuna_cast::Discovery::start_options(options).unwrap();
    assert!(
        matches!(next_event(&rx), DiscoveryEvent::DeviceFound(d) if d.kind == ReceiverKind::Dlna)
    );
    drop(discovery);
    let asked = fake
        .log()
        .iter()
        .filter(|e| matches!(e, DmrEvent::Search(_)))
        .count();
    std::thread::sleep(Duration::from_millis(400));
    let later = fake
        .log()
        .iter()
        .filter(|e| matches!(e, DmrEvent::Search(_)))
        .count();
    assert_eq!(asked, later, "no question after the search was dropped");
    assert!(
        vuna_cast::Discovery::start_options(DiscoveryOptions {
            cast: false,
            dlna: None
        })
        .is_err()
    );
}

#[test]
fn a_silent_network_finds_nothing_and_a_search_that_cannot_bind_is_an_error() {
    let fake = FakeDmr::start();
    fake.set_behavior(|b| b.ssdp_silent = true);
    let (tx, rx) = std::sync::mpsc::channel();
    let _search = Search::start(search_config(&fake), tx).unwrap();
    assert!(rx.recv_timeout(Duration::from_millis(600)).is_err());
    let mut c = search_config(&fake);
    c.interfaces = dlna::Interfaces::Only(vec![]);
    let (tx, _rx) = std::sync::mpsc::channel();
    assert!(Search::start(c, tx).is_err());
}

#[test]
fn load_gives_the_url_with_metadata_and_the_renderer_really_fetches_it_with_ranges() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    let title = "a & <b> 日本語";
    r.receiver.load(&spec(&r, title), 0.0).unwrap();

    let sets = set_uri_events(&r.fake);
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].0, r.server.video_url());
    let didl = xml::parse(&sets[0].1).unwrap();
    assert_eq!(didl.find("title").unwrap().text, title);
    let res = didl.find("res").unwrap();
    assert_eq!(res.text, r.server.video_url());
    let pi = res.attr("protocolInfo").unwrap();
    assert!(
        pi.starts_with("http-get:*:video/mp4:") && pi.contains("DLNA.ORG_OP=01"),
        "{pi}"
    );

    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    let log = r.fake.log();
    let head = log
        .iter()
        .find_map(|e| match e {
            DmrEvent::Fetch(f) if f.method == "HEAD" => Some(f.clone()),
            _ => None,
        })
        .expect("a HEAD");
    assert_eq!(head.status, 200);
    assert_eq!(head.content_length, Some(400_000));
    assert_eq!(head.accept_ranges.as_deref(), Some("bytes"));
    assert!(
        head.content_features
            .as_deref()
            .unwrap()
            .contains("DLNA.ORG_OP=01")
    );
    assert_eq!(head.transfer_mode.as_deref(), Some("Streaming"));
    assert_eq!(head.bytes_read, 0);
    let get = log
        .iter()
        .find_map(|e| match e {
            DmrEvent::Fetch(f) if f.method == "GET" => Some(f.clone()),
            _ => None,
        })
        .expect("a GET");
    assert_eq!(
        (get.status, get.range_sent.as_deref()),
        (206, Some("bytes=0-"))
    );
    assert_eq!(get.content_range.as_deref(), Some("bytes 0-399999/400000"));
    assert_eq!(get.content_type.as_deref(), Some("video/mp4"));
    assert_eq!(get.head, r.file[..16]);
    let events = r.receiver.take_events();
    assert_eq!(events, vec![ReceiverEvent::Loaded]);
    let s = r.receiver.status();
    assert_eq!(s.duration, Some(10.0));
}

#[test]
fn seek_moves_the_renderer_which_asks_for_the_bytes_there() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.seek(5.0).unwrap();
    assert!(r.fake.log().iter().any(|e| matches!(e, DmrEvent::Seek { unit, target } if unit == "REL_TIME" && target == "0:00:05")));
    let fetch = r
        .fake
        .wait_for(Duration::from_secs(5), |e| match e {
            DmrEvent::Fetch(f) if f.range_sent.as_deref() == Some("bytes=200000-") => {
                Some(f.clone())
            }
            _ => None,
        })
        .expect("a fetch at the byte of 5 seconds");
    assert_eq!(fetch.status, 206);
    assert_eq!(
        fetch.content_range.as_deref(),
        Some("bytes 200000-399999/400000")
    );
    assert_eq!(fetch.head, r.file[200_000..200_016]);
    assert!(r.receiver.status().position >= 5.0);
    assert!(r.server.stats().range_requests >= 2);
}

#[test]
fn the_start_position_is_a_seek_sent_once_the_renderer_plays() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    r.receiver.load(&spec(&r, "t"), 4.0).unwrap();
    // Not before the renderer plays: the fake refuses a seek in any other state.
    r.fake
        .wait_for(Duration::from_secs(5), |e| match e {
            DmrEvent::Seek { unit, target } => Some((unit.clone(), target.clone())),
            _ => None,
        })
        .map(|(u, t)| assert_eq!((u.as_str(), t.as_str()), ("REL_TIME", "0:00:04")))
        .expect("the start seek");
    assert!(
        !r.fake
            .log()
            .iter()
            .any(|e| matches!(e, DmrEvent::Fault { action, .. } if action == "Seek"))
    );
    assert!(r.fake.position() >= 4.0);
}

#[test]
fn pause_play_stop_and_the_state_that_follows() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.pause().unwrap();
    assert_eq!(r.receiver.status().state, PlayState::Paused);
    wait_until(Duration::from_secs(3), "the fake paused", || {
        r.fake.transport_state() == "PAUSED_PLAYBACK"
    });
    let frozen = r.receiver.status().position;
    std::thread::sleep(Duration::from_millis(200));
    assert!((r.receiver.status().position - frozen).abs() < 0.2);
    r.receiver.play().unwrap();
    wait_until(Duration::from_secs(3), "playing again", || {
        r.fake.transport_state() == "PLAYING"
    });
    r.receiver.take_events();
    r.receiver.stop().unwrap();
    assert_eq!(r.receiver.status().state, PlayState::Idle);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.fake.transport_state(), "STOPPED");
    // A stop that vuna asked for is not "stopped from outside" and not "finished".
    assert_eq!(r.receiver.take_events(), vec![]);
    assert_eq!(r.receiver.status().state, PlayState::Idle);
}

#[test]
fn volume_and_mute_use_the_zero_to_one_hundred_scale() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    // The device's own volume is read when connecting.
    assert!((r.receiver.status().volume - 0.30).abs() < 1e-6);
    r.receiver.set_volume(0.55).unwrap();
    assert_eq!(r.fake.volume(), 55);
    r.receiver.set_volume(7.0).unwrap();
    assert_eq!(r.fake.volume(), 100);
    r.receiver.set_mute(true).unwrap();
    assert!(r.fake.muted());
    assert!(r.receiver.status().muted);
    r.receiver.set_mute(false).unwrap();
    assert!(!r.fake.muted());
}

#[test]
fn a_device_that_advertises_service_version_two_is_spoken_to_in_version_two_and_chunked() {
    let behavior = DmrBehavior {
        service_version: 2,
        chunked: true,
        ..DmrBehavior::default()
    };
    let mut r = rig(behavior, DlnaProfile::default());
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.set_volume(0.2).unwrap();
    assert_eq!(r.fake.volume(), 20);
    assert!(
        !r.fake
            .log()
            .iter()
            .any(|e| matches!(e, DmrEvent::Fault { .. })),
        "{:?}",
        r.fake.log()
    );
}

#[test]
fn a_upnp_error_for_the_media_is_a_media_problem_and_other_faults_are_not() {
    let mut r = rig(
        DmrBehavior {
            reject_set_uri: Some(714),
            ..DmrBehavior::default()
        },
        DlnaProfile::default(),
    );
    let e = r.receiver.load(&spec(&r, "t"), 0.0).unwrap_err();
    assert!(e.is_media_problem(), "{e:?}");
    // The metadata was not blamed: no retry for a media error.
    assert_eq!(
        r.fake
            .log()
            .iter()
            .filter(
                |e| matches!(e, DmrEvent::Fault { action, .. } if action == "SetAVTransportURI")
            )
            .count(),
        1
    );
    r.fake.set_behavior(|b| b.reject_set_uri = Some(501));
    let e = r.receiver.load(&spec(&r, "t"), 0.0).unwrap_err();
    assert!(matches!(e, CastError::Protocol(_)), "{e:?}");
}

#[test]
fn a_renderer_that_cannot_read_the_metadata_gets_the_url_alone() {
    let mut r = rig(
        DmrBehavior {
            reject_metadata_once: true,
            ..DmrBehavior::default()
        },
        DlnaProfile::default(),
    );
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    let sets = set_uri_events(&r.fake);
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].1, "");
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
}

#[test]
fn a_renderer_without_rel_time_seek_is_asked_in_abs_time() {
    let mut r = rig(
        DmrBehavior {
            no_rel_time_seek: true,
            ..DmrBehavior::default()
        },
        DlnaProfile::default(),
    );
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.seek(3.0).unwrap();
    assert!(
        r.fake
            .log()
            .iter()
            .any(|e| matches!(e, DmrEvent::Seek { unit, .. } if unit == "ABS_TIME"))
    );
}

#[test]
fn the_end_of_the_media_is_finished_and_the_remote_s_stop_is_stopped() {
    let mut r = rig(
        DmrBehavior {
            duration: 4.0,
            ..DmrBehavior::default()
        },
        DlnaProfile::default(),
    );
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.take_events();
    r.fake.jump_near_end(0.6);
    wait_until(Duration::from_secs(5), "ended", || {
        r.receiver.status().state == PlayState::Ended
    });
    assert_eq!(r.receiver.take_events(), vec![ReceiverEvent::Finished]);
    assert_eq!(r.receiver.status().position, 4.0);

    // The same media again, and this time somebody presses stop on the TV remote halfway.
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.take_events();
    r.fake.stop_from_outside();
    wait_until(Duration::from_secs(5), "idle", || {
        r.receiver.status().state == PlayState::Idle
    });
    assert_eq!(r.receiver.take_events(), vec![ReceiverEvent::Stopped]);
}

#[test]
fn a_renderer_that_never_starts_or_errors_out_has_failed_on_the_media() {
    let mut r = rig(
        DmrBehavior {
            never_start: true,
            ..DmrBehavior::default()
        },
        DlnaProfile::default(),
    );
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "failed", || {
        r.receiver.status().state == PlayState::Failed
    });
    let events = r.receiver.take_events();
    assert!(
        matches!(&events[..], [ReceiverEvent::Failed(e)] if e.is_media_problem()),
        "{events:?}"
    );

    let mut r = rig(
        DmrBehavior {
            error_after_play: true,
            ..DmrBehavior::default()
        },
        DlnaProfile::default(),
    );
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "failed", || {
        r.receiver.status().state == PlayState::Failed
    });
}

#[test]
fn a_device_that_goes_away_is_disconnected_and_can_be_rejoined() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    r.receiver.take_events();
    r.fake.go_offline();
    wait_until(Duration::from_secs(8), "disconnected", || {
        r.receiver.status().state == PlayState::Disconnected
    });
    assert_eq!(r.receiver.take_events(), vec![ReceiverEvent::Disconnected]);
    assert!(r.receiver.reconnect().is_err());
    r.fake.go_online();
    r.receiver.reconnect().unwrap();
    assert_eq!(r.receiver.take_events(), vec![ReceiverEvent::Reconnected]);
    wait_until(Duration::from_secs(5), "playing again", || {
        r.receiver.status().state == PlayState::Playing
    });
}

#[test]
fn connecting_to_a_dead_address_is_a_connect_error() {
    let fake = FakeDmr::start();
    let url = dlna::http::HttpUrl::parse(&fake.description_url()).unwrap();
    let info = dlna::describe(&url, Duration::from_secs(3)).unwrap();
    drop(fake);
    let e = DlnaReceiver::connect_with(&info, DlnaProfile::default(), timing());
    assert!(matches!(e, Err(CastError::Connect(_))));
}

#[test]
fn the_server_adds_the_dlna_headers_only_for_a_dlna_send_and_only_on_a_valid_token() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = common::patterned_file(dir.path(), "v.mp4", 1000);
    let sub = vuna_cast::subtitle::Subtitle {
        vtt: b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello\n".to_vec(),
        language: "en".into(),
    };
    let mut config = ServeConfig::new(LOOP, path.clone());
    config.subtitle = Some(sub.clone());
    let mut dlna_serve = DlnaServe::new(Some("AVC_MP4_HP_HD_AAC"));
    dlna_serve.caption_header = true;
    config.dlna = Some(dlna_serve);
    let server = MediaServer::start(&SessionSlot::new(), config).unwrap();
    let url = server.video_url();
    let p = common::path_of(&url);

    let head = common::request(
        server.addr(),
        "HEAD",
        &p,
        &[("getcontentFeatures.dlna.org", "1")],
    )
    .unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(head.header("content-length"), Some("1000"));
    assert_eq!(head.header("accept-ranges"), Some("bytes"));
    assert_eq!(head.header("content-type"), Some("video/mp4"));
    assert_eq!(head.header("transfermode.dlna.org"), Some("Streaming"));
    let features = head.header("contentfeatures.dlna.org").unwrap();
    assert!(
        features.starts_with(
            "DLNA.ORG_PN=AVC_MP4_HP_HD_AAC;DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000"
        ),
        "{features}"
    );
    assert!(head.body.is_empty());
    let srt_url = server.subtitle_srt_url().unwrap();
    assert_eq!(head.header("captioninfo.sec"), Some(srt_url.as_str()));

    let get = common::request(
        server.addr(),
        "GET",
        &p,
        &[
            ("Range", "bytes=10-19"),
            ("transferMode.dlna.org", "Interactive"),
        ],
    )
    .unwrap();
    assert_eq!(get.status, 206);
    assert_eq!(get.header("transfermode.dlna.org"), Some("Interactive"));
    assert!(get.header("contentfeatures.dlna.org").is_some());
    assert_eq!(get.body.len(), 10);
    // Something nonsensical is not echoed.
    let odd = common::request(
        server.addr(),
        "GET",
        &p,
        &[("transferMode.dlna.org", "Fast")],
    )
    .unwrap();
    assert_eq!(odd.header("transfermode.dlna.org"), Some("Streaming"));

    // The SubRip copy.
    let sp = common::path_of(&srt_url);
    let srt = common::request(server.addr(), "GET", &sp, &[]).unwrap();
    assert_eq!(srt.status, 200);
    assert!(
        srt.header("content-type")
            .unwrap()
            .starts_with("application/x-subrip")
    );
    assert_eq!(
        String::from_utf8_lossy(&srt.body),
        "1\n00:00:01,000 --> 00:00:02,000\nHello\n\n"
    );
    assert!(srt.header("contentfeatures.dlna.org").is_none());
    // A wrong token gets nothing at all, no DLNA header either.
    let wrong = sp.replacen("/c/", "/c/x", 1);
    let r = common::request(server.addr(), "GET", &wrong, &[]).unwrap();
    assert_eq!(r.status, 404);
    assert!(
        r.header("transfermode.dlna.org").is_none()
            && r.header("access-control-allow-origin").is_none()
    );
    drop(server);

    // A send that is not for DLNA has no such headers and no SubRip.
    let mut plain = ServeConfig::new(LOOP, path);
    plain.subtitle = Some(sub);
    let server = MediaServer::start(&SessionSlot::new(), plain).unwrap();
    let r = common::request(
        server.addr(),
        "HEAD",
        &common::path_of(&server.video_url()),
        &[],
    )
    .unwrap();
    assert!(
        r.header("contentfeatures.dlna.org").is_none()
            && r.header("transfermode.dlna.org").is_none()
    );
    assert!(server.subtitle_srt_url().is_none());
}

#[test]
fn the_profile_name_goes_into_the_metadata_only_when_the_profile_asks_for_it() {
    for (send, expect) in [(false, false), (true, true)] {
        let profile = DlnaProfile {
            send_profile_name: send,
            ..DlnaProfile::default()
        };
        let mut r = rig(DmrBehavior::default(), profile);
        r.receiver.set_hints(DlnaHints {
            profile_name: Some("AVC_MP4_HP_HD_AAC".into()),
            subtitle_srt_url: Some("http://127.0.0.1:1/c/t/sub.srt".into()),
            duration: Some(10.0),
            size: Some(400_000),
            resolution: Some((1920, 1080)),
        });
        r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
        let meta = &set_uri_events(&r.fake)[0].1;
        assert_eq!(meta.contains("DLNA.ORG_PN=AVC_MP4_HP_HD_AAC"), expect);
        let didl = xml::parse(meta).unwrap();
        let resources: Vec<_> = didl.find("item").unwrap().children_named("res").collect();
        assert_eq!(resources.len(), 2);
        assert_eq!(resources[0].attr("resolution"), Some("1920x1080"));
        assert_eq!(
            resources[1].attr("protocolInfo"),
            Some("http-get:*:text/srt:*")
        );
    }
}

#[test]
fn a_device_not_in_the_table_cannot_be_sent_to() {
    let device = Device {
        id: "uuid:nobody".into(),
        name: "x".into(),
        kind: ReceiverKind::Dlna,
        model: None,
        addrs: vec![LOOP],
        port: 9,
    };
    assert!(dlna::lookup(&device.id).is_none());
}

#[test]
fn loading_the_next_media_while_one_plays_makes_no_stopped_or_finished_event() {
    let mut r = rig(DmrBehavior::default(), DlnaProfile::default());
    for round in 0..12 {
        r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
        wait_until(Duration::from_secs(5), "playing", || {
            r.receiver.status().state == PlayState::Playing
        });
        // Long enough for several polls to see the state after the old media was stopped.
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            r.receiver.take_events(),
            vec![ReceiverEvent::Loaded],
            "round {round}"
        );
    }
    // The same when the old media is one second from its end.
    r.fake.jump_near_end(1.0);
    r.receiver.load(&spec(&r, "t"), 0.0).unwrap();
    wait_until(Duration::from_secs(5), "playing", || {
        r.receiver.status().state == PlayState::Playing
    });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(r.receiver.take_events(), vec![ReceiverEvent::Loaded]);
}
