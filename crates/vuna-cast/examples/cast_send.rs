//! Sends one file to a Chromecast on the local network and prints what the device reports.
//!
//! ```text
//! cargo run -p vuna-cast --example cast_send -- <file> [device name]
//! ```
//!
//! This asks the network for Cast devices (mDNS on every interface) and opens an HTTP server on
//! the interface that reaches the one you pick, so run it on your own network only. It is the
//! sequence the app's device button follows: discover when asked, pick, send, read the status.
//! `VUNA_LOG=vuna_cast=info` shows the access log of the media server (without the token).
//! `VUNA_SECS=15` stops the send after 15 seconds; `VUNA_TRANSCODE=always` re-encodes the file.

use std::path::PathBuf;
use std::time::{Duration, Instant};
use vuna_cast::{
    CastSession, Discovery, DiscoveryEvent, PlayState, Receiver, SessionOptions, SessionSlot,
    Transcoding,
};
use vuna_videoedit::Ffmpeg;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let file: PathBuf = args
        .next()
        .ok_or("usage: cast_send <file> [device name]")?
        .into();
    let wanted = args.next();
    let ffmpeg = Ffmpeg::locate(None)?;

    // Discovery runs only now, because the user asked to send.
    let (discovery, events) = Discovery::start()?;
    println!("looking for devices for 5 seconds ...");
    let mut found = Vec::new();
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Ok(DiscoveryEvent::DeviceFound(d)) = events.recv_timeout(Duration::from_millis(200))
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
    drop(discovery);
    let device = found
        .into_iter()
        .find(|d| wanted.as_deref().is_none_or(|w| d.name.contains(w)))
        .ok_or("no matching device")?;

    let slot = SessionSlot::global();
    let mut send = CastSession::start(
        &slot,
        &device,
        &file,
        0.0,
        &ffmpeg,
        &SessionOptions {
            transcoding: match std::env::var("VUNA_TRANSCODE").as_deref() {
                Ok("always") => Transcoding::Always,
                _ => Transcoding::Needed,
            },
            ..SessionOptions::default()
        },
        &mut |p| println!("preparing {:.0}%", p * 100.0),
    )?;
    println!("sent to {}", device.name);
    let limit = std::env::var("VUNA_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs);
    let began = Instant::now();
    loop {
        if limit.is_some_and(|l| began.elapsed() >= l) {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
        let s = send.receiver().status();
        println!("{:?} {:.1} / {:?}", s.state, s.position, s.duration);
        for e in send.take_events() {
            println!("event {e:?}");
        }
        if matches!(
            s.state,
            PlayState::Ended | PlayState::Failed | PlayState::Disconnected
        ) {
            break;
        }
    }
    send.receiver().stop()?;
    Ok(())
}
