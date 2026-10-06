//! Finding DLNA renderers with SSDP: an `M-SEARCH` for `MediaRenderer` sent from every chosen
//! interface, and the unicast answers read on the same sockets.
//!
//! Safety, by construction (design chapter 4):
//! - Nothing is sent until [`Search::start`] is called, which the app does when the user opens
//!   the device list, and everything stops when the [`Search`] is dropped.
//! - The only way to say where the question goes is [`SsdpConfig`]. The default is the SSDP
//!   multicast group; [`SsdpConfig::unicast`] is for tests and refuses a multicast address, so a
//!   test cannot reach a real network by accident.
//! - No socket listens on port 1900 and no `NOTIFY` is read: the answers come back to the port
//!   that asked. A device that goes away is noticed when it stops answering.
//! - An answer is used only when its `LOCATION` is an `http` URL on the very address the packet
//!   came from, and that address is private. Nothing can point vuna at another machine.
//! - IPv4 only. Plain threads, no async runtime.

use super::desc::{self, DescribeError, DlnaInfo};
use super::http::HttpUrl;
use crate::discovery::DiscoveryEvent;
use crate::serve::check_bindable;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The SSDP multicast group and port.
pub const SSDP_GROUP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
/// What is asked for.
pub const MEDIA_RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
const RENDERER_PREFIX: &str = "urn:schemas-upnp-org:device:MediaRenderer:";

/// The interface addresses to ask from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Interfaces {
    /// Every interface that is up, has a private IPv4 address and is not a loopback or a
    /// container bridge.
    All,
    Only(Vec<Ipv4Addr>),
}

#[derive(Clone, Debug)]
pub struct SsdpConfig {
    target: SocketAddr,
    pub interfaces: Interfaces,
    /// `ST` of the search.
    pub search_target: String,
    /// `MX`: how long, in seconds, devices may wait before they answer.
    pub mx: u8,
    /// How many times the question is sent at the start of a round (UDP gets lost).
    pub sends_per_round: u32,
    /// A new round of questions this often while the search runs.
    pub round_every: Duration,
    /// A device that has not answered for this long is reported lost.
    pub lost_after: Duration,
    /// How long one description may take to fetch.
    pub describe_timeout: Duration,
}

impl SsdpConfig {
    /// The real thing: the SSDP multicast group, every suitable interface.
    pub fn multicast() -> SsdpConfig {
        SsdpConfig::with_target(SocketAddr::V4(SSDP_GROUP))
    }

    /// Asks one address directly, for a fake renderer on this machine. Panics for a multicast
    /// address: tests never talk to a network.
    pub fn unicast(target: SocketAddr, interface: Ipv4Addr) -> SsdpConfig {
        assert!(
            !target.ip().is_multicast(),
            "a unicast search must not use a multicast address"
        );
        let mut c = SsdpConfig::with_target(target);
        c.interfaces = Interfaces::Only(vec![interface]);
        c
    }

    fn with_target(target: SocketAddr) -> SsdpConfig {
        SsdpConfig {
            target,
            interfaces: Interfaces::All,
            search_target: MEDIA_RENDERER.into(),
            mx: 2,
            sends_per_round: 2,
            round_every: Duration::from_secs(6),
            lost_after: Duration::from_secs(20),
            describe_timeout: Duration::from_secs(4),
        }
    }

    pub fn target(&self) -> SocketAddr {
        self.target
    }
}

/// An interface a search can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceInfo {
    pub name: String,
    pub ip: Ipv4Addr,
}

/// The interfaces [`Interfaces::All`] means, for a "which network" choice in the UI.
pub fn list_interfaces() -> Vec<InterfaceInfo> {
    let Ok(all) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out: Vec<InterfaceInfo> = all
        .into_iter()
        .filter(|i| status_usable(&i.oper_status) && !i.is_loopback() && !i.is_p2p())
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some(InterfaceInfo {
                name: i.name,
                ip: v4.ip,
            }),
            _ => None,
        })
        .filter(|i| i.ip.is_private() || i.ip.is_link_local())
        .filter(|i| !is_virtual_name(&i.name))
        .collect();
    out.sort_by_key(|a| a.ip);
    out.dedup_by(|a, b| a.ip == b.ip);
    out
}

