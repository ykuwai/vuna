//! A pretend DLNA renderer (DMR) for tests, on 127.0.0.1. Part of the `fake` feature.
//!
//! It is three servers in one, as a real renderer is: a UDP socket that answers `M-SEARCH`
//! (to whoever sent it, unicast, so no multicast is ever needed or used), an HTTP server that
//! hands out the description XML and takes the SOAP actions of AVTransport and
//! RenderingControl, and an HTTP client that, when `Play` or a seek asks for it, really
//! fetches the URL it was given (`HEAD`, then `Range: bytes=0-`, then a `Range` at the byte
//! that a seek lands on), the way a TV does.
//!
//! It is stricter than the code it tests where that matters: it answers an action only when
//! the service type in `SOAPACTION` is exactly the one its description advertised, it
//! refuses an action with the wrong `InstanceID`, and it can refuse the metadata once (UPnP
//! 402), reply chunked, go away, or stop by itself at the end. Everything it did is in
//! [`FakeDmr::log`]. Pretend devices never see a real network.

use crate::dlna::soap::{format_time, parse_time};
use crate::dlna::xml::{self, escape};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static COUNTER: AtomicU32 = AtomicU32::new(1);

/// One HTTP fetch of the media that the fake made.
#[derive(Clone, Debug, PartialEq)]
pub struct DmrFetch {
    pub method: String,
    pub range_sent: Option<String>,
    pub status: u16,
    pub content_range: Option<String>,
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub content_features: Option<String>,
    pub transfer_mode: Option<String>,
    pub accept_ranges: Option<String>,
    pub bytes_read: usize,
    /// The first bytes of the body.
    pub head: Vec<u8>,
}

/// What the fake saw and did.
#[derive(Clone, Debug, PartialEq)]
pub enum DmrEvent {
    /// An `M-SEARCH` with this `ST`.
    Search(String),
    /// The description was fetched.
    Description,
    /// Any SOAP action that arrived, by name.
    Action(String),
    /// An action that was refused, with the UPnP error code.
    Fault {
        action: String,
        code: u32,
    },
    SetUri {
        url: String,
        /// The DIDL-Lite, as the device read it (unescaped from the SOAP body).
        metadata: String,
    },
    Play,
    Pause,
    Stop,
    Seek {
        unit: String,
        target: String,
    },
    Volume(u32),
    Mute(bool),
    Fetch(DmrFetch),
    /// The playback reached its end by itself.
    Ended,
}

/// What the fake does, changed by a test while it runs.
#[derive(Clone, Debug)]
pub struct DmrBehavior {
    pub friendly_name: String,
    /// The version of the AVTransport and RenderingControl service types it advertises.
    pub service_version: u8,
    /// The length of the media in seconds; a real device reads it from the file.
    pub duration: f64,
    /// Answer `SetAVTransportURI` with this UPnP error, whatever it is given.
    pub reject_set_uri: Option<u32>,
    /// Refuse the first `SetAVTransportURI` that comes with metadata (402), as a device that
    /// cannot read DIDL-Lite does.
    pub reject_metadata_once: bool,
    /// Answer `Seek` with `REL_TIME` as 710 (seek mode not supported).
    pub no_rel_time_seek: bool,
    /// Reply with chunked transfer encoding.
    pub chunked: bool,
    /// After `Play`, stay `STOPPED` and fetch nothing (a device that cannot play it).
    pub never_start: bool,
    /// After the fetch, say `ERROR_OCCURRED` and stop.
    pub error_after_play: bool,
    /// Do not answer `M-SEARCH`.
    pub ssdp_silent: bool,
    /// Bytes of the body read per fetch.
    pub read_limit: usize,
}

impl Default for DmrBehavior {
    fn default() -> DmrBehavior {
        DmrBehavior {
            friendly_name: "Fake DMR".into(),
            service_version: 1,
            duration: 10.0,
            reject_set_uri: None,
            reject_metadata_once: false,
            no_rel_time_seek: false,
            chunked: false,
            never_start: false,
            error_after_play: false,
            ssdp_silent: false,
            read_limit: 64 * 1024,
        }
    }
}

struct Dev {
    transport: &'static str,
    status: &'static str,
    uri: String,
    /// Seconds into the media at `since`.
    position: f64,
    since: Option<Instant>,
    file_len: Option<u64>,
    volume: u32,
    muted: bool,
    behavior: DmrBehavior,
    metadata_refused: bool,
    log: Vec<DmrEvent>,
    offline: bool,
}

