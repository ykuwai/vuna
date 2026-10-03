//! The photo viewer's engine (D-119): everything between a photo tab and the pixels it shows,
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
pub mod info;
pub mod load;
pub mod opening;
pub mod panel;
mod schedule;
pub mod session;
pub mod slideshow;
pub mod swipe;

pub use board::{Job, Lane};
pub use clock::Clock;
pub use schedule::{position_text, preload_order, step};

/// Whether `path` is a video (by its name, as all kinds are told). The viewer's list holds the
/// page's videos too, which it shows as a poster and never decodes.
pub fn is_video(path: &Path) -> bool {
    crate::folder::MediaKind::of(path) == Some(crate::folder::MediaKind::Video)
}
pub use session::Session;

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

/// What a window gives the engine to be told when a job of its is over (it asks the window for a
/// refresh).
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the board remembers of whom to tell when a job is over.
pub struct Notify {
    wake: Wake,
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
        cache: Mutex::new(Cache::new(crate::budget::scaled_here(
            CACHE_BUDGET,
            crate::budget::mb(64),
        ))),
        started: AtomicBool::new(false),
    });
    if !e.started.swap(true, Ordering::AcqRel) {
        // One thread for the quick jobs, so the camera's thumbnail never waits behind a decode,
        // and two for the pictures.
        // A machine with two cores or little memory runs one thread fewer, taking both kinds of
        // job (see `budget::workers`).
        let all: [&'static [Lane]; 3] = [&[Lane::Quick], &[Lane::Main], &[Lane::Main, Lane::Quick]];
        let lean: [&'static [Lane]; 2] = [&[Lane::Quick], &[Lane::Main, Lane::Quick]];
        let lanes: &[&'static [Lane]] = if crate::budget::workers_here(3) >= 3 {
            &all
        } else {
            &lean
        };
        for (i, lanes) in lanes.iter().copied().enumerate() {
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
        (job.payload.wake)();
    }
}

impl Engine {
    /// Window `owner` (a tab id) wants these jobs now, most urgent first, and nothing else.
    /// What is in the cache already is not asked for again.
    pub fn want(&self, owner: u32, wake: &Wake, keys: &[(Key, Lane)]) {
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
                    payload: Notify { wake: wake.clone() },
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

#[cfg(test)]
mod tests {
    use super::load::{FailKind, Stamp, Task};
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    fn png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let path = dir.join(name);
        let file = std::fs::File::create(&path).expect("create");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("header");
        writer
            .write_image_data(&vec![120u8; (w * h * 3) as usize])
            .expect("data");
        drop(writer);
        path
    }

    fn key(path: &Path, w: u32, h: u32) -> Key {
        Key {
            path: path.to_path_buf(),
            stamp: Stamp::of(path).unwrap_or(Stamp {
                size: 0,
                mtime_ns: 0,
            }),
            task: Task::View { w, h },
        }
    }

    /// A wake that counts how many times the threads called it.
    fn counter() -> (Wake, Arc<AtomicUsize>) {
        let n = Arc::new(AtomicUsize::new(0));
        let seen = n.clone();
        (
            Arc::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
            n,
        )
    }

    fn wait_for(key: &Key) -> Shared {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if let Some(out) = engine().get(key) {
                return out;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{key:?} was not made in time");
    }

    #[test]
    fn what_a_window_asks_for_is_decoded_and_the_window_is_told() {
        let dir = tempfile::tempdir().expect("dir");
        let a = png(dir.path(), "a.png", 300, 200);
        let b = png(dir.path(), "b.png", 80, 60);
        let (wake, told) = counter();
        let (ka, kb) = (key(&a, 100, 100), key(&b, 100, 100));
        engine().want(
            9001,
            &wake,
            &[(ka.clone(), Lane::Main), (kb.clone(), Lane::Main)],
        );
        let Output::Still(pic) = &*wait_for(&ka) else {
            panic!("a still picture");
        };
        assert_eq!(pic.size(), (100, 67));
        let Output::Still(pic) = &*wait_for(&kb) else {
            panic!("a still picture");
        };
        // Smaller than the box: not enlarged.
        assert_eq!(pic.size(), (80, 60));
        assert!(told.load(Ordering::SeqCst) >= 2);
        // What is in the cache is not asked for again.
        let before = told.load(Ordering::SeqCst);
        engine().want(9001, &wake, &[(ka, Lane::Main)]);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(told.load(Ordering::SeqCst), before);
        engine().release(9001);
    }

    #[test]
    fn a_damaged_file_is_answered_once_and_a_missing_one_is_tried_again_when_it_appears() {
        let dir = tempfile::tempdir().expect("dir");
        let bad = dir.path().join("bad.jpg");
        std::fs::write(&bad, b"\xFF\xD8\xFF\xE0 not a picture").expect("write");
        let (wake, _) = counter();
        let kbad = key(&bad, 100, 100);
        engine().want(9002, &wake, &[(kbad.clone(), Lane::Main)]);
        let Output::Failed(f) = &*wait_for(&kbad) else {
            panic!("a failure");
        };
        assert_eq!(f.kind, FailKind::Damaged);
        // A file that is not there: unreadable. When it comes (same name, same key), it opens.
        let late = dir.path().join("late.png");
        let klate = key(&late, 100, 100);
        engine().want(9002, &wake, &[(klate.clone(), Lane::Main)]);
        let Output::Failed(f) = &*wait_for(&klate) else {
            panic!("a failure");
        };
        assert_eq!(f.kind, FailKind::Unreadable);
        png(dir.path(), "late.png", 50, 40);
        // The stamp of the key was taken when the file was missing: the same key.
        engine().want(9002, &wake, &[(klate.clone(), Lane::Main)]);
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(out) = engine().get(&klate)
                && matches!(&*out, Output::Still(_))
            {
                break;
            }
            assert!(Instant::now() < until, "the file was not tried again");
            std::thread::sleep(Duration::from_millis(5));
        }
        engine().release(9002);
    }

    #[test]
    fn a_texture_made_for_another_window_size_is_found_for_the_same_file() {
        let dir = tempfile::tempdir().expect("dir");
        let a = png(dir.path(), "any.png", 300, 200);
        let (wake, _) = counter();
        let small = key(&a, 64, 64);
        engine().want(9003, &wake, &[(small.clone(), Lane::Main)]);
        wait_for(&small);
        let stamp = Stamp::of(&a).expect("stamp");
        let (found, _) = engine().any_view(&a, stamp).expect("a texture");
        assert_eq!(found, small);
        // Another file's, or the same file changed, is not found.
        assert!(
            engine()
                .any_view(&dir.path().join("other.png"), stamp)
                .is_none()
        );
        let changed = Stamp {
            mtime_ns: stamp.mtime_ns + 1,
            ..stamp
        };
        assert!(engine().any_view(&a, changed).is_none());
        engine().release(9003);
    }
}
