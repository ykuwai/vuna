//! The search for devices, alive only while the device list is open (design 4.1): nothing asks
//! the network before the button is pressed, and closing the list drops the search.
//!
//! Development and tests have a way out of the network. A build with the `cast-fake` feature
//! never starts the real search: with `VUNA_CAST_FAKE` set it lists pretend devices on loopback
//! (a Cast receiver in this process), and without it the list stays empty. A release build has
//! no such feature and no such variable.

use std::time::{Duration, Instant};
use vuna_cast::{Device, Discovery, DiscoveryEvent};

#[cfg(feature = "cast-fake")]
mod fake;

/// A running search and what it has found so far.
pub struct Finder {
    started: Instant,
    devices: Vec<Device>,
    source: Source,
}

enum Source {
    Network {
        // Dropping it stops the mDNS queries.
        _discovery: Discovery,
        events: std::sync::mpsc::Receiver<DiscoveryEvent>,
    },
    /// Nothing is asked of any network (a build for development only).
    #[cfg(feature = "cast-fake")]
    Pretend(fake::Pretend),
}

impl Finder {
    /// Starts looking. This is the only place the app asks the network for devices.
    pub fn start() -> Result<Finder, String> {
        #[cfg(feature = "cast-fake")]
        {
            // A build that has the pretend device never reaches the real network by accident.
            if std::env::var_os(super::FAKE_ENV).is_some_and(|v| v != "real") {
                return Ok(Finder {
                    started: Instant::now(),
                    devices: Vec::new(),
                    source: Source::Pretend(fake::Pretend::new(
                        &std::env::var(super::FAKE_ENV).unwrap_or_default(),
                    )),
                });
            }
            if std::env::var_os(super::FAKE_ENV).is_none() {
                return Err(format!(
                    "this build only lists pretend devices: set {}",
                    super::FAKE_ENV
                ));
            }
        }
        let (discovery, events) = Discovery::start()?;
        Ok(Finder {
            started: Instant::now(),
            devices: Vec::new(),
            source: Source::Network {
                _discovery: discovery,
                events,
            },
        })
    }

    /// Takes in what was found since the last call. Whether the list changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        match &mut self.source {
            Source::Network { events, .. } => {
                while let Ok(event) = events.try_recv() {
                    changed |= apply(&mut self.devices, event);
                }
            }
            #[cfg(feature = "cast-fake")]
            Source::Pretend(p) => {
                for event in p.due(self.started.elapsed()) {
                    changed |= apply(&mut self.devices, event);
                }
            }
        }
        changed
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// Puts one answer in the list. Whether the list changed.
fn apply(devices: &mut Vec<Device>, event: DiscoveryEvent) -> bool {
    match event {
        DiscoveryEvent::DeviceFound(d) => match devices.iter_mut().find(|x| x.id == d.id) {
            Some(known) if *known == d => false,
            Some(known) => {
                *known = d;
                true
            }
            None => {
                devices.push(d);
                true
            }
        },
        DiscoveryEvent::DeviceLost(id) => {
            let before = devices.len();
            devices.retain(|d| d.id != id);
            devices.len() != before
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_cast::ReceiverKind;

    fn device(id: &str, port: u16) -> Device {
        Device {
            id: id.into(),
            name: id.into(),
            kind: ReceiverKind::Cast,
            model: None,
            addrs: vec!["192.168.1.9".parse().unwrap()],
            port,
        }
    }

    #[test]
    fn answers_make_the_list() {
        let mut list = Vec::new();
        assert!(apply(
            &mut list,
            DiscoveryEvent::DeviceFound(device("a", 8009))
        ));
        assert!(apply(
            &mut list,
            DiscoveryEvent::DeviceFound(device("b", 8009))
        ));
        // The same record again changes nothing; a new address replaces the old.
        assert!(!apply(
            &mut list,
            DiscoveryEvent::DeviceFound(device("a", 8009))
        ));
        assert!(apply(
            &mut list,
            DiscoveryEvent::DeviceFound(device("a", 8010))
        ));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].port, 8010);
        assert!(apply(&mut list, DiscoveryEvent::DeviceLost("a".into())));
        assert!(!apply(&mut list, DiscoveryEvent::DeviceLost("a".into())));
        assert_eq!(list.len(), 1);
    }
}
