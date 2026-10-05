//! Times how long a seek-bar thumbnailer takes on each file: `cargo run --release -p vuna-player
//! --example thumbtime -- <seconds> <file>...`. It prints the time to the first frame at
//! `<seconds>` and a second frame from the same open file (the cost the cache saves).

use std::sync::mpsc;
use std::time::{Duration, Instant};
use vuna_player::Thumbnailer;

fn main() {
    let mut args = std::env::args().skip(1);
    let at: f64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(5.0);
    for file in args {
        let started = Instant::now();
        let (tx, rx) = mpsc::channel();
        let Ok(thumbnailer) = Thumbnailer::new(file.as_ref(), 480, move |t| {
            let _ = tx.send(t);
        }) else {
            println!("{file}: cannot start");
            continue;
        };
        thumbnailer.request(at);
        let first = rx.recv_timeout(Duration::from_secs(120));
        let took = started.elapsed();
        match first {
            Ok(t) => println!(
                "{file}: frame {}x{} at {:.2}s after {:?}",
                t.width, t.height, t.actual, took
            ),
            Err(_) => println!("{file}: no frame after {took:?}"),
        }
    }
}
