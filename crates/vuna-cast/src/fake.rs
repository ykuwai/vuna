//! A pretend Cast device for tests, on 127.0.0.1. Behind the `fake` feature.
//!
//! It is stricter than the code it tests where that matters: it speaks TLS with a self-signed
//! certificate, it refuses a frame that lacks the required protobuf fields, and when it gets a
//! `LOAD` it really fetches the URL over HTTP the way a Chromecast does (`Range: bytes=0-`,
//! then a `Range` for the byte that a `SEEK` lands on, and the subtitle track with an `Origin`
//! header that has to be answered with CORS). Everything it did is in [`FakeCast::log`].
//!
//! The session lives in the device, not in the connection, so a test can drop the connection
//! ([`FakeCast::drop_connection`]) and let the sender rejoin.

mod dmr;

pub use dmr::{DmrBehavior, DmrEvent, DmrFetch, FakeDmr};

use crate::cast::conn::{
    NS_CONNECTION, NS_HEARTBEAT, NS_MEDIA, NS_RECEIVER, RECEIVER_ID, provider,
};
use crate::cast::proto::{CastMessage, FrameReader, frame};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What the fake saw and did.
#[derive(Clone, Debug, PartialEq)]
pub enum FakeEvent {
    Connected,
    /// A frame that lacked a required field or was not a CastMessage.
    BadFrame(String),
    /// `CONNECT` on the virtual connection to this destination.
    VirtualConnect(String),
    /// The sender answered our `PING`.
    Pong,
    Launched(String),
    LaunchRefused(String),
    Load {
        content_type: String,
        start: f64,
        subtitle: bool,
        /// The URL as sent. Tests that print it must not (it holds a token).
        url: String,
    },
    /// An HTTP fetch of the media made because of a `LOAD` or `SEEK`.
    Fetch(Fetch),
    /// The track URL fetched with an `Origin` header.
    SubtitleFetch {
        status: u16,
        cors: Option<String>,
        body: String,
    },
    Play,
    Pause,
    Seek(f64),
    Volume(f64),
    Muted(bool),
    StopMedia,
    StopApp,
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fetch {
    pub range_sent: String,
    pub status: u16,
    pub content_range: Option<String>,
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    /// `Access-Control-Allow-Origin` of the answer.
    pub cors: Option<String>,
    pub bytes_read: usize,
    /// The first bytes, to compare with the file.
    pub head: Vec<u8>,
}

/// What the fake does, changed by a test while it runs.
#[derive(Clone, Debug)]
pub struct Behavior {
    /// Answer `LOAD` with `LOAD_FAILED` instead of playing.
    pub reject_load: bool,
    /// Accept the `LOAD` but stop with `idleReason ERROR` when the fetch fails or this is set,
    /// as a device that cannot decode the stream does.
    pub fail_after_load: bool,
    /// Say nothing at all: no reply, no `PONG`.
    pub mute: bool,
    /// The length of the media in seconds; the device learns it from the file in real life.
    pub duration: f64,
    /// Bytes of the body read per fetch before the connection is dropped, like a player that
    /// reads ahead a little.
    pub read_limit: usize,
}

impl Default for Behavior {
    fn default() -> Behavior {
        Behavior {
            reject_load: false,
            fail_after_load: false,
            mute: false,
            duration: 10.0,
            read_limit: 64 * 1024,
        }
    }
}

#[derive(Debug)]
struct Media {
    session_id: i64,
    url: String,
    content_type: String,
    player: &'static str,
    idle_reason: Option<&'static str>,
    position: f64,
    position_at: Instant,
    file_len: Option<u64>,
}

impl Media {
    fn current(&self) -> f64 {
        if self.player == "PLAYING" {
            self.position + self.position_at.elapsed().as_secs_f64()
        } else {
            self.position
        }
    }
}

struct Device {
    app: Option<(String, String)>,
    media: Option<Media>,
    next_media_session: i64,
    volume: f64,
    muted: bool,
    behavior: Behavior,
    log: Vec<FakeEvent>,
    finished_reported: bool,
}

struct Inner {
    device: Mutex<Device>,
    stop: AtomicBool,
    drop_now: AtomicBool,
}

/// A running fake device. Dropping it stops it.
pub struct FakeCast {
    addr: SocketAddr,
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

fn server_config() -> Arc<ServerConfig> {
    let cert =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("a certificate");
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
    let chain: Vec<CertificateDer<'static>> = vec![cert.cert.der().clone()];
    Arc::new(
        ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("a usable certificate"),
    )
}

impl FakeCast {
    pub fn start() -> FakeCast {
        FakeCast::start_with(Behavior::default())
    }

