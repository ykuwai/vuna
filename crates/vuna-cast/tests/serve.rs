//! The media server over real sockets on loopback.

mod common;

use common::{Reply, path_of, patterned_file, request};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use vuna_cast::subtitle::Subtitle;
use vuna_cast::{MediaServer, ServeConfig, ServeError, SessionSlot};

const LOOP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn start(dir: &std::path::Path, len: usize) -> (MediaServer, Vec<u8>, SessionSlot) {
    let (path, bytes) = patterned_file(dir, "Movie.MP4", len);
    let slot = SessionSlot::new();
    let server = MediaServer::start(&slot, ServeConfig::new(LOOP, path)).unwrap();
    (server, bytes, slot)
}

fn get(server: &MediaServer, headers: &[(&str, &str)]) -> Reply {
    request(server.addr(), "GET", &path_of(&server.video_url()), headers).unwrap()
}

#[test]
fn serves_the_whole_file_with_range_support_announced() {
    let dir = tempfile::tempdir().unwrap();
    let (server, bytes, _slot) = start(dir.path(), 100_000);
    assert!(
        server.video_url().ends_with("/video.mp4"),
        "the extension is kept, lower case"
    );
    let r = get(&server, &[]);
    assert_eq!(r.status, 200);
    assert_eq!(r.body, bytes);
    assert_eq!(r.header("accept-ranges"), Some("bytes"));
    assert_eq!(r.header("content-length"), Some("100000"));
    assert_eq!(r.header("content-type"), Some("video/mp4"));
    assert_eq!(r.header("cache-control"), Some("no-store"));
}

#[test]
fn range_requests_return_exactly_the_bytes_asked() {
    let dir = tempfile::tempdir().unwrap();
    let (server, bytes, _slot) = start(dir.path(), 1_000_000);
    let cases: [(&str, usize, usize); 6] = [
        ("bytes=0-0", 0, 0),
        ("bytes=0-", 0, 999_999),
        ("bytes=123456-654321", 123_456, 654_321),
        ("bytes=999990-", 999_990, 999_999),
        ("bytes=-10", 999_990, 999_999),
        ("bytes=999000-5000000", 999_000, 999_999),
    ];
    for (header, a, b) in cases {
        let r = get(&server, &[("Range", header)]);
        assert_eq!(r.status, 206, "{header}");
        assert_eq!(r.body, bytes[a..=b], "{header}");
        assert_eq!(
            r.header("content-range"),
            Some(format!("bytes {a}-{b}/1000000").as_str()),
            "{header}"
        );
        assert_eq!(
            r.header("content-length"),
            Some((b - a + 1).to_string().as_str()),
            "{header}"
        );
    }
}

#[test]
fn an_impossible_range_is_416_and_a_strange_one_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (server, bytes, _slot) = start(dir.path(), 5000);
    let r = get(&server, &[("Range", "bytes=5000-")]);
    assert_eq!(r.status, 416);
    assert_eq!(r.header("content-range"), Some("bytes */5000"));
    assert!(r.body.is_empty());
    for odd in ["bytes=0-1,5-6", "lines=0-1", "bytes=9-3"] {
        let r = get(&server, &[("Range", odd)]);
        assert_eq!((r.status, r.body.len()), (200, bytes.len()), "{odd}");
    }
}

#[test]
fn head_has_the_headers_and_no_body() {
    let dir = tempfile::tempdir().unwrap();
    let (server, _bytes, _slot) = start(dir.path(), 5000);
    let r = request(server.addr(), "HEAD", &path_of(&server.video_url()), &[]).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-length"), Some("5000"));
    assert!(r.body.is_empty());
    let r = request(
        server.addr(),
        "HEAD",
        &path_of(&server.video_url()),
        &[("Range", "bytes=10-19")],
    )
    .unwrap();
    assert_eq!((r.status, r.header("content-length")), (206, Some("10")));
    assert!(r.body.is_empty());
}