/// Only an interface known to be down is left out: Unix systems report "running" or
/// "unknown" (never "down"), and Windows reports the real state.
fn status_usable(s: &if_addrs::IfOperStatus) -> bool {
    use if_addrs::IfOperStatus as S;
    !matches!(s, S::Down | S::NotPresent | S::LowerLayerDown | S::Testing)
}

/// Container and VM bridges: a renderer is never behind them, and a question there goes
/// nowhere useful.
fn is_virtual_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    // `vEthernet (...)` is a Hyper-V switch on Windows and may hold the host's own LAN address,
    // unlike the Linux `veth` pairs of containers.
    if n.starts_with("vethernet") {
        return false;
    }
    [
        "docker",
        "veth",
        "br-",
        "virbr",
        "vmnet",
        "vboxnet",
        "podman",
        "cni",
        "flannel",
        "vmware network adapter",
        "virtualbox host-only",
    ]
    .iter()
    .any(|p| n.starts_with(p))
}

/// The `M-SEARCH` request.
pub fn msearch(config: &SsdpConfig) -> String {
    format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: {}\r\nMAN: \"ssdp:discover\"\r\nMX: {}\r\nST: {}\r\nUSER-AGENT: vuna UPnP/1.0\r\n\r\n",
        config.target, config.mx, config.search_target
    )
}

/// What an answer to the search says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SsdpResponse {
    pub location: String,
    pub st: String,
    pub usn: String,
    pub server: Option<String>,
}

/// Reads one datagram. `None` when it is not a `200 OK` answer with a `LOCATION`.
pub fn parse_response(datagram: &[u8]) -> Option<SsdpResponse> {
    let text = std::str::from_utf8(datagram).ok()?;
    let mut lines = text.split("\r\n");
    let status = lines.next()?;
    let mut words = status.split_whitespace();
    if !words.next()?.starts_with("HTTP/1.") || words.next()? != "200" {
        return None;
    }
    let mut headers: HashMap<String, String> = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Some(SsdpResponse {
        location: headers.get("location")?.clone(),
        st: headers.get("st").cloned().unwrap_or_default(),
        usn: headers.get("usn").cloned().unwrap_or_default(),
        server: headers.get("server").cloned(),
    })
}

