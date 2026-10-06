//! The whole send against the in-process fake Cast device, on loopback only. Nothing leaves this
//! computer.
//!
//! ```text
//! cargo run -p vuna-cast --features fake --example loopback_demo -- <video file>
//! ```

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::Duration;
use vuna_cast::fake::FakeCast;
use vuna_cast::{CastSession, Device, Receiver, ReceiverKind, SessionOptions, SessionSlot};
use vuna_videoedit::Ffmpeg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let file: PathBuf = std::env::args()
        .nth(1)
        .ok_or("usage: loopback_demo <video file>")?
        .into();
    let ffmpeg = Ffmpeg::locate(None)?;
    let fake = FakeCast::start();
    let device = Device {
        id: "fake".into(),
        name: "Fake Chromecast".into(),
        kind: ReceiverKind::Cast,
        model: Some("Chromecast".into()),
        addrs: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        port: fake.addr().port(),
    };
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
    send.receiver().pause()?;
    println!("{:?}", send.receiver().status());
    println!("server saw {:?}", send.server().stats());
    for event in fake.log() {
        println!("device log {event:?}");
    }
    Ok(())
}