#[test]
fn cors_only_on_a_valid_token() {
    let dir = tempfile::tempdir().unwrap();
    let (server, _bytes, _slot) = start(dir.path(), 5000);
    let good = path_of(&server.video_url());
    let r = get(&server, &[("Origin", "https://www.gstatic.com")]);
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    let expose = r.header("access-control-expose-headers").unwrap();
    assert!(expose.contains("Content-Range") && expose.contains("Accept-Ranges"));
    // The preflight.
    let r = request(
        server.addr(),
        "OPTIONS",
        &good,
        &[
            ("Origin", "https://x"),
            ("Access-Control-Request-Method", "GET"),
            ("Access-Control-Request-Headers", "range"),
        ],
    )
    .unwrap();
    assert_eq!(r.status, 204);
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    assert!(
        r.header("access-control-allow-methods")
            .unwrap()
            .contains("GET")
    );
    assert!(
        r.header("access-control-allow-headers")
            .unwrap()
            .to_ascii_lowercase()
            .contains("range")
    );
    // A wrong token, every method: 404 and no CORS.
    let bad = good.replacen("/c/", "/c/x", 1);
    for method in ["GET", "HEAD", "OPTIONS", "POST", "DELETE"] {
        let r = request(server.addr(), method, &bad, &[("Origin", "https://x")]).unwrap();
        assert_eq!(r.status, 404, "{method}");
        assert!(
            r.header("access-control-allow-origin").is_none(),
            "{method}"
        );
    }
    // A valid token with a method that makes no sense.
    let r = request(server.addr(), "POST", &good, &[]).unwrap();
    assert_eq!(r.status, 405);
}

#[test]
fn nothing_else_is_served_and_there_is_no_listing() {
    let dir = tempfile::tempdir().unwrap();
    let (server, _bytes, _slot) = start(dir.path(), 5000);
    std::fs::write(dir.path().join("secret.txt"), b"secret").unwrap();
    let good = path_of(&server.video_url());
    let token_dir = good.rsplit_once('/').unwrap().0.to_string();
    let attempts = [
        "/".to_string(),
        "/c".to_string(),
        "/c/".to_string(),
        token_dir.clone(),
        format!("{token_dir}/"),
        format!("{token_dir}/secret.txt"),
        format!("{token_dir}/../secret.txt"),
        format!("{token_dir}/%2e%2e/secret.txt"),
        format!("{token_dir}/..%2fsecret.txt"),
        format!("{token_dir}/video.mp4/../secret.txt"),
        format!("{token_dir}/video.mp4/"),
        format!("{token_dir}/sub.vtt"),
        "/secret.txt".to_string(),
        "/c/../secret.txt".to_string(),
        format!("/c/{}", dir.path().join("secret.txt").display()),
    ];
    for path in attempts {
        let r = request(server.addr(), "GET", &path, &[]).unwrap();
        assert_eq!(r.status, 404, "{path}");
        assert!(
            !String::from_utf8_lossy(&r.body).contains("secret"),
            "{path}"
        );
    }
    assert!(server.stats().not_found >= 14);
}

#[test]
fn the_subtitle_is_served_as_webvtt_only_when_there_is_one() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _bytes) = patterned_file(dir.path(), "a.mp4", 1000);
    let slot = SessionSlot::new();
    let mut config = ServeConfig::new(LOOP, path);
    config.subtitle = Some(Subtitle {
        vtt: b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nhi\n".to_vec(),
        language: "en".into(),
    });
    let server = MediaServer::start(&slot, config).unwrap();
    let url = server.subtitle_url().expect("a subtitle url");
    let r = request(
        server.addr(),
        "GET",
        &path_of(&url),
        &[("Origin", "https://x")],
    )
    .unwrap();
    assert_eq!(r.status, 200);
    assert!(r.header("content-type").unwrap().starts_with("text/vtt"));
    assert_eq!(r.header("access-control-allow-origin"), Some("*"));
    assert!(r.body.starts_with(b"WEBVTT"));
    let r = request(
        server.addr(),
        "GET",
        &path_of(&url),
        &[("Range", "bytes=0-5")],
    )
    .unwrap();
    assert_eq!((r.status, r.body.as_slice()), (206, &b"WEBVTT"[..]));
}

