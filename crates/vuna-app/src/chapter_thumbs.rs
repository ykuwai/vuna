//! Start frames for the chapter list (D-043). One worker thread per open video makes them one
//! at a time with its own silent mpv (a `Thumbnailer`, apart from the seek-bar preview's), in
//! the order the UI asks for: visible rows first. Made frames are kept as small PNGs in the OS
//! cache directory, so reopening a video shows them at once.

mod pick;

use crate::png_cache::{self, Frame};
use crate::sync::MutexExt;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use vuna_core::MediaId;
use vuna_player::Thumbnailer;

/// Width of the frames (rows show them at 96 px; 2x for HiDPI).
const WIDTH: u32 = 192;
/// Rest between two frames, so a long list never keeps a core busy.
const PAUSE: Duration = Duration::from_millis(40);
/// How long a frame may take before that chapter is given up on.
const FRAME_TIMEOUT: Duration = Duration::from_secs(6);

/// The cache folder. The number is raised when the choice of frames changes, so pictures made by
/// an older rule (some of them black) are not used again.
const CACHE_DIR: &str = "chapter-thumbs-2";

/// Width of the play page's chapter frames: its rows show them in a 112×63 slot, so 224 for
/// HiDPI (a 16:9 video gives 224×126; another shape keeps its own proportions).
pub const PLAY_PAGE_WIDTH: u32 = 224;

/// The cache folder of the play page's chapter frames (`<cache>/play-chapter-thumbs-1`, one PNG
/// per media and millisecond like the other frame caches). Pruned by [`prune_in`].
pub const PLAY_PAGE_CACHE_DIR: &str = "play-chapter-thumbs-1";

/// How long a frame of a media the library does not know is let alone by [`prune_in`] (as long
/// as the music caches give a cover: one made for a file opened just now, for instance).
pub const PRUNE_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// What to ask [`ChapterThumbs::for_play_page`] for the chapters starting at `starts` (sorted,
/// in seconds) of a file `duration` long: each a chapter ending where the next starts (the last
/// at `duration`), so its frame is taken from within it and is not black.
#[allow(dead_code)] // The play page (built on this) is not wired yet.
pub fn play_page_wants(starts: &[f64], duration: Option<f64>) -> Vec<Wanted> {
    starts
        .iter()
        .enumerate()
        .map(|(i, &time)| Wanted {
            time,
            chapter: Some(starts.get(i + 1).copied().or(duration)),
        })
        .collect()
}

/// Deletes the frames in the cache folder `dir` whose media is none of `keep` (the media the
/// library knows a path for), unless written less than `grace` ago, as the music caches are
/// pruned. Files of other names, and `.part` files younger than `grace`, are left alone. Returns
/// how many were deleted.
pub fn prune_in(dir: &Path, keep: &[MediaId], grace: Duration) -> usize {
    let keep: HashSet<String> = keep.iter().map(|m| m.as_str().replace(':', "_")).collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // `<media>-<ms>.png`, or `.png.part` from a write that did not end.
        let Some(stem) = name
            .strip_suffix(".png")
            .or_else(|| name.strip_suffix(".png.part"))
        else {
            continue;
        };
        let Some((media, ms)) = stem.rsplit_once('-') else {
            continue;
        };
        if ms.parse::<i64>().is_err() || keep.contains(media) {
            continue;
        }
        let recent = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age < grace);
        if !recent && entry.file_type().is_ok_and(|t| t.is_file()) {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => removed += 1,
                Err(e) => tracing::debug!("chapter frame {name}: {e}"),
            }
        }
    }
    removed
}

/// A frame asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wanted {
    /// Seconds.
    pub time: f64,
    /// For a chapter: where it ends (`None` for the last one when the length is not known). A
    /// chapter's frame is taken from within it and is not black. `None` for a moment the user
    /// picked, which is shown as it is.
    pub chapter: Option<Option<f64>>,
}

fn cache_path(dir: &str, media: &MediaId, ms: i64) -> Option<PathBuf> {
    png_cache::dir(dir).map(|d| d.join(png_cache::file_name(media, ms)))
}

