//! Finding Cast devices on the local network with mDNS (`_googlecast._tcp.local`).
//!
//! Nothing here runs until [`Discovery::start`] is called, which the app does only when the user
//! opens the device list (design 4.1). Dropping the [`Discovery`] stops the queries. The query
//! goes out on every network interface; tests therefore never start it, they test
//! [`device_from_service`], the part that turns an answer into a [`Device`].

use crate::receiver::ReceiverKind;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

/// The mDNS service type of Google Cast.
pub const CAST_SERVICE: &str = "_googlecast._tcp.local.";

/// A device that can be sent to.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Stable across restarts (the `id` of the TXT record, the device's UUID).
    pub id: String,
    /// What the owner named it (`fn`), else the mDNS instance name.
    pub name: String,
    pub kind: ReceiverKind,
    /// `md`: "Chromecast", "Chromecast Ultra", "Google TV Streamer", "Nest Hub" ...
    pub model: Option<String>,
    pub addrs: Vec<IpAddr>,
    pub port: u16,
}

impl Device {
    /// The address to connect to: IPv4 first (a private IPv6 link local one needs a scope id).
    pub fn preferred_address(&self) -> Option<IpAddr> {
        self.addrs
            .iter()
            .find(|a| a.is_ipv4())
            .or_else(|| {
                self.addrs
                    .iter()
                    .find(|a| matches!(a, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) != 0xfe80))
            })
            .copied()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiscoveryEvent {
    /// New, or its address or name changed.
    DeviceFound(Device),
    /// The device said goodbye or its record expired. The value is [`Device::id`].
    DeviceLost(String),
}

/// A running search. Dropping it shuts the mDNS daemon down.
pub struct Discovery {
    daemon: ServiceDaemon,
    thread: Option<JoinHandle<()>>,
}

impl Discovery {
    /// Starts asking the network for Cast devices and returns the stream of answers. Call it when
    /// the user presses the device button, not before.
    pub fn start() -> Result<(Discovery, Receiver<DiscoveryEvent>), String> {
        let daemon = ServiceDaemon::new().map_err(|e| format!("mDNS cannot start: {e}"))?;
        Discovery::start_with(daemon)
    }

    /// [`Discovery::start`] on a daemon the caller made, for example one limited to some
    /// interfaces.
    pub fn start_with(
        daemon: ServiceDaemon,
    ) -> Result<(Discovery, Receiver<DiscoveryEvent>), String> {
        let events = daemon
            .browse(CAST_SERVICE)
            .map_err(|e| format!("mDNS browse failed: {e}"))?;
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("vuna-cast-mdns".into())
            .spawn(move || forward(events, tx))
            .map_err(|e| e.to_string())?;
        Ok((
            Discovery {
                daemon,
                thread: Some(thread),
            },
            rx,
        ))
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(CAST_SERVICE);
        let _ = self.daemon.shutdown();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn forward(events: mdns_sd::Receiver<ServiceEvent>, tx: Sender<DiscoveryEvent>) {
    // The mDNS record name to the device id, so a removal (which names only the record) can say
    // which device is gone.
    let mut names: HashMap<String, String> = HashMap::new();
    loop {
        let event = match events.recv_timeout(Duration::from_millis(500)) {
            Ok(e) => e,
            Err(mdns_sd::RecvTimeoutError::Timeout) => continue,
            Err(_) => return,
        };
        let out = match event {
            ServiceEvent::ServiceResolved(info) => {
                let addrs: Vec<IpAddr> = info
                    .get_addresses()
                    .iter()
                    .map(|a| a.to_ip_addr())
                    .collect();
                let props = info.get_properties();
                let txt = |k: &str| props.get_property_val_str(k).map(str::to_owned);
                device_from_service(&info.fullname, info.port, &addrs, &txt).map(|d| {
                    names.insert(info.fullname.clone(), d.id.clone());
                    DiscoveryEvent::DeviceFound(d)
                })
            }
            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                names.remove(&fullname).map(DiscoveryEvent::DeviceLost)
            }
            _ => None,
        };
        if let Some(ev) = out
            && tx.send(ev).is_err()
        {
            return;
        }
    }
}

/// Turns what mDNS resolved into a [`Device`]. `txt` reads a key of the TXT record. `None` when
/// there is no address or the record is not a Cast device's.
///
/// The TXT keys of Google Cast: `id` (UUID), `fn` (friendly name), `md` (model), `ca` (capability
/// bits, not used).
pub fn device_from_service(
    fullname: &str,
    port: u16,
    addrs: &[IpAddr],
    txt: &dyn Fn(&str) -> Option<String>,
) -> Option<Device> {
    if addrs.is_empty() || port == 0 {
        return None;
    }
    let instance = fullname.split("._googlecast").next().unwrap_or(fullname);
    let id = txt("id")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| instance.to_string());
    let name = txt("fn")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| instance.to_string());
    let mut addrs = addrs.to_vec();
    addrs.sort();
    Some(Device {
        id,
        name,
        kind: ReceiverKind::Cast,
        model: txt("md").filter(|s| !s.is_empty()),
        addrs,
        port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn txt(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn reads_a_chromecast_record() {
        let t = txt(&[
            ("id", "abc123"),
            ("fn", "Living room"),
            ("md", "Chromecast Ultra"),
        ]);
        let d = device_from_service(
            "Chromecast-Ultra-abc123._googlecast._tcp.local.",
            8009,
            &["192.168.1.20".parse().unwrap()],
            &t,
        )
        .unwrap();
        assert_eq!(d.id, "abc123");
        assert_eq!(d.name, "Living room");
        assert_eq!(d.model.as_deref(), Some("Chromecast Ultra"));
        assert_eq!(d.kind, ReceiverKind::Cast);
        assert_eq!(d.preferred_address(), Some("192.168.1.20".parse().unwrap()));
    }

    #[test]
    fn falls_back_to_the_instance_name_and_skips_empty_records() {
        let none = txt(&[]);
        let d = device_from_service(
            "Foo._googlecast._tcp.local.",
            8009,
            &["10.0.0.2".parse().unwrap()],
            &none,
        )
        .unwrap();
        assert_eq!((d.id.as_str(), d.name.as_str()), ("Foo", "Foo"));
        assert!(d.model.is_none());
        assert!(device_from_service("Foo._googlecast._tcp.local.", 8009, &[], &none).is_none());
        assert!(
            device_from_service(
                "Foo._googlecast._tcp.local.",
                0,
                &["10.0.0.2".parse().unwrap()],
                &none
            )
            .is_none()
        );
    }

    #[test]
    fn prefers_ipv4_and_never_a_link_local_ipv6() {
        let none = txt(&[]);
        let addrs: Vec<IpAddr> = vec!["fe80::1".parse().unwrap(), "192.168.0.9".parse().unwrap()];
        let d = device_from_service("X._googlecast._tcp.local.", 8009, &addrs, &none).unwrap();
        assert_eq!(d.preferred_address(), Some("192.168.0.9".parse().unwrap()));
        let only6: Vec<IpAddr> = vec!["fe80::1".parse().unwrap()];
        let d = device_from_service("X._googlecast._tcp.local.", 8009, &only6, &none).unwrap();
        assert_eq!(d.preferred_address(), None);
    }
}
