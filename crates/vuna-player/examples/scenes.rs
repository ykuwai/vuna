//! Runs the scene detector on files given on the command line and prints its trace
//! (`VUNA_SCENE_TRACE`, D-100). Used by `cargo xtask scenes <file>...`. It reads the files and
//! nothing else: no library, no settings, nothing is written.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use vuna_player::{SceneDetector, SceneEvent};

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: cargo xtask scenes <video file>...");
        std::process::exit(2);
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "vuna_player::scene=info",
        ))
        .with_target(false)
        .with_ansi(false)
        .without_time()
        .init();
    for file in files {
        scan(Path::new(&file));
    }
}

fn scan(path: &Path) {
    let started = Instant::now();
    let (tx, rx) = mpsc::channel();
    let detector = match SceneDetector::start(path, move |e| {
        let _ = tx.send(e);
    }) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{}: cannot start: {e}", path.display());
            return;
        }
    };
    let mut cuts = Vec::new();
    let mut progress = 0.0;
    let mut last_report = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_secs(3600)) {
            Ok(SceneEvent::Cut(t)) => cuts.push(t),
            Ok(SceneEvent::Progress(p)) => {
                progress = p;
                if last_report.elapsed() >= Duration::from_secs(5) && p < 1.0 {
                    eprintln!(
                        "  {:.0}% after {:.1} s",
                        p * 100.0,
                        started.elapsed().as_secs_f64()
                    );
                    last_report = Instant::now();
                }
            }
            Ok(SceneEvent::Done) => break,
            Err(_) => {
                eprintln!("{}: gave up waiting", path.display());
                break;
            }
        }
    }
    drop(detector);
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let state = if progress >= 1.0 {
        "completed"
    } else {
        "NOT completed (the app would keep the old chapters)"
    };
    println!(
        "{name}: {state} in {:.2} s, {} chapter starts after 0: {cuts:.1?}",
        started.elapsed().as_secs_f64(),
        cuts.len()
    );
}