#[derive(Default)]
struct State {
    /// Times (ms) still wanted, most urgent first.
    wanted: Vec<i64>,
    /// The chapters among them, each with the end (ms) of its range if it is known.
    chapters: HashMap<i64, Option<i64>>,
    /// Frames made, waiting to be picked up by the UI thread.
    ready: Vec<(i64, Frame)>,
    /// Made, or given up on: not asked for again.
    settled: HashSet<i64>,
    shutdown: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

/// The frames of one video's chapters. Lives on the UI thread; the worker only fills `shared`.
pub struct ChapterThumbs {
    path: PathBuf,
    shared: Arc<Shared>,
    /// Frames already turned into images (`Image` is not `Send`).
    images: RefCell<HashMap<i64, Image>>,
    /// The last list asked for, to skip identical asks.
    asked: RefCell<Vec<(i64, Option<Option<i64>>)>>,
}

impl ChapterThumbs {
    pub fn new(media: MediaId, path: &Path, wake: impl Fn() + Send + 'static) -> Self {
        Self::sized(media, path, WIDTH, wake)
    }

    /// Frames `width` pixels wide, kept in a cache folder of their own (the width is in its
    /// name, so a size is never mistaken for another).
    pub fn sized(
        media: MediaId,
        path: &Path,
        width: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let dir = if width == WIDTH {
            CACHE_DIR.to_string()
        } else {
            format!("strip-thumbs-1-{width}")
        };
        Self::in_dir(media, path, width, dir, wake)
    }

    /// The frames of the play page's chapter rows ([`PLAY_PAGE_WIDTH`] wide, in
    /// [`PLAY_PAGE_CACHE_DIR`]). Ask with [`play_page_wants`] and [`ChapterThumbs::want_with`],
    /// visible rows first; read with [`ChapterThumbs::images_for`] when `wake` is called (from
    /// the worker thread: hop to the UI thread, e.g. `crate::app::notify::tick`). The worker
    /// starts mpv only for a frame missing from the cache, makes one frame at a time and rests
    /// while nothing is asked (call [`ChapterThumbs::idle`] when the panel closes); dropping
    /// this stops it.
    #[allow(dead_code)] // The play page (built on this) is not wired yet.
    pub fn for_play_page(media: MediaId, path: &Path, wake: impl Fn() + Send + 'static) -> Self {
        Self::in_dir(
            media,
            path,
            PLAY_PAGE_WIDTH,
            PLAY_PAGE_CACHE_DIR.to_string(),
            wake,
        )
    }

    fn in_dir(
        media: MediaId,
        path: &Path,
        width: u32,
        dir: String,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let video = path.to_path_buf();
        crate::spawn::named("vuna-chapter-thumbs", move || {
            run(&worker, &media, &video, width, &dir, &wake)
        });
        ChapterThumbs {
            path: path.to_path_buf(),
            shared,
            images: RefCell::default(),
            asked: RefCell::default(),
        }
    }

    pub fn is_for(&self, path: &Path) -> bool {
        self.path == path
    }

    /// Asks for these chapter times, most urgent first, replacing the previous ask.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub fn want(&self, times: &[f64]) {
        let moments: Vec<Wanted> = times
            .iter()
            .map(|t| Wanted {
                time: *t,
                chapter: None,
            })
            .collect();
        self.want_with(&moments);
    }

    /// [`ChapterThumbs::want`] with the kind of each frame: a chapter's is not taken black.
    pub fn want_with(&self, wanted: &[Wanted]) {
        let keys: Vec<(i64, Option<Option<i64>>)> = wanted
            .iter()
            .map(|w| {
                (
                    png_cache::time_key(w.time),
                    w.chapter.map(|end| end.map(png_cache::time_key)),
                )
            })
            .collect();
        if *self.asked.borrow() == keys {
            return;
        }
        self.asked.borrow_mut().clone_from(&keys);
        let mut s = self.shared.state.locked();
        s.wanted = keys.iter().map(|k| k.0).collect();
        s.chapters = keys
            .iter()
            .filter_map(|(ms, chapter)| chapter.map(|end| (*ms, end)))
            .collect();
        drop(s);
        self.shared.cond.notify_all();
    }

    /// Stops asking (the panel is closed); a frame in flight still finishes.
    pub fn idle(&self) {
        self.want_with(&[]);
    }

