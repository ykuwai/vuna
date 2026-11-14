//! Standalone benchmark of folder thumbnail prefetch budgets, using the existing player.
//! Generate 256 synthetic quarter-second MKVs (320x180, 8 fps, GOP 2) named clip-000.mkv
//! through clip-255.mkv, then pass their directory as the only argument. Compile against
//! the workspace's existing vuna_player rlib; see docs/performance-wheel.md.
//! This measures decoding a visible window plus its near prefetch, without PNG caching,
//! length probes, far/background work or the UI. It is not an end-to-end page benchmark.

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap());
    for near in [96usize, 24, 24, 96] {
        let mut jobs: Vec<_> = (0..256usize)
            .filter_map(|row| {
                let distance = if row < 100 {
                    100 - row
                } else if row >= 130 {
                    row + 1 - 130
                } else {
                    0
                };
                (distance <= near).then_some((distance, row))
            })
            .collect();
        jobs.sort();
        let cursor = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        let began = Instant::now();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let (jobs, cursor, done, tx, dir) = (&jobs, &cursor, &done, tx.clone(), &dir);
                scope.spawn(move || {
                    loop {
                        let i = cursor.fetch_add(1, Ordering::Relaxed);
                        let Some((_, row)) = jobs.get(i) else {
                            break;
                        };
                        let (frame_tx, frame_rx) = mpsc::channel();
                        let thumb = vuna_player::Thumbnailer::new(
                            &dir.join(format!("clip-{row:03}.mkv")),
                            480,
                            move |f| {
                                let _ = frame_tx.send(f);
                            },
                        )
                        .unwrap();
                        thumb.request(0.0);
                        let frame = frame_rx.recv_timeout(Duration::from_secs(12)).unwrap();
                        assert_eq!(frame.width, 480);
                        drop(thumb);
                        if (100..130).contains(row) && done.fetch_add(1, Ordering::AcqRel) + 1 == 30
                        {
                            tx.send(began.elapsed()).unwrap();
                        }
                    }
                });
            }
        });
        println!(
            "near={near} jobs={} first30_ms={} near_total_ms={}",
            jobs.len(),
            rx.recv().unwrap().as_millis(),
            began.elapsed().as_millis()
        );
    }
}
