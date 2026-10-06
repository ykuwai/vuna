//! Pretend devices for the app's own tests and for looking at the screens (feature `cast-fake`).
//! They are Cast receivers inside this process on 127.0.0.1, so a send really runs the whole
//! path (the HTTP server, the protocol, the fetches) without a packet leaving this computer.
//!
//! `VUNA_CAST_FAKE` is a list of words separated by commas or spaces:
//! `1` the usual device, `short` a video that lasts 6 seconds on it (to see it end), `len=20` one
//! that lasts that many seconds (the real device learns it from the file), `refuse` a second
//! device that turns down every video, `none` no device at all.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use vuna_cast::fake::{Behavior, FakeCast};
use vuna_cast::{Device, DiscoveryEvent, ReceiverKind};

/// The pretend devices live as long as the process, so a second look at the list shows the same
/// ones and a send that is running is not cut off when the list closes.
fn alive() -> &'static Mutex<Vec<(String, FakeCast, Device)>> {
    static ALIVE: OnceLock<Mutex<Vec<(String, FakeCast, Device)>>> = OnceLock::new();
    ALIVE.get_or_init(Mutex::default)
}

/// How long after the search starts each device is announced, so the list is seen searching.
const ANNOUNCE_AFTER: Duration = Duration::from_millis(1400);

pub struct Pretend {
    /// Devices not yet announced, with when.
    waiting: Vec<(Duration, Device)>,
}

fn device(id: &str, name: &str, model: Option<&str>, port: u16) -> Device {
    Device {
        id: id.into(),
        name: name.into(),
        kind: ReceiverKind::Cast,
        model: model.map(str::to_owned),
        addrs: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        port,
    }
}

impl Pretend {
    pub fn new(words: &str) -> Pretend {
        let words: Vec<&str> = words.split([',', ' ']).filter(|w| !w.is_empty()).collect();
        let seconds = words
            .iter()
            .find_map(|w| w.strip_prefix("len=").and_then(|n| n.parse::<f64>().ok()))
            .unwrap_or(if words.contains(&"short") { 6.0 } else { 120.0 });
        if words.contains(&"none") {
            return Pretend {
                waiting: Vec::new(),
            };
        }
        let mut all = alive().lock().unwrap();
        if all.is_empty() {
            let usual = FakeCast::start_with(Behavior {
                duration: seconds,
                ..Behavior::default()
            });
            let d = device(
                "fake-living-room",
                "Living room",
                Some("Chromecast"),
                usual.addr().port(),
            );
            all.push(("usual".into(), usual, d));
            if words.contains(&"refuse") {
                let refusing = FakeCast::start_with(Behavior {
                    reject_load: true,
                    ..Behavior::default()
                });
                let d = device("fake-bedroom", "Bedroom TV", None, refusing.addr().port());
                all.push(("refuse".into(), refusing, d));
            }
        }
        let waiting = all
            .iter()
            .enumerate()
            .map(|(i, (_, _, d))| {
                (
                    ANNOUNCE_AFTER + Duration::from_millis(500) * i as u32,
                    d.clone(),
                )
            })
            .collect();
        Pretend { waiting }
    }

    /// The announcements that are due by now.
    pub fn due(&mut self, elapsed: Duration) -> Vec<DiscoveryEvent> {
        let mut out = Vec::new();
        self.waiting.retain(|(at, d)| {
            if *at <= elapsed {
                out.push(DiscoveryEvent::DeviceFound(d.clone()));
                false
            } else {
                true
            }
        });
        out
    }
}