impl Dev {
    fn current(&self) -> f64 {
        match self.since {
            Some(t) if self.transport == "PLAYING" => self.position + t.elapsed().as_secs_f64(),
            _ => self.position,
        }
    }

    /// Ends the playback when the position reaches the length, as a renderer does: it goes
    /// `STOPPED` and its position goes back to 0.
    fn tick(&mut self) {
        if self.transport == "PLAYING" && self.current() >= self.behavior.duration {
            self.transport = "STOPPED";
            self.position = 0.0;
            self.since = None;
            self.log.push(DmrEvent::Ended);
        }
    }

    fn play_clock(&mut self) {
        self.since = Some(Instant::now());
    }

    fn freeze(&mut self) {
        self.position = self.current();
        self.since = None;
    }
}

struct Inner {
    /// Different for every fake, so that tests that run side by side do not share a table entry.
    udn: String,
    dev: Mutex<Dev>,
    stop: AtomicBool,
}

/// A running fake renderer. Dropping it stops it.
pub struct FakeDmr {
    http: SocketAddr,
    ssdp: SocketAddr,
    inner: Arc<Inner>,
    threads: Vec<JoinHandle<()>>,
}

impl FakeDmr {
    pub fn start() -> FakeDmr {
        FakeDmr::start_with(DmrBehavior::default())
    }

    pub fn start_with(behavior: DmrBehavior) -> FakeDmr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let http = listener.local_addr().expect("addr");
        let udp = UdpSocket::bind("127.0.0.1:0").expect("bind udp");
        udp.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let ssdp = udp.local_addr().expect("addr");
        let inner = Arc::new(Inner {
            udn: format!(
                "uuid:fake-dmr-{:04}",
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ),
            dev: Mutex::new(Dev {
                transport: "NO_MEDIA_PRESENT",
                status: "OK",
                uri: String::new(),
                position: 0.0,
                since: None,
                file_len: None,
                volume: 30,
                muted: false,
                behavior,
                metadata_refused: false,
                log: Vec::new(),
                offline: false,
            }),
            stop: AtomicBool::new(false),
        });
        let threads = vec![
            std::thread::Builder::new()
                .name("fake-dmr-http".into())
                .spawn({
                    let inner = inner.clone();
                    move || accept_loop(listener, inner)
                })
                .expect("thread"),
            std::thread::Builder::new()
                .name("fake-dmr-ssdp".into())
                .spawn({
                    let inner = inner.clone();
                    move || ssdp_loop(udp, http, inner)
                })
                .expect("thread"),
        ];
        FakeDmr {
            http,
            ssdp,
            inner,
            threads,
        }
    }

    /// Where `M-SEARCH` goes: a unicast address on this machine.
    pub fn ssdp_addr(&self) -> SocketAddr {
        self.ssdp
    }

    /// The device's UDN, which is its [`crate::Device::id`].
    pub fn udn(&self) -> &str {
        &self.inner.udn
    }

    pub fn http_addr(&self) -> SocketAddr {
        self.http
    }

    pub fn description_url(&self) -> String {
        format!("http://{}/desc.xml", self.http)
    }

    pub fn log(&self) -> Vec<DmrEvent> {
        self.inner.dev.lock().unwrap().log.clone()
    }

    /// Waits until `pick` finds an event in the log and returns it.
    pub fn wait_for<T>(&self, limit: Duration, pick: impl Fn(&DmrEvent) -> Option<T>) -> Option<T> {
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

    pub fn set_behavior(&self, f: impl FnOnce(&mut DmrBehavior)) {
        f(&mut self.inner.dev.lock().unwrap().behavior);
    }

    /// The seconds the fake thinks the media is at.
    pub fn position(&self) -> f64 {
        let mut d = self.inner.dev.lock().unwrap();
        d.tick();
        d.current()
    }

    pub fn transport_state(&self) -> &'static str {
        let mut d = self.inner.dev.lock().unwrap();
        d.tick();
        d.transport
    }

    pub fn current_uri(&self) -> String {
        self.inner.dev.lock().unwrap().uri.clone()
    }

    pub fn volume(&self) -> u32 {
        self.inner.dev.lock().unwrap().volume
    }

    pub fn muted(&self) -> bool {
        self.inner.dev.lock().unwrap().muted
    }

    /// Moves the playback to `secs_left` seconds before its end.
    pub fn jump_near_end(&self, secs_left: f64) {
        let mut d = self.inner.dev.lock().unwrap();
        d.position = (d.behavior.duration - secs_left).max(0.0);
        if d.transport == "PLAYING" {
            d.since = Some(Instant::now());
        }
    }

    /// Stops as the TV remote's stop button would, in the middle of the media.
    pub fn stop_from_outside(&self) {
        let mut d = self.inner.dev.lock().unwrap();
        d.transport = "STOPPED";
        d.position = 0.0;
        d.since = None;
    }

    /// Closes every connection at once, as a device that was unplugged, until [`Self::go_online`].
    pub fn go_offline(&self) {
        self.inner.dev.lock().unwrap().offline = true;
    }

    pub fn go_online(&self) {
        self.inner.dev.lock().unwrap().offline = false;
    }
}

