//! Sends one file to a DLNA renderer (a TV, a recorder, a Fire TV with a receiver app) on the
//! local network and prints what the device reports.
//!
//! ```text
//! cargo run -p vuna-cast --example dlna_send -- <file> [device name]
//! ```
//!
//! This sends an SSDP `M-SEARCH` to the multicast group on every private interface and opens an
//! HTTP server on the interface that reaches the device you pick, so run it on your own network
//! only. It is the sequence the app's device button follows: discover when asked (one stream
//! for Cast and DLNA devices, DLNA ones have `kind == Dlna`), pick, send with `CastSession`
//! (which chooses mp4 or mkv, adds the DLNA headers and the DIDL-Lite metadata), then read the
//! status once a second. `VUNA_LOG=vuna_cast=info` shows the access log of the media server.
//!
//! Choosing the network. `SsdpConfig::multicast()` asks from every suitable interface; set
//! `config.interfaces = Interfaces::Only(vec![ip])` to ask from one, and
//! `vuna_cast::dlna::list_interfaces()` lists the choices for a picker.
//!
//! What differs from renderer to renderer (the `DlnaProfile`): whether an mkv may be sent
//! as it is, whether `DLNA.ORG_PN` is sent, whether the vendor subtitle tags are added. They
//! start cautious and are meant to be set per device after trying it.

use std::path::PathBuf;
use std::time::{Duration, Instant};
use vuna_cast::dlna::{Interfaces, SsdpConfig, list_interfaces};
use vuna_cast::{
    CastSession, Discovery, DiscoveryEvent, DiscoveryOptions, PlayState, Receiver, ReceiverKind,
    SessionOptions, SessionSlot,
};
use vuna_videoedit::Ffmpeg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let file: PathBuf = args
        .next()
        .ok_or("usage: dlna_send <file> [device name]")?
        .into();
    let wanted = args.next();
    let ffmpeg = Ffmpeg::locate(None)?;

    for i in list_interfaces() {
        println!("interface {} {}", i.name, i.ip);
    }
    // Only DLNA here; `DiscoveryOptions::default()` asks for Cast devices too.
    let mut config = SsdpConfig::multicast();
    config.interfaces = Interfaces::All;
    let (discovery, events) = Discovery::start_options(DiscoveryOptions {
        cast: false,
        dlna: Some(config),
    })?;
    println!("looking for renderers for 6 seconds ...");
    let mut found = Vec::new();
    let end = Instant::now() + Duration::from_secs(6);
    while Instant::now() < end {
        if let Ok(DiscoveryEvent::DeviceFound(d)) = events.recv_timeout(Duration::from_millis(200))
            && d.kind == ReceiverKind::Dlna
        {
            println!(
                "  {} ({}) {:?}",
                d.name,
                d.model.as_deref().unwrap_or("?"),
                d.addrs
            );
            found.push(d);
        }
    }
    // The device keeps being known after the search stops; its control URLs are in a table.
    drop(discovery);
    let device = found
        .into_iter()
        .find(|d| wanted.as_deref().is_none_or(|w| d.name.contains(w)))
        .ok_or("no matching renderer")?;

    let slot = SessionSlot::global();
    let mut send = CastSession::start(
        &slot,
        &device,
        &file,
        0.0,
        &ffmpeg,
        &SessionOptions::default(),
        &mut |p| println!("preparing {:.0}%", p * 100.0),
    )?;
    println!("sent to {} ({:?})", device.name, send.decision());
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let s = send.receiver().status();
        println!(
            "{:?} {:.1} / {:?} volume {:.2}",
            s.state, s.position, s.duration, s.volume
        );
        for e in send.take_events() {
            println!("event {e:?}");
        }
        if matches!(
            s.state,
            PlayState::Ended | PlayState::Failed | PlayState::Disconnected | PlayState::Idle
        ) {
            break;
        }
    }
    send.receiver().stop()?;
    Ok(())
}
