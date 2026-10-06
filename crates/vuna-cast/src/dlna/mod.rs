//! DLNA (UPnP AV): vuna as the controller that sends a file to a renderer (a TV, a recorder, an
//! AV amplifier, a Fire TV with a receiver app).
//!
//! | Need | Item |
//! |---|---|
//! | Ask the network for renderers, only when the user asks | [`Search`], [`SsdpConfig`] (or [`crate::Discovery`]) |
//! | Read a device description | [`describe`], [`parse_description`], [`DlnaInfo`] |
//! | Control one renderer | [`DlnaReceiver`] through the [`crate::Receiver`] trait |
//! | What a renderer plays and needs | [`DlnaProfile`] |
//! | The metadata of a send | [`didl::build`] |
//!
//! The pieces are small and written here (design `design-cast.md`, chapter 3): SSDP over
//! sockets bound to one interface each, a plain HTTP client, SOAP, DIDL-Lite, and XML read
//! with quick-xml. Nothing here opens a socket until a search or a receiver is started.
//!
//! The list of devices in the app is [`crate::Device`], the same for every protocol. What a
//! DLNA device needs beyond it (its control URLs) is kept in a table by the UDN, which
//! [`register`] fills and [`lookup`] reads; a search fills it as it finds devices.

pub mod desc;
pub mod didl;
pub mod http;
pub mod profile;
pub mod receiver;
pub mod soap;
pub mod ssdp;
pub mod xml;

pub use desc::{DescribeError, DlnaInfo, ServiceInfo, describe, parse_description};
pub use profile::DlnaProfile;
pub use receiver::{DlnaHints, DlnaReceiver, DlnaTiming};
pub use ssdp::{InterfaceInfo, Interfaces, Search, SsdpConfig, list_interfaces};

use crate::discovery::Device;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

fn table() -> &'static Mutex<HashMap<String, Arc<DlnaInfo>>> {
    static TABLE: OnceLock<Mutex<HashMap<String, Arc<DlnaInfo>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

/// Remembers a device so that a send can find its control URLs from the [`Device`] alone, and
/// returns the entry for the device list.
pub fn register(info: DlnaInfo) -> Device {
    let device = info.to_device();
    table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(info.udn.clone(), Arc::new(info));
    device
}

/// The DLNA details of a device found earlier, by [`Device::id`].
pub fn lookup(id: &str) -> Option<Arc<DlnaInfo>> {
    table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned()
}
