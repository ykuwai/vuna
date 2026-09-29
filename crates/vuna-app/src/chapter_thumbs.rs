//! Start frames for the chapter list (D-043). One worker thread per open video makes them one
//! at a time with its own silent mpv (a `Thumbnailer`, apart from the seek-bar preview's), in
//! the order the UI asks for: visible rows first. Made frames are kept as small PNGs in the OS
//! cache directory, so reopening a video shows them at once.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use vuna_core::MediaId;
use vuna_player::Thumbnailer;

/// Width of the frames (rows show them at 96 px; 2x for HiDPI).
const WIDTH: u32 = 192;
/// Rest between two frames, so a long list never keeps a core busy.
const PAUSE: Duration = Duration::from_millis(40);
/// How long a frame may take before that chapter is given up on.
const FRAME_TIMEOUT: Duration = Duration::from_secs(6);

fn cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "vuna").map(|d| d.cache_dir().join("chapter-thumbs"))
}

/// The cache is keyed by the video and the chapter's time in milliseconds.
pub fn key(time: f64) -> i64 {
    (time * 1000.0).round() as i64
}

fn cache_path(media: &MediaId, ms: i64) -> Option<PathBuf> {
    cache_dir().map(|d| d.join(format!("{}-{ms}.png", media.as_str().replace(':', "_"))))
}

struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[derive(Default)]
struct State {
    /// Times (ms) still wanted, most urgent first.
    wanted: Vec<i64>,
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

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The frames of one video's chapters. Lives on the UI thread; the worker only fills `shared`.
pub struct ChapterThumbs {
    path: PathBuf,
    shared: Arc<Shared>,
    /// Frames already turned into images (`Image` is not `Send`).
    images: RefCell<HashMap<i64, Image>>,
    /// The last list asked for, to skip identical asks.
    asked: RefCell<Vec<i64>>,
}

impl ChapterThumbs {
    pub fn new(media: MediaId, path: &Path, wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let video = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("vuna-chapter-thumbs".into())
            .spawn(move || run(&worker, &media, &video, &wake));
        if let Err(e) = spawned {
            tracing::warn!("chapter thumbnails unavailable: {e}");
        }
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
    pub fn want(&self, times: &[f64]) {
        let ms: Vec<i64> = times.iter().map(|t| key(*t)).collect();
        if *self.asked.borrow() == ms {
            return;
        }
        self.asked.borrow_mut().clone_from(&ms);
        self.shared.lock().wanted = ms;
        self.shared.cond.notify_all();
    }

    /// Stops asking (the panel is closed); a frame in flight still finishes.
    pub fn idle(&self) {
        self.want(&[]);
    }

    /// The image for each chapter time, if made. Picks up new frames from the worker first.
    pub fn images_for(&self, times: &[f64]) -> Vec<Option<Image>> {
        let fresh = std::mem::take(&mut self.shared.lock().ready);
        let mut images = self.images.borrow_mut();
        for (ms, f) in fresh {
            let buffer =
                SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&f.rgba, f.width, f.height);
            images.insert(ms, Image::from_rgba8(buffer));
        }
        times
            .iter()
            .map(|t| images.get(&key(*t)).cloned())
            .collect()
    }
}

impl Drop for ChapterThumbs {
    fn drop(&mut self) {
        // The worker closes its mpv itself, off the UI thread.
        self.shared.lock().shutdown = true;
        self.shared.cond.notify_all();
    }
}

fn run(shared: &Shared, media: &MediaId, video: &Path, wake: &dyn Fn()) {
    let mut thumbnailer: Option<(Thumbnailer, mpsc::Receiver<vuna_player::Thumbnail>)> = None;
    loop {
        let ms = {
            let mut s = shared.lock();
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
        let frame = load_cached(media, ms).or_else(|| {
            // mpv is started only once a frame is missing from the cache.
            if thumbnailer.is_none() {
                let (tx, rx) = mpsc::channel();
                let t = Thumbnailer::new(video, WIDTH, move |t| {
                    let _ = tx.send(t);
                })
                .inspect_err(|e| tracing::warn!("chapter thumbnails unavailable: {e}"))
                .ok()?;
                thumbnailer = Some((t, rx));
            }
            let (t, rx) = thumbnailer.as_ref()?;
            while rx.try_recv().is_ok() {}
            t.request(ms as f64 / 1000.0);
            let got = rx.recv_timeout(FRAME_TIMEOUT).ok()?;
            let frame = Frame {
                width: got.width,
                height: got.height,
                rgba: got.rgba,
            };
            store(media, ms, &frame);
            Some(frame)
        });
        {
            let mut s = shared.lock();
            s.settled.insert(ms);
            if let Some(frame) = frame {
                s.ready.push((ms, frame));
            }
        }
        wake();
        std::thread::sleep(PAUSE);
    }
}

fn load_cached(media: &MediaId, ms: i64) -> Option<Frame> {
    let file = std::fs::File::open(cache_path(media, ms)?).ok()?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    rgba.truncate(info.buffer_size());
    Some(Frame {
        width: info.width,
        height: info.height,
        rgba,
    })
}

fn store(media: &MediaId, ms: i64, frame: &Frame) {
    let Some(out) = cache_path(media, ms) else {
        return;
    };
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(out.parent().unwrap_or(Path::new(".")))?;
        let tmp = out.with_extension("png.part");
        {
            let file = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            let mut enc = png::Encoder::new(file, frame.width, frame.height);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            let mut w = enc.write_header().map_err(std::io::Error::other)?;
            w.write_image_data(&frame.rgba)
                .map_err(std::io::Error::other)?;
        }
        std::fs::rename(tmp, &out)
    };
    if let Err(e) = write() {
        tracing::debug!("chapter thumbnail not cached: {e}");
    }
}
