//! The photo viewer's engine (D-116): everything between a photo tab and the pixels it shows,
//! apart from the window itself.
//!
//! Pictures are decoded by a few threads of the process, for whichever window asked, fitted to a
//! texture a little larger than the window needs (see `geometry::texture_box`), and kept in one
//! cache with a byte budget. A window says which pictures it wants (the one on screen, then its
//! neighbours) and the board drops what it wanted before. The pixels travel as
//! `SharedPixelBuffer`s and the window makes `slint::Image`s of them on its own thread.
//!
//! The zoom and pan math, the schedule, the cache, the job board and the animation clock are
//! pure and have tests of their own. This file is the glue: the shared state and the threads.

mod board;
mod cache;
mod clock;
pub mod geometry;
pub mod load;
mod schedule;
pub mod session;

pub use board::{Job, Lane};
pub use clock::Clock;
pub use schedule::{position_text, preload_order, step};
pub use session::Session;

use crate::AppWindow;
use crate::sync::MutexExt;
use board::Board;
use cache::Cache;
use load::{Key, Output, Shared};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use vuna_image::CancelToken;

/// Pixels the cache holds, in bytes. A 4K window's texture is about 33 MB, so this is a dozen
/// of those, or a few pieces and animations. One picture larger than this still stays while it
/// is the newest.
pub const CACHE_BUDGET: usize = 400 << 20;

/// The long side of a texture the window system can be expected to take (OpenGL guarantees
/// 2048 on old hardware, 8192 is within what every GPU of the last ten years does).
pub const TEXTURE_EDGE: u32 = 8192;

/// The most pixels one texture has (96 MB as RGBA).
pub const TEXTURE_PIXELS: u64 = 24_000_000;

/// What the board remembers of whom to tell when a job is over.
pub struct Notify {
    ui: slint::Weak<AppWindow>,
}

/// The state every window shares: the queue, the threads' wake-up, the cache.
pub struct Engine {
    board: Mutex<Board<Key, Notify>>,
    ready: Condvar,
    cache: Mutex<Cache<Key, Shared>>,
    started: AtomicBool,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// The engine, with its threads started on first use.
pub fn engine() -> &'static Engine {
    let e = ENGINE.get_or_init(|| Engine {
        board: Mutex::new(Board::default()),
        ready: Condvar::new(),
        cache: Mutex::new(Cache::new(CACHE_BUDGET)),
        started: AtomicBool::new(false),
    });
    if !e.started.swap(true, Ordering::AcqRel) {
        // One thread for the quick jobs, so the camera's thumbnail never waits behind a decode,
        // and two for the pictures.
        let lanes: [&'static [Lane]; 3] =
            [&[Lane::Quick], &[Lane::Main], &[Lane::Main, Lane::Quick]];
        for (i, lanes) in lanes.into_iter().enumerate() {
            let started = crate::spawn::named(&format!("vuna-photo-{i}"), move || worker(lanes));
            if !started {
                tracing::warn!("photo viewer thread {i} not started");
            }
        }
    }
    e
}

fn worker(lanes: &'static [Lane]) {
    let e = engine();
    loop {
        let (owner, job) = {
            let mut board = e.board.locked();
            loop {
                if let Some(next) = board.next(lanes) {
                    break next;
                }
                board = e.ready.wait(board).unwrap_or_else(|p| p.into_inner());
            }
        };
        let key = job.key.clone();
        if !e.cache.locked().contains(&key) {
            // An eject waits for this read to end (see `volumes::pending_work`).
            let _reading = crate::volumes::read_guard(&key.path);
            let cancel = job.cancel.clone();
            // A decoder that panics on a damaged file must not take the thread, or the app,
            // with it: the picture is reported as damaged.
            let out =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load::run(&key, &cancel)))
                    .unwrap_or_else(|_| {
                        tracing::warn!("decoder panicked on {}", key.path.display());
                        Some(Output::Failed(load::Failure {
                            kind: load::FailKind::Damaged,
                            detail: "the decoder gave up".into(),
                        }))
                    });
            if let Some(out) = out {
                let bytes = out.bytes();
                e.cache.locked().insert(key.clone(), Arc::new(out), bytes);
            }
        }
        e.board.locked().finish(owner, &key);
        crate::app::notify::tick(&job.payload.ui);
    }
}

impl Engine {
    /// Window `owner` (a tab id) wants these jobs now, most urgent first, and nothing else.
    /// What is in the cache already is not asked for again.
    pub fn want(&self, owner: u32, ui: &slint::Weak<AppWindow>, keys: &[(Key, Lane)]) {
        let jobs: Vec<Job<Key, Notify>> = {
            let mut cache = self.cache.locked();
            keys.iter()
                .filter(|(k, _)| {
                    // A picture that could not be read is tried again when asked for (the
                    // volume may be back); other failures stay, the file would fail again.
                    if matches!(
                        cache.get(k).map(|o| &**o),
                        Some(Output::Failed(load::Failure {
                            kind: load::FailKind::Unreadable,
                            ..
                        }))
                    ) {
                        cache.remove_where(|c| c == k);
                    }
                    !cache.contains(k)
                })
                .map(|(key, lane)| Job {
                    key: key.clone(),
                    payload: Notify { ui: ui.clone() },
                    lane: *lane,
                    cancel: CancelToken::new(),
                })
                .collect()
        };
        self.board.locked().submit(u64::from(owner), jobs);
        self.ready.notify_all();
    }

    /// The tab wants nothing any more.
    pub fn release(&self, owner: u32) {
        self.board.locked().submit(u64::from(owner), Vec::new());
    }

    pub fn get(&self, key: &Key) -> Option<Shared> {
        self.cache.locked().get(key).cloned()
    }

    /// The most recently used texture of `path` made for any window size: what to show while
    /// the one that fits the window now is made.
    pub fn any_view(&self, path: &Path, stamp: load::Stamp) -> Option<(Key, Shared)> {
        self.cache
            .locked()
            .find(|k| {
                k.path == path && k.stamp == stamp && matches!(k.task, load::Task::View { .. })
            })
            .map(|(k, v)| (k.clone(), v.clone()))
    }

    /// For the log: bytes held, entries, jobs waiting, jobs running.
    pub fn stats(&self) -> (usize, usize, usize, usize) {
        let (used, len) = {
            let c = self.cache.locked();
            (c.used(), c.len())
        };
        let b = self.board.locked();
        (used, len, b.queued(), b.running())
    }
}