#[test]
fn tokens_differ_per_send_and_a_closed_send_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 1000);
    let slot = SessionSlot::new();
    let first = MediaServer::start(&slot, ServeConfig::new(LOOP, path.clone())).unwrap();
    let first_url = first.video_url();
    let first_addr = first.addr();
    first.close();
    assert!(
        request(first_addr, "GET", &path_of(&first_url), &[]).is_err(),
        "the socket is closed"
    );
    let second = MediaServer::start(&slot, ServeConfig::new(LOOP, path)).unwrap();
    assert_ne!(
        second
            .video_url()
            .rsplit_once("/video")
            .unwrap()
            .0
            .rsplit('/')
            .next(),
        first_url
            .rsplit_once("/video")
            .unwrap()
            .0
            .rsplit('/')
            .next()
    );
    // The old token does not work on the new server even on the same port.
    let r = request(second.addr(), "GET", &path_of(&first_url), &[]).unwrap();
    assert_eq!(r.status, 404);
}

#[test]
fn the_token_is_long_and_url_safe() {
    let dir = tempfile::tempdir().unwrap();
    let (server, ..) = start(dir.path(), 10);
    let url = server.video_url();
    let token = url.split('/').nth(4).unwrap();
    assert!(
        token.len() >= 22,
        "128 bits need 22 base64 characters, got {}",
        token.len()
    );
    assert!(
        token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    );
}

#[test]
fn only_one_send_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 10);
    let slot = SessionSlot::new();
    let first = MediaServer::start(&slot, ServeConfig::new(LOOP, path.clone())).unwrap();
    assert!(slot.is_busy());
    assert!(matches!(
        MediaServer::start(&slot, ServeConfig::new(LOOP, path.clone())),
        Err(ServeError::Busy)
    ));
    // Another slot (another test) is independent.
    let other = SessionSlot::new();
    assert!(MediaServer::start(&other, ServeConfig::new(LOOP, path.clone())).is_ok());
    drop(first);
    assert!(!slot.is_busy());
    assert!(MediaServer::start(&slot, ServeConfig::new(LOOP, path)).is_ok());
}

#[test]
fn it_refuses_public_and_wildcard_addresses_and_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 10);
    let slot = SessionSlot::new();
    for ip in ["0.0.0.0", "8.8.8.8", "::"] {
        let r = MediaServer::start(&slot, ServeConfig::new(ip.parse().unwrap(), path.clone()));
        assert!(matches!(r, Err(ServeError::NotPrivate(_))), "{ip}");
        assert!(!slot.is_busy(), "a refusal must not keep the slot ({ip})");
    }
    let missing = MediaServer::start(&slot, ServeConfig::new(LOOP, dir.path().join("nope.mp4")));
    assert!(matches!(missing, Err(ServeError::File(_))));
    let folder = MediaServer::start(&slot, ServeConfig::new(LOOP, dir.path().to_path_buf()));
    assert!(matches!(folder, Err(ServeError::File(_))));
    assert!(!slot.is_busy());
}

#[test]
fn it_listens_on_the_address_it_was_given_and_the_port_is_free_after_close() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 10);
    let slot = SessionSlot::new();
    let server = MediaServer::start(&slot, ServeConfig::new(LOOP, path.clone())).unwrap();
    assert_eq!(server.addr().ip(), LOOP);
    let port = server.addr().port();
    assert!(
        server
            .video_url()
            .starts_with(&format!("http://127.0.0.1:{port}/c/"))
    );
    drop(server);
    // The same port can be bound again, so the listener is really gone.
    let mut config = ServeConfig::new(LOOP, path);
    config.port = port;
    assert!(MediaServer::start(&slot, config).is_ok());
}