    pub fn start_with(behavior: Behavior) -> FakeCast {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let inner = Arc::new(Inner {
            device: Mutex::new(Device {
                app: None,
                media: None,
                next_media_session: 1,
                volume: 1.0,
                muted: false,
                behavior,
                log: Vec::new(),
                finished_reported: false,
            }),
            stop: AtomicBool::new(false),
            drop_now: AtomicBool::new(false),
        });
        let config = server_config();
        let thread = std::thread::Builder::new()
            .name("fake-cast".into())
            .spawn({
                let inner = inner.clone();
                move || accept_loop(listener, config, inner)
            })
            .expect("thread");
        FakeCast {
            addr,
            inner,
            thread: Some(thread),
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn log(&self) -> Vec<FakeEvent> {
        self.inner.device.lock().unwrap().log.clone()
    }

    /// Waits until `pick` finds an event in the log and returns it.
    pub fn wait_for<T>(
        &self,
        limit: Duration,
        pick: impl Fn(&FakeEvent) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(found) = self.log().iter().find_map(&pick) {
                return Some(found);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn set_behavior(&self, f: impl FnOnce(&mut Behavior)) {
        f(&mut self.inner.device.lock().unwrap().behavior);
    }

    /// Closes the current TCP connection without a goodbye. The app and the media session stay.
    pub fn drop_connection(&self) {
        self.inner.drop_now.store(true, Ordering::SeqCst);
    }

    /// Whether the receiver's app runs (the session survives a dropped connection).
    pub fn app_running(&self) -> bool {
        self.inner.device.lock().unwrap().app.is_some()
    }

    /// The seconds the fake thinks the media is at.
    pub fn position(&self) -> Option<f64> {
        self.inner
            .device
            .lock()
            .unwrap()
            .media
            .as_ref()
            .map(Media::current)
    }

    /// Closes the receiver's app as the TV remote's home button would.
    pub fn stop_app_from_outside(&self) {
        let mut d = self.inner.device.lock().unwrap();
        d.app = None;
        d.media = None;
    }
}

impl Drop for FakeCast {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn accept_loop(listener: TcpListener, config: Arc<ServerConfig>, inner: Arc<Inner>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !inner.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((tcp, _)) => {
                let (config, inner) = (config.clone(), inner.clone());
                workers.push(std::thread::spawn(move || {
                    serve_connection(tcp, config, inner)
                }));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    for w in workers {
        let _ = w.join();
    }
}

fn log(inner: &Inner, ev: FakeEvent) {
    inner.device.lock().unwrap().log.push(ev);
}

fn serve_connection(tcp: TcpStream, config: Arc<ServerConfig>, inner: Arc<Inner>) {
    tcp.set_nonblocking(false).ok();
    tcp.set_read_timeout(Some(Duration::from_millis(20))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let Ok(conn) = ServerConnection::new(config) else {
        return;
    };
    let mut stream = StreamOwned::new(conn, tcp);
    // Handshake with a patient timeout.
    stream
        .sock
        .set_read_timeout(Some(Duration::from_secs(5)))
        .ok();
    while stream.conn.is_handshaking() {
        if stream.conn.complete_io(&mut stream.sock).is_err() {
            return;
        }
    }
    stream
        .sock
        .set_read_timeout(Some(Duration::from_millis(20)))
        .ok();
    log(&inner, FakeEvent::Connected);

    let mut reader = FrameReader::strict();
    let mut buf = [0u8; 8192];
    let mut last_ping = Instant::now() - Duration::from_secs(60);
    let send = |stream: &mut StreamOwned<ServerConnection, TcpStream>, msg: &CastMessage| {
        stream
            .write_all(&frame(msg))
            .and_then(|()| stream.flush())
            .is_ok()
    };
    loop {
        if inner.stop.load(Ordering::SeqCst) {
            break;
        }
        if inner.drop_now.swap(false, Ordering::SeqCst) {
            let _ = stream.sock.shutdown(std::net::Shutdown::Both);
            log(&inner, FakeEvent::Closed);
            return;
        }
        let mute = inner.device.lock().unwrap().behavior.mute;
        if !mute && last_ping.elapsed() > Duration::from_secs(2) {
            last_ping = Instant::now();
            let ping = CastMessage::json(RECEIVER_ID, "*", NS_HEARTBEAT, &json!({"type": "PING"}));
            if !send(&mut stream, &ping) {
                break;
            }
        }
        // The end of the media is noticed here and reported once, as a device does.
        if let Some(msg) = finished_message(&inner)
            && !send(&mut stream, &msg)
        {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => reader.push(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
        loop {
            let msg = match reader.next_message() {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(e) => {
                    log(&inner, FakeEvent::BadFrame(e.to_string()));
                    return;
                }
            };
            // Read again: the read above can outlast a change to the behaviour, and a message
            // that arrives after the device went silent must get no answer.
            if inner.device.lock().unwrap().behavior.mute {
                continue;
            }
            for reply in handle(&inner, &msg) {
                if !send(&mut stream, &reply) {
                    return;
                }
            }
        }
    }
    log(&inner, FakeEvent::Closed);
}

fn finished_message(inner: &Inner) -> Option<CastMessage> {
    let mut d = inner.device.lock().unwrap();
    let duration = d.behavior.duration;
    let reported = d.finished_reported;
    let m = d.media.as_mut()?;
    if m.player == "PLAYING" && m.current() >= duration && !reported {
        m.player = "IDLE";
        m.idle_reason = Some("FINISHED");
        m.position = duration;
        d.finished_reported = true;
        let app = d.app.clone()?;
        let status = media_status(&d);
        return Some(CastMessage::json(
            &app.1,
            "*",
            NS_MEDIA,
            &json!({"type": "MEDIA_STATUS", "requestId": 0, "status": status}),
        ));
    }
    None
}

fn media_status(d: &Device) -> Value {
    match &d.media {
        None => json!([]),
        Some(m) => {
            let mut e = json!({
                "mediaSessionId": m.session_id,
                "playbackRate": 1,
                "playerState": m.player,
                "currentTime": m.current(),
                "volume": {"level": d.volume, "muted": d.muted},
                "media": {"contentId": m.url, "contentType": m.content_type, "duration": d.behavior.duration},
            });
            if let Some(r) = m.idle_reason {
                e["idleReason"] = json!(r);
            }
            json!([e])
        }
    }
}

fn receiver_status(d: &Device, request_id: u64) -> Value {
    let apps = match &d.app {
        Some((session, transport)) => json!([{
            "appId": crate::cast::DEFAULT_MEDIA_RECEIVER,
            "displayName": "Default Media Receiver",
            "sessionId": session,
            "transportId": transport,
            "namespaces": [{"name": NS_MEDIA}],
        }]),
        None => json!([]),
    };
    json!({
        "type": "RECEIVER_STATUS",
        "requestId": request_id,
        "status": {"applications": apps, "volume": {"level": d.volume, "muted": d.muted}},
    })
}

/// Handles one message and returns the replies.
fn handle(inner: &Arc<Inner>, msg: &CastMessage) -> Vec<CastMessage> {
    let Some(json) = msg.parse_json() else {
        log(inner, FakeEvent::BadFrame("payload is not JSON".into()));
        return Vec::new();
    };
    let kind = json["type"].as_str().unwrap_or("").to_string();
    let rid = json["requestId"].as_u64().unwrap_or(0);
    let reply =
        |ns: &str, from: &str, to: &str, body: Value| CastMessage::json(from, to, ns, &body);
    let to = msg.source.clone();
    let mut out = Vec::new();
    match (msg.namespace.as_str(), kind.as_str()) {
        (NS_HEARTBEAT, "PONG") => log(inner, FakeEvent::Pong),
        (NS_HEARTBEAT, "PING") => {
            out.push(reply(
                NS_HEARTBEAT,
                RECEIVER_ID,
                &to,
                json!({"type": "PONG"}),
            ));
        }
        (NS_HEARTBEAT, _) => {}
        (NS_CONNECTION, "CONNECT") => {
            log(inner, FakeEvent::VirtualConnect(msg.destination.clone()))
        }
        (NS_CONNECTION, _) => {}
        (NS_RECEIVER, "GET_STATUS") => {
            let d = inner.device.lock().unwrap();
            out.push(reply(
                NS_RECEIVER,
                RECEIVER_ID,
                &to,
                receiver_status(&d, rid),
            ));
        }
        (NS_RECEIVER, "LAUNCH") => {
            let app_id = json["appId"].as_str().unwrap_or("");
            let mut d = inner.device.lock().unwrap();
            if app_id == crate::cast::DEFAULT_MEDIA_RECEIVER {
                if d.app.is_none() {
                    d.app = Some(("session-1".into(), "transport-1".into()));
                    d.log.push(FakeEvent::Launched(app_id.into()));
                }
                out.push(reply(
                    NS_RECEIVER,
                    RECEIVER_ID,
                    &to,
                    receiver_status(&d, rid),
                ));
            } else {
                d.log.push(FakeEvent::LaunchRefused(app_id.into()));
                out.push(reply(
                    NS_RECEIVER,
                    RECEIVER_ID,
                    &to,
                    json!({"type": "LAUNCH_ERROR", "requestId": rid, "reason": "NOT_FOUND"}),
                ));
            }
        }
        (NS_RECEIVER, "SET_VOLUME") => {
            let mut d = inner.device.lock().unwrap();
            if let Some(l) = json["volume"]["level"].as_f64() {
                d.volume = l;
                d.log.push(FakeEvent::Volume(l));
            }
            if let Some(m) = json["volume"]["muted"].as_bool() {
                d.muted = m;
                d.log.push(FakeEvent::Muted(m));
            }
            out.push(reply(
                NS_RECEIVER,
                RECEIVER_ID,
                &to,
                receiver_status(&d, rid),
            ));
        }
        (NS_RECEIVER, "STOP") => {
            let mut d = inner.device.lock().unwrap();
            d.app = None;
            d.media = None;
            d.log.push(FakeEvent::StopApp);
            out.push(reply(
                NS_RECEIVER,
                RECEIVER_ID,
                &to,
                receiver_status(&d, rid),
            ));
        }
        (NS_MEDIA, _) => out.extend(handle_media(inner, msg, &json, &kind, rid)),
        _ => {}
    }
    out
}

fn handle_media(
    inner: &Arc<Inner>,
    msg: &CastMessage,
    json: &Value,
    kind: &str,
    rid: u64,
) -> Vec<CastMessage> {
    let transport = {
        let d = inner.device.lock().unwrap();
        match &d.app {
            Some((_, t)) => t.clone(),
            None => return Vec::new(),
        }
    };
    let from = transport.as_str();
    let to = msg.source.clone();
    let status_msg = |d: &Device, kind: &str| {
        CastMessage::json(
            from,
            &to,
            NS_MEDIA,
            &json!({"type": kind, "requestId": rid, "status": media_status(d)}),
        )
    };
    let bad = |what: &str| {
        CastMessage::json(
            from,
            &to,
            NS_MEDIA,
            &json!({"type": "INVALID_REQUEST", "requestId": rid, "reason": what}),
        )
    };
    if msg.destination != transport {
        return vec![bad("INVALID_DESTINATION")];
    }
    match kind {
        "GET_STATUS" => {
            let d = inner.device.lock().unwrap();
            vec![status_msg(&d, "MEDIA_STATUS")]
        }
        "LOAD" => {
            let media = &json["media"];
            let url = media["contentId"].as_str().unwrap_or("").to_string();
            let content_type = media["contentType"].as_str().unwrap_or("").to_string();
            let start = json["currentTime"].as_f64().unwrap_or(0.0);
            let track = media["tracks"][0]["trackContentId"]
                .as_str()
                .map(str::to_owned);
            let (reject, fail_after, duration) = {
                let mut d = inner.device.lock().unwrap();
                d.log.push(FakeEvent::Load {
                    content_type: content_type.clone(),
                    start,
                    subtitle: track.is_some(),
                    url: url.clone(),
                });
                (
                    d.behavior.reject_load,
                    d.behavior.fail_after_load,
                    d.behavior.duration,
                )
            };
            if reject {
                return vec![CastMessage::json(
                    from,
                    &to,
                    NS_MEDIA,
                    &json!({"type": "LOAD_FAILED", "requestId": rid, "detailedErrorCode": 905}),
                )];
            }
            // Like a Chromecast: ask for the file from the start, as a range request.
            let fetch = http_get(
                &url,
                "bytes=0-",
                None,
                inner.device.lock().unwrap().behavior.read_limit,
            );
            let ok = matches!(fetch.status, 200 | 206);
            let file_len = fetch
                .content_range
                .as_deref()
                .and_then(|r| r.rsplit('/').next())
                .and_then(|n| n.parse().ok())
                .or(fetch.content_length);
            log(inner, FakeEvent::Fetch(fetch));
            if let Some(track) = track {
                let sub = http_get(&track, "", Some("https://www.gstatic.com"), 1 << 20);
                log(
                    inner,
                    FakeEvent::SubtitleFetch {
                        status: sub.status,
                        cors: sub.cors,
                        body: String::from_utf8_lossy(&sub.head).into_owned(),
                    },
                );
            }
            let mut d = inner.device.lock().unwrap();
            let id = d.next_media_session;
            d.next_media_session += 1;
            d.finished_reported = false;
            let failed = !ok || fail_after;
            let _ = duration;
            d.media = Some(Media {
                session_id: id,
                url,
                content_type,
                player: if failed { "IDLE" } else { "PLAYING" },
                idle_reason: failed.then_some("ERROR"),
                position: start,
                position_at: Instant::now(),
                file_len,
            });
            vec![status_msg(&d, "MEDIA_STATUS")]
        }
        "PLAY" | "PAUSE" | "SEEK" | "STOP" => {
            let id = json["mediaSessionId"].as_i64();
            let (url, file_len, duration) = {
                let d = inner.device.lock().unwrap();
                match &d.media {
                    Some(m) if Some(m.session_id) == id => {
                        (m.url.clone(), m.file_len, d.behavior.duration)
                    }
                    _ => return vec![bad("INVALID_MEDIA_SESSION_ID")],
                }
            };
            let mut seek_fetch = None;
            if kind == "SEEK" {
                let t = json["currentTime"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .clamp(0.0, duration);
                let offset = file_len.map_or(0, |len| (len as f64 * (t / duration)) as u64);
                let limit = inner.device.lock().unwrap().behavior.read_limit;
                seek_fetch = Some((t, http_get(&url, &format!("bytes={offset}-"), None, limit)));
            }
            let mut d = inner.device.lock().unwrap();
            let ev = match kind {
                "PLAY" => {
                    if let Some(m) = d.media.as_mut() {
                        m.position = m.current();
                        m.position_at = Instant::now();
                        m.player = "PLAYING";
                    }
                    Some(FakeEvent::Play)
                }
                "PAUSE" => {
                    if let Some(m) = d.media.as_mut() {
                        m.position = m.current();
                        m.player = "PAUSED";
                    }
                    Some(FakeEvent::Pause)
                }
                "SEEK" => {
                    let (t, fetch) = seek_fetch.take().expect("seek fetch");
                    d.log.push(FakeEvent::Fetch(fetch));
                    d.finished_reported = false;
                    if let Some(m) = d.media.as_mut() {
                        m.position = t;
                        m.position_at = Instant::now();
                        if m.player == "IDLE" {
                            m.player = "PLAYING";
                            m.idle_reason = None;
                        }
                    }
                    Some(FakeEvent::Seek(t))
                }
                _ => {
                    if let Some(m) = d.media.as_mut() {
                        m.player = "IDLE";
                        m.idle_reason = Some("CANCELLED");
                    }
                    Some(FakeEvent::StopMedia)
                }
            };
            if let Some(ev) = ev {
                d.log.push(ev);
            }
            vec![status_msg(&d, "MEDIA_STATUS")]
        }
        other => vec![bad(&format!("unsupported {other}"))],
    }
}

/// A minimal HTTP/1.1 GET. `range` is empty for none. Reads at most `limit` body bytes.
fn http_get(url: &str, range: &str, origin: Option<&str>, limit: usize) -> Fetch {
    let failed = || Fetch {
        range_sent: range.to_string(),
        status: 0,
        content_range: None,
        content_type: None,
        content_length: None,
        cors: None,
        bytes_read: 0,
        head: Vec::new(),
    };
    let Some(rest) = url.strip_prefix("http://") else {
        return failed();
    };
    let (hostport, path) = rest
        .split_once('/')
        .map_or((rest, String::from("/")), |(h, p)| (h, format!("/{p}")));
    let Ok(mut tcp) = TcpStream::connect(hostport) else {
        return failed();
    };
    tcp.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n");
    if !range.is_empty() {
        req.push_str(&format!("Range: {range}\r\n"));
    }
    if let Some(o) = origin {
        req.push_str(&format!("Origin: {o}\r\n"));
    }
    req.push_str("\r\n");
    if tcp.write_all(req.as_bytes()).is_err() {
        return failed();
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 16384];
    let header_end = loop {
        match tcp.read(&mut buf) {
            Ok(0) | Err(_) => return failed(),
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
        if let Some(p) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
    };
    let head_text = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let status = head_text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let header = |name: &str| {
        head_text.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    let content_length = header("content-length").and_then(|v| v.parse::<u64>().ok());
    let mut body = data[header_end + 4..].to_vec();
    let want = content_length.map_or(limit, |l| (l as usize).min(limit));
    while body.len() < want {
        match tcp.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(want);
    Fetch {
        range_sent: range.to_string(),
        status,
        content_range: header("content-range"),
        content_type: header("content-type"),
        content_length,
        cors: header("access-control-allow-origin"),
        bytes_read: body.len(),
        head: body.iter().take(4096).copied().collect(),
    }
}