impl Drop for FakeDmr {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn log(inner: &Inner, ev: DmrEvent) {
    inner.dev.lock().unwrap().log.push(ev);
}

fn ssdp_loop(udp: UdpSocket, http: SocketAddr, inner: Arc<Inner>) {
    let mut buf = [0u8; 2048];
    while !inner.stop.load(Ordering::SeqCst) {
        let Ok((n, from)) = udp.recv_from(&mut buf) else {
            continue;
        };
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        if !text.starts_with("M-SEARCH") {
            continue;
        }
        let st = text
            .lines()
            .find_map(|l| l.strip_prefix("ST:"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        log(&inner, DmrEvent::Search(st.clone()));
        let wanted = st.starts_with("urn:schemas-upnp-org:device:MediaRenderer:")
            || st == "ssdp:all"
            || st == "upnp:rootdevice";
        if !wanted || inner.dev.lock().unwrap().behavior.ssdp_silent {
            continue;
        }
        let udn = &inner.udn;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: http://{http}/desc.xml\r\nSERVER: fake/1.0 UPnP/1.0 FakeDmr/1.0\r\nST: {st}\r\nUSN: {udn}::{st}\r\n\r\n"
        );
        let _ = udp.send_to(answer.as_bytes(), from);
    }
}

fn accept_loop(listener: TcpListener, inner: Arc<Inner>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !inner.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((tcp, _)) => {
                if inner.dev.lock().unwrap().offline {
                    drop(tcp);
                    continue;
                }
                let inner = inner.clone();
                workers.push(std::thread::spawn(move || serve(tcp, inner)));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
        workers.retain(|w| !w.is_finished());
    }
    for w in workers {
        let _ = w.join();
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn read_request(tcp: &mut TcpStream) -> Option<Request> {
    tcp.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = tcp.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&data[..end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let want: usize = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = data[end + 4..].to_vec();
    while body.len() < want {
        let n = tcp.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&buf[..n]);
    }
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

fn write_reply(tcp: &mut TcpStream, status: &str, body: &str, chunked: bool) {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/xml; charset=\"utf-8\"\r\nConnection: close\r\nEXT:\r\n"
    )
    .into_bytes();
    if chunked {
        out.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
        let bytes = body.as_bytes();
        for part in bytes.chunks((bytes.len() / 2).max(1)) {
            out.extend_from_slice(format!("{:x};x=y\r\n", part.len()).as_bytes());
            out.extend_from_slice(part);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
    } else {
        out.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        out.extend_from_slice(body.as_bytes());
    }
    let _ = tcp.write_all(&out);
    let _ = tcp.flush();
}

fn service_type(version: u8, name: &str) -> String {
    format!("urn:schemas-upnp-org:service:{name}:{version}")
}

fn description(behavior: &DmrBehavior, udn: &str) -> String {
    let v = behavior.service_version;
    format!(
        r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0" xmlns:dlna="urn:schemas-dlna-org:device-1-0">
<specVersion><major>1</major><minor>0</minor></specVersion>
<device>
<deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
<friendlyName>{}</friendlyName>
<manufacturer>Fake Co</manufacturer>
<modelName>FakeDmr 1</modelName>
<UDN>{udn}</UDN>
<dlna:X_DLNADOC>DMR-1.50</dlna:X_DLNADOC>
<serviceList>
<service><serviceType>{}</serviceType><serviceId>urn:upnp-org:serviceId:AVTransport</serviceId><SCPDURL>/avt.xml</SCPDURL><controlURL>/ctl/avt</controlURL><eventSubURL>/evt/avt</eventSubURL></service>
<service><serviceType>{}</serviceType><serviceId>urn:upnp-org:serviceId:RenderingControl</serviceId><SCPDURL>/rc.xml</SCPDURL><controlURL>/ctl/rc</controlURL><eventSubURL>/evt/rc</eventSubURL></service>
</serviceList>
</device>
</root>"#,
        escape(&behavior.friendly_name),
        service_type(v, "AVTransport"),
        service_type(v, "RenderingControl"),
    )
}

fn serve(mut tcp: TcpStream, inner: Arc<Inner>) {
    // On macOS an accepted socket inherits the listener's non-blocking mode: a read before the
    // request has arrived would fail at once, and the device would hang up without answering.
    tcp.set_nonblocking(false).ok();
    let Some(req) = read_request(&mut tcp) else {
        return;
    };
    let behavior = inner.dev.lock().unwrap().behavior.clone();
    if req.method == "GET" && req.path == "/desc.xml" {
        log(&inner, DmrEvent::Description);
        write_reply(
            &mut tcp,
            "200 OK",
            &description(&behavior, &inner.udn),
            behavior.chunked,
        );
        return;
    }
    let is_avt = req.path == "/ctl/avt";
    let is_rc = req.path == "/ctl/rc";
    if req.method != "POST" || !(is_avt || is_rc) {
        write_reply(&mut tcp, "404 Not Found", "", false);
        return;
    }
    let ty = service_type(
        behavior.service_version,
        if is_avt {
            "AVTransport"
        } else {
            "RenderingControl"
        },
    );
    let Some(action_header) = req.header("soapaction") else {
        write_reply(&mut tcp, "400 Bad Request", "", false);
        return;
    };
    let action_header = action_header.trim_matches('"').to_string();
    let Some((svc, action)) = action_header.split_once('#') else {
        write_reply(&mut tcp, "400 Bad Request", "", false);
        return;
    };
    let action = action.to_string();
    let fault = |tcp: &mut TcpStream, code: u32, text: &str| {
        log(
            &inner,
            DmrEvent::Fault {
                action: action.clone(),
                code,
            },
        );
        let body = format!(
            r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>{code}</errorCode><errorDescription>{text}</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#
        );
        write_reply(tcp, "500 Internal Server Error", &body, behavior.chunked);
    };
    if svc != ty {
        // A device that advertised version 2 does not know the actions of version 1.
        fault(&mut tcp, 401, "Invalid Action");
        return;
    }
    let Ok(doc) = xml::parse(&String::from_utf8_lossy(&req.body)) else {
        fault(&mut tcp, 402, "Invalid Args");
        return;
    };
    let Some(el) = doc.child("Body").and_then(|b| b.children.first()) else {
        fault(&mut tcp, 402, "Invalid Args");
        return;
    };
    let arg = |name: &str| el.child(name).map(|n| n.text.clone());
    if arg("InstanceID").as_deref() != Some("0") {
        fault(&mut tcp, 718, "Invalid InstanceID");
        return;
    }
    log(&inner, DmrEvent::Action(action.clone()));
    let mut out: Vec<(&str, String)> = Vec::new();
    {
        let mut d = inner.dev.lock().unwrap();
        d.tick();
    }
    match action.as_str() {
        "SetAVTransportURI" if is_avt => {
            let url = arg("CurrentURI").unwrap_or_default();
            let metadata = arg("CurrentURIMetaData").unwrap_or_default();
            {
                let mut d = inner.dev.lock().unwrap();
                if let Some(code) = d.behavior.reject_set_uri {
                    drop(d);
                    fault(&mut tcp, code, "Rejected");
                    return;
                }
                if d.behavior.reject_metadata_once && !metadata.is_empty() && !d.metadata_refused {
                    d.metadata_refused = true;
                    drop(d);
                    fault(&mut tcp, 402, "Invalid Args");
                    return;
                }
                if !metadata.is_empty() && xml::parse(&metadata).is_err() {
                    drop(d);
                    fault(&mut tcp, 402, "Invalid Args");
                    return;
                }
                d.uri = url.clone();
                d.transport = "STOPPED";
                d.status = "OK";
                d.position = 0.0;
                d.since = None;
                d.log.push(DmrEvent::SetUri { url, metadata });
            }
        }
        "Play" if is_avt => {
            let (uri, resume) = {
                let mut d = inner.dev.lock().unwrap();
                let resume = d.transport == "PAUSED_PLAYBACK";
                if d.uri.is_empty() {
                    drop(d);
                    fault(&mut tcp, 701, "Transition not available");
                    return;
                }
                d.log.push(DmrEvent::Play);
                if resume {
                    d.transport = "PLAYING";
                    d.play_clock();
                } else if d.behavior.never_start {
                    d.transport = "STOPPED";
                } else {
                    d.transport = "TRANSITIONING";
                }
                (d.uri.clone(), resume)
            };
            let behavior_now = inner.dev.lock().unwrap().behavior.clone();
            if !resume && !behavior_now.never_start {
                let inner2 = inner.clone();
                std::thread::spawn(move || start_playing(&inner2, &uri));
            }
        }
        "Pause" if is_avt => {
            let mut d = inner.dev.lock().unwrap();
            if d.transport != "PLAYING" {
                drop(d);
                fault(&mut tcp, 701, "Transition not available");
                return;
            }
            d.freeze();
            d.transport = "PAUSED_PLAYBACK";
            d.log.push(DmrEvent::Pause);
        }
        "Stop" if is_avt => {
            let mut d = inner.dev.lock().unwrap();
            d.transport = "STOPPED";
            d.position = 0.0;
            d.since = None;
            d.log.push(DmrEvent::Stop);
        }
        "Seek" if is_avt => {
            let unit = arg("Unit").unwrap_or_default();
            let target = arg("Target").unwrap_or_default();
            let secs = parse_time(&target);
            let mut d = inner.dev.lock().unwrap();
            let playing = matches!(d.transport, "PLAYING" | "PAUSED_PLAYBACK");
            if !playing {
                drop(d);
                fault(&mut tcp, 701, "Transition not available");
                return;
            }
            if unit != "REL_TIME" && unit != "ABS_TIME" {
                drop(d);
                fault(&mut tcp, 710, "Seek mode not supported");
                return;
            }
            if unit == "REL_TIME" && d.behavior.no_rel_time_seek {
                drop(d);
                fault(&mut tcp, 710, "Seek mode not supported");
                return;
            }
            let Some(secs) = secs else {
                drop(d);
                fault(&mut tcp, 711, "Illegal seek target");
                return;
            };
            d.position = secs.min(d.behavior.duration);
            if d.transport == "PLAYING" {
                d.play_clock();
            }
            d.log.push(DmrEvent::Seek { unit, target });
            let (uri, len, dur) = (d.uri.clone(), d.file_len, d.behavior.duration);
            drop(d);
            if let Some(len) = len {
                let byte = ((secs / dur).clamp(0.0, 1.0) * len as f64) as u64;
                let inner2 = inner.clone();
                std::thread::spawn(move || {
                    let f = fetch(&uri, Some(&format!("bytes={byte}-")), "GET", &inner2);
                    log(&inner2, DmrEvent::Fetch(f));
                });
            }
        }
        "GetTransportInfo" if is_avt => {
            let d = inner.dev.lock().unwrap();
            out.push(("CurrentTransportState", d.transport.to_string()));
            out.push(("CurrentTransportStatus", d.status.to_string()));
            out.push(("CurrentSpeed", "1".into()));
        }
        "GetPositionInfo" if is_avt => {
            let d = inner.dev.lock().unwrap();
            let playing = d.transport != "NO_MEDIA_PRESENT" && !d.uri.is_empty();
            let dur = if playing {
                format_time(d.behavior.duration)
            } else {
                "0:00:00".into()
            };
            let pos = format_time(d.current());
            out.push(("Track", "1".into()));
            out.push(("TrackDuration", dur));
            out.push(("TrackMetaData", String::new()));
            out.push(("TrackURI", d.uri.clone()));
            out.push(("RelTime", pos.clone()));
            out.push(("AbsTime", pos));
            out.push(("RelCount", "2147483647".into()));
            out.push(("AbsCount", "2147483647".into()));
        }
        "GetVolume" if is_rc => {
            let d = inner.dev.lock().unwrap();
            out.push(("CurrentVolume", d.volume.to_string()));
        }
        "SetVolume" if is_rc => {
            let v: u32 = arg("DesiredVolume")
                .and_then(|t| t.parse().ok())
                .unwrap_or(0);
            if v > 100 {
                fault(&mut tcp, 601, "Argument value out of range");
                return;
            }
            let mut d = inner.dev.lock().unwrap();
            d.volume = v;
            d.log.push(DmrEvent::Volume(v));
        }
        "GetMute" if is_rc => {
            let d = inner.dev.lock().unwrap();
            out.push(("CurrentMute", if d.muted { "1" } else { "0" }.into()));
        }
        "SetMute" if is_rc => {
            let m = arg("DesiredMute").as_deref() == Some("1");
            let mut d = inner.dev.lock().unwrap();
            d.muted = m;
            d.log.push(DmrEvent::Mute(m));
        }
        _ => {
            fault(&mut tcp, 401, "Invalid Action");
            return;
        }
    }
    let body: String = out
        .iter()
        .map(|(k, v)| format!("<{k}>{}</{k}>", escape(v)))
        .collect();
    let reply = format!(
        r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body><u:{action}Response xmlns:u="{ty}">{body}</u:{action}Response></s:Body></s:Envelope>"#
    );
    write_reply(&mut tcp, "200 OK", &reply, behavior.chunked);
}

/// What a TV does after `Play`: ask for the headers, then start reading, then play.
fn start_playing(inner: &Arc<Inner>, uri: &str) {
    let head = fetch(uri, None, "HEAD", inner);
    let head_len = head.content_length;
    log(inner, DmrEvent::Fetch(head));
    let first = fetch(uri, Some("bytes=0-"), "GET", inner);
    let ok = matches!(first.status, 200 | 206);
    let total = first
        .content_range
        .as_deref()
        .and_then(|r| r.rsplit('/').next())
        .and_then(|n| n.parse::<u64>().ok())
        .or(first.content_length)
        .or(head_len);
    log(inner, DmrEvent::Fetch(first));
    let mut d = inner.dev.lock().unwrap();
    d.file_len = total;
    if d.transport != "TRANSITIONING" {
        // Stopped or changed while it was fetching.
        return;
    }
    if !ok || d.behavior.error_after_play {
        d.transport = "STOPPED";
        d.status = "ERROR_OCCURRED";
        return;
    }
    d.transport = "PLAYING";
    d.position = 0.0;
    d.play_clock();
}

/// One HTTP request to the sender's server, as a renderer makes it. The headers are the ones
/// real renderers send.
fn fetch(url: &str, range: Option<&str>, method: &str, inner: &Inner) -> DmrFetch {
    let limit = inner.dev.lock().unwrap().behavior.read_limit;
    let empty = DmrFetch {
        method: method.into(),
        range_sent: range.map(str::to_owned),
        status: 0,
        content_range: None,
        content_type: None,
        content_length: None,
        content_features: None,
        transfer_mode: None,
        accept_ranges: None,
        bytes_read: 0,
        head: Vec::new(),
    };
    let Some(rest) = url.strip_prefix("http://") else {
        return empty;
    };
    let (host, path) = rest
        .split_once('/')
        .map_or((rest, String::new()), |(h, p)| (h, format!("/{p}")));
    let Ok(mut tcp) = TcpStream::connect(host) else {
        return empty;
    };
    tcp.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: FakeDmr/1.0\r\ngetcontentFeatures.dlna.org: 1\r\ntransferMode.dlna.org: Streaming\r\n"
    );
    if let Some(r) = range {
        req.push_str(&format!("Range: {r}\r\n"));
    }
    req.push_str("\r\n");
    if tcp.write_all(req.as_bytes()).is_err() {
        return empty;
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    let mut head_end = None;
    loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            head_end = Some(i);
            if data.len() >= i + 4 + limit {
                break;
            }
        }
        match tcp.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
        if head_end.is_some() && data.len() >= head_end.unwrap_or(0) + 4 + limit {
            break;
        }
    }
    let Some(end) = head_end else {
        return empty;
    };
    let head = String::from_utf8_lossy(&data[..end]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let header = |name: &str| -> Option<String> {
        head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    let body = &data[end + 4..];
    DmrFetch {
        status,
        content_range: header("content-range"),
        content_type: header("content-type"),
        content_length: header("content-length").and_then(|v| v.parse().ok()),
        content_features: header("contentFeatures.dlna.org"),
        transfer_mode: header("transferMode.dlna.org"),
        accept_ranges: header("accept-ranges"),
        bytes_read: body.len().min(limit),
        head: body[..body.len().min(16)].to_vec(),
        ..empty
    }
}