#[test]
fn only_the_allowed_peer_gets_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 1000);
    let slot = SessionSlot::new();
    let mut config = ServeConfig::new(LOOP, path.clone());
    config.allowed_peer = Some("10.9.8.7".parse().unwrap());
    let server = MediaServer::start(&slot, config).unwrap();
    // We connect from 127.0.0.1, which is not the allowed peer: closed without an answer.
    assert!(request(server.addr(), "GET", &path_of(&server.video_url()), &[]).is_err());
    assert_eq!(server.stats().requests, 0);
    drop(server);
    let mut config = ServeConfig::new(LOOP, path);
    config.allowed_peer = Some(LOOP);
    let server = MediaServer::start(&slot, config).unwrap();
    assert_eq!(
        request(server.addr(), "GET", &path_of(&server.video_url()), &[])
            .unwrap()
            .status,
        200
    );
}

#[test]
fn the_server_closes_itself_when_the_first_request_never_comes() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 100);
    let slot = SessionSlot::new();
    let mut config = ServeConfig::new(LOOP, path);
    config.first_request_timeout = Some(Duration::from_millis(150));
    let server = MediaServer::start(&slot, config).unwrap();
    let addr = server.addr();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !server.is_closed() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(server.is_closed());
    assert!(server.stats().expired);
    std::thread::sleep(Duration::from_millis(100));
    assert!(request(addr, "GET", "/c/x/video.mp4", &[]).is_err());
}

#[test]
fn a_request_cancels_the_first_request_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = patterned_file(dir.path(), "a.mp4", 100);
    let slot = SessionSlot::new();
    let mut config = ServeConfig::new(LOOP, path);
    config.first_request_timeout = Some(Duration::from_millis(300));
    let server = MediaServer::start(&slot, config).unwrap();
    assert_eq!(get(&server, &[]).status, 200);
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        !server.is_closed(),
        "a paused receiver stops fetching, that is not a reason to close"
    );
    assert!(server.stats().fetched);
}

#[test]
fn the_statistics_count_what_was_sent() {
    let dir = tempfile::tempdir().unwrap();
    let (server, ..) = start(dir.path(), 300_000);
    get(&server, &[("Range", "bytes=0-99999")]);
    get(&server, &[("Range", "bytes=200000-")]);
    get(&server, &[]);
    request(server.addr(), "GET", "/nope", &[]).unwrap();
    let s = server.stats();
    assert_eq!(s.requests, 3);
    assert_eq!(s.range_requests, 2);
    assert_eq!(s.bytes_sent, 100_000 + 100_000 + 300_000);
    assert_eq!(s.not_found, 1);
    assert!(server.last_request().is_some());
}

#[test]
fn concurrent_fetches_all_get_the_right_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (server, bytes, _slot) = start(dir.path(), 2_000_000);
    let addr: SocketAddr = server.addr();
    let path = path_of(&server.video_url());
    let threads: Vec<_> = (0..6)
        .map(|i| {
            let (path, bytes) = (path.clone(), bytes.clone());
            std::thread::spawn(move || {
                let a = i * 300_000;
                let b = a + 250_000;
                let r =
                    request(addr, "GET", &path, &[("Range", &format!("bytes={a}-{b}"))]).unwrap();
                assert_eq!(r.body, bytes[a..=b]);
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn closing_while_a_download_is_running_does_not_hang() {
    let dir = tempfile::tempdir().unwrap();
    let (server, ..) = start(dir.path(), 40_000_000);
    let addr = server.addr();
    let path = path_of(&server.video_url());
    // A client that asks for the file and reads nothing.
    use std::io::Write;
    let mut tcp = std::net::TcpStream::connect(addr).unwrap();
    write!(tcp, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    drop(server);
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "closing took {:?}",
        t.elapsed()
    );
}