    /// The image for each chapter time, if made. Picks up new frames from the worker first.
    pub fn images_for(&self, times: &[f64]) -> Vec<Option<Image>> {
        let fresh = std::mem::take(&mut self.shared.state.locked().ready);
        let mut images = self.images.borrow_mut();
        for (ms, f) in fresh {
            let buffer =
                SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&f.rgba, f.width, f.height);
            images.insert(ms, Image::from_rgba8(buffer));
        }
        times
            .iter()
            .map(|t| images.get(&png_cache::time_key(*t)).cloned())
            .collect()
    }
}

impl Drop for ChapterThumbs {
    fn drop(&mut self) {
        // The worker closes its mpv itself, off the UI thread.
        self.shared.state.locked().shutdown = true;
        self.shared.cond.notify_all();
    }
}

fn run(shared: &Shared, media: &MediaId, video: &Path, width: u32, dir: &str, wake: &dyn Fn()) {
    // While this worker lives it may hold the file open: an eject waits for it to end.
    let _reading = crate::volumes::read_guard(video);
    let mut thumbnailer: Option<(Thumbnailer, mpsc::Receiver<vuna_player::Thumbnail>)> = None;
    // Starting mpv failed: the chapters still to come are given up on without trying again.
    let mut unavailable = false;
    loop {
        let ms = {
            let mut s = shared.state.locked();
            loop {
                if s.shutdown {
                    return;
                }
                let next = s.wanted.iter().copied().find(|m| !s.settled.contains(m));
                if let Some(m) = next {
                    break m;
                }
                s = shared.cond.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        };
        let chapter = shared.state.locked().chapters.get(&ms).copied();
        let frame = load_cached(dir, media, ms).or_else(|| {
            // mpv is started only once a frame is missing from the cache.
            if thumbnailer.is_none() {
                if unavailable {
                    return None;
                }
                let (tx, rx) = mpsc::channel();
                let started = Thumbnailer::new(video, width, move |t| {
                    let _ = tx.send(t);
                });
                match started {
                    Ok(t) => thumbnailer = Some((t, rx)),
                    Err(e) => {
                        tracing::warn!("chapter thumbnails unavailable: {e}");
                        unavailable = true;
                        return None;
                    }
                }
            }
            let (t, rx) = thumbnailer.as_ref()?;
            let mut take = |time: f64, exact: bool| {
                while rx.try_recv().is_ok() {}
                if exact {
                    t.request_exact(time);
                } else {
                    t.request(time);
                }
                rx.recv_timeout(FRAME_TIMEOUT).ok().map(|got| Frame {
                    width: got.width,
                    height: got.height,
                    rgba: got.rgba,
                })
            };
            let start = ms as f64 / 1000.0;
            let mut frame = match chapter {
                // A keyframe before the chapter belongs to the shot before it (often its fade
                // out), so a chapter's own first frame is taken; the keyframe stands in if that
                // takes too long.
                Some(_) => take(start, true).or_else(|| take(start, false))?,
                None => take(start, false)?,
            };
            if let Some(end) = chapter
                && pick::is_dark(pick::mean_luma(&frame.rgba))
            {
                let end = end.map(|e| e as f64 / 1000.0);
                frame = brighter(frame, start, end, &mut take);
            }
            store(dir, media, ms, &frame);
            Some(frame)
        });
        {
            let mut s = shared.state.locked();
            s.settled.insert(ms);
            if let Some(frame) = frame {
                s.ready.push((ms, frame));
            }
        }
        wake();
        std::thread::sleep(PAUSE);
    }
}

/// A chapter's frame came out dark: the first of the frames a little later in the chapter that
/// is good, else the brightest of all. A moment that cannot be decoded is skipped.
fn brighter(
    first: Frame,
    start: f64,
    end: Option<f64>,
    take: &mut dyn FnMut(f64, bool) -> Option<Frame>,
) -> Frame {
    let mut tried = vec![first];
    for time in pick::retry_times(start, end) {
        let Some(frame) = take(time, true) else {
            continue;
        };
        let good = pick::is_good(pick::mean_luma(&frame.rgba));
        tried.push(frame);
        if good {
            break;
        }
    }
    let lumas: Vec<f32> = tried.iter().map(|f| pick::mean_luma(&f.rgba)).collect();
    let best = pick::choose(&lumas).unwrap_or(0);
    tried.swap_remove(best)
}

fn load_cached(dir: &str, media: &MediaId, ms: i64) -> Option<Frame> {
    png_cache::read(&cache_path(dir, media, ms)?)
}

fn store(dir: &str, media: &MediaId, ms: i64, frame: &Frame) {
    let Some(out) = cache_path(dir, media, ms) else {
        return;
    };
    if let Err(e) = png_cache::write(&out, frame.width, frame.height, &frame.rgba) {
        tracing::debug!("chapter thumbnail not cached: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(value: u8) -> Frame {
        Frame {
            width: 2,
            height: 1,
            rgba: [value, value, value, 255].repeat(2),
        }
    }

    /// A video that fades in slowly: black at 0, 12 levels brighter every second.
    fn fading(time: f64) -> Frame {
        flat((time * 12.0) as u8)
    }

    #[test]
    fn a_dark_start_is_replaced_by_the_first_bright_frame_in_the_chapter() {
        let mut asked = Vec::new();
        let mut take = |t: f64, exact: bool| {
            asked.push((t, exact));
            Some(fading(t))
        };
        let got = brighter(fading(0.0), 0.0, Some(10.0), &mut take);
        assert_eq!(got.rgba[0], 60);
        // 0.5 to 3.5 s are still dim, 5 s is the first bright one.
        assert_eq!(
            asked,
            [
                (0.5, true),
                (1.0, true),
                (2.0, true),
                (3.5, true),
                (5.0, true)
            ]
        );
    }

    #[test]
    fn a_chapter_that_stays_dark_keeps_its_brightest_frame() {
        let mut take = |t: f64, _| Some(flat((t * 2.0) as u8));
        let got = brighter(flat(1), 10.0, Some(12.0), &mut take);
        // Only 10.5 and 11 lie inside the chapter, which ends at 12.
        assert_eq!(got.rgba[0], 22);
    }

    #[test]
    fn frames_that_cannot_be_decoded_are_skipped() {
        let mut take = |t: f64, _| (t > 1.5).then(|| flat(90));
        let got = brighter(flat(0), 0.0, None, &mut take);
        assert_eq!(got.rgba[0], 90);
        let mut none = |_: f64, _| None;
        assert_eq!(brighter(flat(7), 0.0, None, &mut none).rgba[0], 7);
    }

    #[test]
    fn play_page_chapters_end_where_the_next_begins() {
        let wants = play_page_wants(&[0.0, 30.0, 90.0], Some(120.0));
        let ends: Vec<_> = wants.iter().map(|w| (w.time, w.chapter)).collect();
        assert_eq!(
            ends,
            [
                (0.0, Some(Some(30.0))),
                (30.0, Some(Some(90.0))),
                (90.0, Some(Some(120.0)))
            ]
        );
        assert_eq!(play_page_wants(&[5.0], None)[0].chapter, Some(None));
        assert!(play_page_wants(&[], Some(1.0)).is_empty());
        // The play page's frames are a size and a folder of their own.
        assert_eq!(PLAY_PAGE_WIDTH, 224);
        assert_ne!(PLAY_PAGE_CACHE_DIR, CACHE_DIR);
    }

    #[test]
    fn frames_of_media_the_library_forgot_are_pruned_after_a_while() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let (kept, gone) = (MediaId::v1(1, 1), MediaId::v1(2, 2));
        let write = |name: String| std::fs::write(dir.join(name), b"x").unwrap();
        write(png_cache::file_name(&kept, 1000));
        write(png_cache::file_name(&gone, 0));
        write(png_cache::file_name(&gone, 2500));
        write(format!("{}.part", png_cache::file_name(&gone, 9)));
        write("notes.txt".into());
        write("no-time.png".into());
        let none = Duration::ZERO;
        // Everything is recent for a long grace.
        assert_eq!(prune_in(dir, std::slice::from_ref(&kept), PRUNE_GRACE), 0);
        assert_eq!(prune_in(dir, std::slice::from_ref(&kept), none), 3);
        let mut left: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut want = vec![
            png_cache::file_name(&kept, 1000),
            "no-time.png".to_owned(),
            "notes.txt".to_owned(),
        ];
        want.sort();
        assert_eq!(left, want);
        assert_eq!(prune_in(&dir.join("missing"), &[], none), 0);
    }
}
