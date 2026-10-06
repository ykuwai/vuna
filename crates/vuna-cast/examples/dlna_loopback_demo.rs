//! The whole DLNA send against the in-process fake renderer, on loopback only: a unicast
//! `M-SEARCH` to the fake's own socket, the description and SOAP over HTTP, a renderer that
//! really fetches the URL with `Range`. Nothing leaves this computer, and no multicast packet
//! is sent.
//!
//! ```text
//! cargo run -p vuna-cast --features fake --example dlna_loopback_demo -- <video file>
//! ```

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::Duration;
use vuna_cast::fake::FakeDmr;
use vuna_cast::{
    CastSession, Discovery, DiscoveryEvent, DiscoveryOptions, Receiver, SessionOptions,
    SessionSlot, SsdpConfig,
};
use vuna_videoedit::Ffmpeg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file: PathBuf = std::env::args()
        .nth(1)
        .ok_or("usage: dlna_loopback_demo <video file>")?
        .into();
    let ffmpeg = Ffmpeg::locate(None)?;
    let fake = FakeDmr::start();

    // The question goes to the fake's socket, not to the network.
    let config = SsdpConfig::unicast(fake.ssdp_addr(), Ipv4Addr::LOCALHOST);
    let (discovery, events) = Discovery::start_options(DiscoveryOptions {
        cast: false,
        dlna: Some(config),
    })?;
    let DiscoveryEvent::DeviceFound(device) = events.recv_timeout(Duration::from_secs(5))? else {
        return Err("no device".into());
    };
    drop(discovery);
    println!("found {} ({:?})", device.name, device.kind);

    let options = SessionOptions {
        bind: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        ..SessionOptions::default()
    };
    let slot = SessionSlot::new();
    let mut send = CastSession::start(&slot, &device, &file, 0.0, &ffmpeg, &options, &mut |_| {})?;
    println!("decision {:?}", send.decision());
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(500));
        println!("{:?}", send.receiver().status());
    }
    send.receiver().seek(5.0)?;
    send.receiver().set_volume(0.4)?;
    std::thread::sleep(Duration::from_millis(300));
    println!("{:?}", send.receiver().status());
    println!("server saw {:?}", send.server().stats());
    for event in fake.log() {
        // The log holds the URL with its token, so only the kinds are printed.
        match event {
            vuna_cast::fake::DmrEvent::SetUri { .. } => println!("device log SetUri"),
            other => println!("device log {other:?}"),
        }
    }
    Ok(())
}