/// A running search. Dropping it stops the questions and the thread.
pub struct Search {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Search {
    /// Opens a socket on each interface, sends the first questions and starts reading answers.
    /// Devices found go to `tx` as [`DiscoveryEvent`]s and into the table that
    /// [`crate::dlna::lookup`] reads.
    pub fn start(config: SsdpConfig, tx: Sender<DiscoveryEvent>) -> Result<Search, String> {
        let sockets = open_sockets(&config).map_err(|e| format!("SSDP cannot start: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("vuna-cast-ssdp".into())
            .spawn({
                let stop = stop.clone();
                move || run(config, sockets, tx, stop)
            })
            .map_err(|e| e.to_string())?;
        Ok(Search {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn interface_ips(config: &SsdpConfig) -> Vec<Ipv4Addr> {
    match &config.interfaces {
        Interfaces::All => list_interfaces().into_iter().map(|i| i.ip).collect(),
        Interfaces::Only(ips) => ips.clone(),
    }
}

fn open_sockets(config: &SsdpConfig) -> io::Result<Vec<(Ipv4Addr, UdpSocket)>> {
    let mut out = Vec::new();
    let mut last_err = None;
    for ip in interface_ips(config) {
        match open_socket(config, ip) {
            Ok(s) => out.push((ip, s)),
            Err(e) => {
                tracing::debug!("SSDP: no socket on {ip}: {e}");
                last_err = Some(e);
            }
        }
    }
    if out.is_empty() {
        return Err(last_err.unwrap_or_else(|| io::Error::other("no usable network interface")));
    }
    Ok(out)
}

fn open_socket(config: &SsdpConfig, ip: Ipv4Addr) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.bind(&SocketAddr::new(ip.into(), 0).into())?;
    if config.target.ip().is_multicast() {
        s.set_multicast_if_v4(&ip)?;
        // UPnP asks for a TTL of 2 on SSDP: the local network and one router.
        s.set_multicast_ttl_v4(2)?;
    }
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(s.into())
}

struct Known {
    udn: String,
    last_seen: Instant,
}

/// How long a LOCATION that failed is left alone.
const RETRY_FAILED: Duration = Duration::from_secs(30);
/// Descriptions fetched at the same time, at most.
const MAX_FETCHES: usize = 8;

fn run(
    config: SsdpConfig,
    sockets: Vec<(Ipv4Addr, UdpSocket)>,
    tx: Sender<DiscoveryEvent>,
    stop: Arc<AtomicBool>,
) {
    let question = msearch(&config);
    let (done_tx, done_rx) = mpsc::channel::<(HttpUrl, Result<DlnaInfo, DescribeError>)>();
    let mut known: HashMap<HttpUrl, Known> = HashMap::new();
    let mut emitted: HashMap<String, crate::discovery::Device> = HashMap::new();
    let mut pending: HashSet<HttpUrl> = HashSet::new();
    let mut failed: HashMap<HttpUrl, Instant> = HashMap::new();
    let mut next_round = Instant::now();
    let mut buf = [0u8; 2048];

    while !stop.load(Ordering::SeqCst) {
        if Instant::now() >= next_round {
            next_round = Instant::now() + config.round_every;
            for n in 0..config.sends_per_round {
                if n > 0 {
                    std::thread::sleep(Duration::from_millis(120));
                }
                for (ip, s) in &sockets {
                    if let Err(e) = s.send_to(question.as_bytes(), config.target) {
                        tracing::debug!("SSDP: cannot send from {ip}: {e}");
                    }
                }
            }
        }

        for (_, s) in &sockets {
            let (n, from) = match s.recv_from(&mut buf) {
                Ok(x) => x,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue;
                }
                Err(_) => continue,
            };
            let Some(url) = accept_answer(&buf[..n], from, &config) else {
                continue;
            };
            if let Some(k) = known.get_mut(&url) {
                k.last_seen = Instant::now();
                continue;
            }
            let recently_failed = failed.get(&url).is_some_and(|t| t.elapsed() < RETRY_FAILED);
            if recently_failed || pending.contains(&url) || pending.len() >= MAX_FETCHES {
                continue;
            }
            pending.insert(url.clone());
            let done = done_tx.clone();
            let timeout = config.describe_timeout;
            let spawned = std::thread::Builder::new()
                .name("vuna-cast-describe".into())
                .spawn({
                    let url = url.clone();
                    move || {
                        let r = desc::describe(&url, timeout);
                        let _ = done.send((url, r));
                    }
                });
            if spawned.is_err() {
                pending.remove(&url);
            }
        }

        while let Ok((url, result)) = done_rx.try_recv() {
            pending.remove(&url);
            match result {
                Ok(info) => {
                    let device = crate::dlna::register(info);
                    known.insert(
                        url,
                        Known {
                            udn: device.id.clone(),
                            last_seen: Instant::now(),
                        },
                    );
                    if emitted.get(&device.id) != Some(&device) {
                        emitted.insert(device.id.clone(), device.clone());
                        if tx.send(DiscoveryEvent::DeviceFound(device)).is_err() {
                            return;
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!("SSDP: a description was not usable: {e}");
                    failed.insert(url, Instant::now());
                }
            }
        }

        let gone: Vec<HttpUrl> = known
            .iter()
            .filter(|(_, k)| k.last_seen.elapsed() > config.lost_after)
            .map(|(u, _)| u.clone())
            .collect();
        for url in gone {
            let Some(k) = known.remove(&url) else {
                continue;
            };
            if !known.values().any(|o| o.udn == k.udn) {
                emitted.remove(&k.udn);
                if tx.send(DiscoveryEvent::DeviceLost(k.udn)).is_err() {
                    return;
                }
            }
        }
    }
}

/// The `LOCATION` of an answer that may be used: a renderer's, on the host it came from.
fn accept_answer(datagram: &[u8], from: SocketAddr, config: &SsdpConfig) -> Option<HttpUrl> {
    let r = parse_response(datagram)?;
    if !r.st.starts_with(RENDERER_PREFIX) && r.st != config.search_target {
        return None;
    }
    check_bindable(from.ip()).ok()?;
    let url = HttpUrl::parse(&r.location)?;
    (url.ip == from.ip()).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: http://192.168.1.20:49152/desc.xml\r\nSERVER: Linux/5.4 UPnP/1.0 Example/1.0\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\nUSN: uuid:abc::urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";

    #[test]
    fn the_search_asks_for_media_renderers() {
        let c = SsdpConfig::multicast();
        let m = msearch(&c);
        assert!(m.starts_with("M-SEARCH * HTTP/1.1\r\n"));
        assert!(m.contains("HOST: 239.255.255.250:1900\r\n"));
        assert!(m.contains("MAN: \"ssdp:discover\"\r\n"));
        assert!(m.contains("ST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n"));
        assert!(m.contains("MX: 2\r\n"));
        assert!(m.ends_with("\r\n\r\n"));
    }

    #[test]
    fn an_answer_is_read_whatever_the_case_of_its_headers() {
        let r = parse_response(ANSWER.as_bytes()).unwrap();
        assert_eq!(r.location, "http://192.168.1.20:49152/desc.xml");
        assert_eq!(r.st, MEDIA_RENDERER);
        assert!(r.usn.starts_with("uuid:abc"));
        assert_eq!(r.server.as_deref(), Some("Linux/5.4 UPnP/1.0 Example/1.0"));
        let lower = ANSWER.replace("LOCATION", "Location").replace("ST:", "st:");
        assert_eq!(parse_response(lower.as_bytes()).unwrap().st, MEDIA_RENDERER);
    }

    #[test]
    fn things_that_are_not_answers_are_ignored() {
        assert!(parse_response(b"").is_none());
        assert!(parse_response(b"M-SEARCH * HTTP/1.1\r\n\r\n").is_none());
        assert!(
            parse_response(b"NOTIFY * HTTP/1.1\r\nLOCATION: http://1.2.3.4/\r\n\r\n").is_none()
        );
        assert!(parse_response(b"HTTP/1.1 500 Err\r\nLOCATION: http://1.2.3.4/\r\n\r\n").is_none());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nST: x\r\n\r\n").is_none());
        assert!(parse_response(&[0xff, 0xfe, 0x00]).is_none());
    }

    #[test]
    fn the_location_must_be_on_the_host_the_answer_came_from() {
        let c = SsdpConfig::multicast();
        let from = |s: &str| -> SocketAddr { s.parse().unwrap() };
        assert!(accept_answer(ANSWER.as_bytes(), from("192.168.1.20:1900"), &c).is_some());
        // Another machine's address in LOCATION.
        assert!(accept_answer(ANSWER.as_bytes(), from("192.168.1.21:1900"), &c).is_none());
        // A public sender, even when it is consistent with itself.
        let public = ANSWER.replace("192.168.1.20", "8.8.8.8");
        assert!(accept_answer(public.as_bytes(), from("8.8.8.8:1900"), &c).is_none());
        // Not a renderer.
        let other = ANSWER.replace("MediaRenderer", "MediaServer");
        assert!(accept_answer(other.as_bytes(), from("192.168.1.20:1900"), &c).is_none());
        // A name instead of an address.
        let named = ANSWER.replace("192.168.1.20", "tv.local");
        assert!(accept_answer(named.as_bytes(), from("192.168.1.20:1900"), &c).is_none());
    }

    #[test]
    #[should_panic(expected = "multicast")]
    fn a_unicast_search_refuses_the_multicast_group() {
        let _ = SsdpConfig::unicast(SocketAddr::V4(SSDP_GROUP), Ipv4Addr::LOCALHOST);
    }

    #[test]
    fn virtual_interfaces_are_skipped_by_name() {
        for n in [
            "docker0", "veth12ab", "br-1a2b", "virbr0", "vmnet8", "vboxnet0",
        ] {
            assert!(is_virtual_name(n), "{n}");
        }
        for n in [
            "eth0",
            "wlan0",
            "en0",
            "Wi-Fi",
            "enp3s0",
            "vEthernet (External)",
        ] {
            assert!(!is_virtual_name(n), "{n}");
        }
    }

    #[test]
    fn the_interface_list_never_has_loopback_or_public_addresses() {
        for i in list_interfaces() {
            assert!(!i.ip.is_loopback());
            assert!(i.ip.is_private() || i.ip.is_link_local());
        }
    }
}
