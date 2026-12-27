//! Thumbnails of photos (D-112). One JPEG per photo in the OS cache (`photo-thumbs`), named by
//! `vuna_image::thumb_key` (path, size, modification time), so a changed file gets a new name
//! and an unchanged one is never read again. A picture is the whole photo with its own aspect
//! ratio, 480 pixels on its long side (nothing is cut off), quality 85.
//!
//! The work is done by a few low priority threads that take requests from a queue. A new request
//! list replaces the queue (the user scrolled, so what was wanted is no longer what is wanted),
//! the visible cards come first, and what a thread makes for a card on screen goes back to the
//! window as pixels through an inbox that the window empties on its own thread. A camera's
//! embedded thumbnail is delivered first, as a placeholder, while the real one is made. Nothing
//! here touches the UI: the pixels travel as `SharedPixelBuffer`s.

use crate::sync::MutexExt;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};
use vuna_image::{CancelToken, DecodeOptions, Fit, ThumbSpec};

/// The long side of a thumbnail. The cache's name carries it, so a thumbnail of another size
/// (the earlier 16:9 cuts live in `photo-thumbs`) is never taken for one of these.
pub const LONG_EDGE: u32 = 480;
/// The long side for the larger sizes of the folder page's rows (see [`edge_for`]).
pub const LONG_EDGE_LARGE: u32 = 960;

/// The long side of the thumbnails to ask for when the rows are `scale` times their usual
/// height: the usual one up to a quarter larger (a 3:2 photo in a 300 px row is 450 px wide), the
/// large one beyond, where 480 would be stretched.
pub fn edge_for(scale: f32) -> u32 {
    if scale <= 1.25 {
        LONG_EDGE
    } else {
        LONG_EDGE_LARGE
    }
}
pub const QUALITY: u8 = 85;

/// Threads that make thumbnails for one window, on a machine with cores and memory to spare
/// (see `budget::workers`).
const WORKERS: usize = 2;

/// Pictures a window has not taken yet before the threads wait for it. Each is up to 480x270x4
/// bytes, so this bounds what a slow window can pile up.
const INBOX_LIMIT: usize = 48;

/// What a transparent picture is laid over when it becomes a JPEG: a light grey that reads on
/// the card in both themes.
const GROUND: [u8; 3] = [214, 214, 214];

/// The thumbnail's cut (see `vuna_image::ThumbSpec`).
pub fn spec() -> ThumbSpec {
    spec_at(LONG_EDGE)
}

/// `spec` for a thumbnail of long side `edge`.
pub fn spec_at(edge: u32) -> ThumbSpec {
    ThumbSpec {
        width: edge,
        height_max: edge,
        quality: QUALITY,
        fit: Fit::Contain,
        background: GROUND,
        ..ThumbSpec::default()
    }
}

/// The folder the thumbnails are kept in (it may not exist yet).
pub fn cache_dir() -> Option<PathBuf> {
    crate::png_cache::dir("photo-thumbs-whole")
}

/// The name of the thumbnail of a photo as it was listed.
#[cfg(test)]
pub fn cache_name(path: &Path, size: u64, mtime: SystemTime) -> String {
    cache_name_at(path, size, mtime, LONG_EDGE)
}

/// `cache_name` for a thumbnail of long side `edge`.
pub fn cache_name_at(path: &Path, size: u64, mtime: SystemTime, edge: u32) -> String {
    vuna_image::thumb_key(path, size, mtime, edge)
}

/// One photo to make a thumbnail for.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub path: PathBuf,
    /// The file as the folder listing saw it (the cache name depends on both).
    pub size: u64,
    pub mtime: SystemTime,
    /// The long side asked for (`LONG_EDGE` or `LONG_EDGE_LARGE`).
    pub edge: u32,
    /// The picture is wanted on screen (it is sent back); otherwise it is only made into the
    /// disk cache, for later.
    pub show: bool,
}

/// The pixels of a thumbnail, tightly packed RGBA8.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What is sent back to the window.
pub struct Delivery {
    pub path: PathBuf,
    pub image: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    /// The long side that was asked for (what the window needs to know to ask again for a
    /// larger one).
    pub edge: u32,
    /// The camera's small embedded picture, to be replaced by the real thumbnail.
    pub placeholder: bool,
}

/// What can go wrong with one photo: it is shown as a plain tile, never as an error.
#[derive(Debug)]
pub enum Failure {
    Picture(vuna_image::Error),
    Cancelled,
    /// The photo is still in the cloud: its picture would have to download it.
    InCloud,
}

fn pixels_of(p: vuna_image::Thumbnail) -> Pixels {
    Pixels {
        width: p.width,
        height: p.height,
        rgba: p.rgba,
    }
}

fn read_cached(file: &Path) -> Result<Pixels, vuna_image::Error> {
    // The cache holds finished sRGB pictures: nothing to turn or convert.
    let options = DecodeOptions {
        apply_orientation: false,
        to_srgb: false,
        ..DecodeOptions::default()
    };
    let d = vuna_image::decode(file, &options)?;
    Ok(Pixels {
        width: d.width,
        height: d.height,
        rgba: d.rgba,
    })
}

/// Writes `bytes` to `file` whole or not at all.
fn write_cache(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension("jpg.part");
    std::fs::write(&part, bytes)?;
    std::fs::rename(part, file)
}

/// A photo was renamed (`old` to `new`, the file itself unchanged): its thumbnail and cover in
/// the cache take the new name, so nothing is made again. Best effort; a miss only costs a new
/// thumbnail.
pub fn rename_cached(old: &Path, new: &Path) {
    let Ok(meta) = std::fs::metadata(new) else {
        return;
    };
    let Ok(mtime) = meta.modified() else {
        return;
    };
    let name = |path: &Path, edge: u32| cache_name_at(path, meta.len(), mtime, edge);
    let (from, to) = (name(old, LONG_EDGE), name(new, LONG_EDGE));
    let (from_large, to_large) = (name(old, LONG_EDGE_LARGE), name(new, LONG_EDGE_LARGE));
    let pairs = [
        (cache_dir(), from.clone(), to.clone()),
        (cache_dir(), from_large, to_large),
        (
            crate::png_cache::dir("photo-covers"),
            from.replace(".jpg", ".png"),
            to.replace(".jpg", ".png"),
        ),
    ];
    for (dir, from, to) in pairs {
        if let Some(dir) = dir {
            let target = dir.join(&to);
            if dir.join(&from).is_file() && !target.exists() {
                let _ = std::fs::rename(dir.join(&from), target);
            }
        }
    }
}

/// Makes what `req` asks for. With the thumbnail in the cache already, a request that wants the
/// picture reads it and one that does not does nothing; otherwise the thumbnail is made from the
/// photo and written to the cache. `Ok(Some)` only for a request that `show`s. A damaged cache
/// file is made again. Blocking (the disk, a decode): a worker thread.
pub fn render(
    req: &Request,
    dir: &Path,
    cancel: Option<&CancelToken>,
) -> Result<Option<Pixels>, Failure> {
    let file = dir.join(cache_name_at(&req.path, req.size, req.mtime, req.edge));
    if file.is_file() {
        if !req.show {
            return Ok(None);
        }
        if let Ok(p) = read_cached(&file) {
            return Ok(Some(p));
        }
    }
    if vuna_core::cloud::is_placeholder(&req.path) {
        return Err(Failure::InCloud);
    }
    let spec = ThumbSpec {
        cancel: cancel.cloned(),
        ..spec_at(req.edge)
    };
    let thumb = vuna_image::thumbnail(&req.path, &spec).map_err(|e| match e {
        vuna_image::Error::Cancelled => Failure::Cancelled,
        e => Failure::Picture(e),
    })?;
    match vuna_image::encode_jpeg(&thumb.rgba, thumb.width, thumb.height, QUALITY, GROUND) {
        Ok(jpeg) => {
            if let Err(e) = write_cache(&file, &jpeg) {
                tracing::debug!("photo thumbnail not cached: {e}");
            }
        }
        Err(e) => tracing::debug!("photo thumbnail not encoded: {e}"),
    }
    Ok(req.show.then(|| pixels_of(thumb)))
}

/// The picture of a folder tile whose cover is a photo: a PNG in the cover cache, made from the
/// photo's thumbnail (which is made, and cached, on the way), so the tile shows it like the
/// picture of a video. `None` if the photo cannot be read as a picture. Blocking.
pub fn cover_png(req: &Request) -> Option<PathBuf> {
    let name =
        cache_name_at(req.path.as_path(), req.size, req.mtime, req.edge).replace(".jpg", ".png");
    let file = crate::png_cache::dir("photo-covers")?.join(name);
    if file.is_file() {
        return Some(file);
    }
    let want = Request {
        show: true,
        ..req.clone()
    };
    let pixels = render(&want, &cache_dir()?, None).ok()??;
    crate::png_cache::write(&file, pixels.width, pixels.height, &pixels.rgba).ok()?;
    Some(file)
}

/// The camera's own small picture of `req`, for showing something while `render` works: only
/// when there is no thumbnail in the cache yet and the file has one.
pub fn placeholder(req: &Request, dir: &Path) -> Option<Pixels> {
    if !req.show
        || dir
            .join(cache_name_at(&req.path, req.size, req.mtime, req.edge))
            .is_file()
        || vuna_core::cloud::is_placeholder(&req.path)
    {
        return None;
    }
    vuna_image::embedded_placeholder(&req.path, &spec())
        .ok()
        .flatten()
        .map(pixels_of)
}

/// The list of what is wanted, newest request first. A request replaces the whole list, and each
/// gets a number so a result can tell which request it was made for.
#[derive(Default)]
pub struct Queue {
    generation: u64,
    items: VecDeque<Request>,
}

impl Queue {
    /// Replaces the list. Returns the number of the new request.
    pub fn submit(&mut self, items: Vec<Request>) -> u64 {
        self.generation += 1;
        self.items = items.into();
        self.generation
    }

    /// The most wanted request not taken yet.
    pub fn pop(&mut self) -> Option<Request> {
        self.items.pop_front()
    }

    /// Drops everything (the page is gone).
    pub fn clear(&mut self) {
        self.generation += 1;
        self.items.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Pictures made for the window and not taken by it yet.
#[derive(Default)]
pub struct Inbox {
    items: Mutex<Vec<Delivery>>,
    /// A wake-up for the window is on its way (see `notify::tick_if_clean`).
    pub dirty: AtomicBool,
}

impl Inbox {
    pub fn push(&self, d: Delivery) {
        self.items.locked().push(d);
    }

    pub fn len(&self) -> usize {
        self.items.locked().len()
    }

    /// Everything waiting, oldest first.
    pub fn take(&self) -> Vec<Delivery> {
        std::mem::take(&mut *self.items.locked())
    }
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    inbox: Inbox,
    cache: Option<PathBuf>,
    /// Set by `reset`, so a decode in progress for a page that is gone stops between its stages.
    cancel: Mutex<CancelToken>,
    stop: AtomicBool,
    started: AtomicBool,
    /// How many were made, for the log.
    made: AtomicUsize,
    /// What a worker does with a finished picture besides putting it in the inbox: wake the
    /// window.
    ring: Box<dyn Fn() + Send + Sync>,
}

/// The thumbnail maker of one window. The threads start with the first request and end when it
/// is dropped.
pub struct PhotoThumbs {
    shared: Arc<Shared>,
}

impl PhotoThumbs {
    /// `ring` is called, from a worker thread, when pictures are waiting in the inbox (the window
    /// should look); it is called once until the inbox is emptied.
    pub fn new(ring: impl Fn() + Send + Sync + 'static) -> Self {
        Self::in_dir(cache_dir(), ring)
    }

    /// `new` with the cache in `dir` (`None`: nothing is made).
    pub fn in_dir(dir: Option<PathBuf>, ring: impl Fn() + Send + Sync + 'static) -> Self {
        PhotoThumbs {
            shared: Arc::new(Shared {
                queue: Mutex::default(),
                wake: Condvar::new(),
                inbox: Inbox::default(),
                cache: dir,
                cancel: Mutex::new(CancelToken::new()),
                stop: AtomicBool::new(false),
                started: AtomicBool::new(false),
                made: AtomicUsize::new(0),
                ring: Box::new(ring),
            }),
        }
    }

    /// Wants these, in this order, instead of whatever was wanted before. Starts the threads the
    /// first time.
    pub fn submit(&self, items: Vec<Request>) {
        let shows = items.iter().filter(|r| r.show).count();
        let total = items.len();
        let left = self.queued();
        let generation = self.shared.queue.locked().submit(items);
        tracing::debug!(
            generation,
            total,
            shows,
            replaced = left,
            made = self.made(),
            "photo thumbnails requested"
        );
        // Nothing to make: no thread is started for it (a page that only asked for nothing).
        if total > 0 {
            self.start_workers();
            self.shared.wake.notify_all();
        }
    }

    /// The page is gone: forgets the requests and stops what is being decoded.
    pub fn reset(&self) {
        let mut token = self.shared.cancel.locked();
        token.cancel();
        *token = CancelToken::new();
        drop(token);
        self.shared.queue.locked().clear();
    }

    /// The pictures made since the last call, oldest first.
    pub fn take(&self) -> Vec<Delivery> {
        let taken = self.shared.inbox.take();
        self.shared.inbox.dirty.store(false, Ordering::Release);
        self.shared.wake.notify_all();
        taken
    }

    /// Requests not taken by a worker yet.
    pub fn queued(&self) -> usize {
        self.shared.queue.locked().len()
    }

    /// Thumbnails made (or found in the cache) since the start.
    pub fn made(&self) -> usize {
        self.shared.made.load(Ordering::Relaxed)
    }

    fn start_workers(&self) {
        if self.shared.cache.is_none() || self.shared.started.swap(true, Ordering::AcqRel) {
            return;
        }
        for _ in 0..crate::budget::workers_here(WORKERS) {
            let shared = self.shared.clone();
            crate::spawn::named("vuna-photo-thumbs", move || work(&shared));
        }
    }
}

impl Drop for PhotoThumbs {
    fn drop(&mut self) {
        self.shared.cancel.locked().cancel();
        // Under the queue's lock, so a worker is either before its check of `stop` (and sees it)
        // or already waiting (and is woken): the wake-up cannot be missed.
        let _queue = self.shared.queue.locked();
        self.shared.stop.store(true, Ordering::Release);
        self.shared.wake.notify_all();
    }
}

fn work(shared: &Shared) {
    lower_priority();
    let Some(dir) = shared.cache.clone() else {
        return;
    };
    loop {
        let req = {
            let mut queue = shared.queue.locked();
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(req) = queue.pop() {
                    break req;
                }
                // Idle workers sleep until asked: nothing wakes them on a timer.
                queue = shared.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        // A volume being ejected is not read any more, whatever was queued before (D-084).
        if crate::volumes::is_released(&req.path) {
            continue;
        }
        // A window that cannot keep up is waited for: the pictures are not made faster than
        // they are taken.
        while shared.inbox.len() >= INBOX_LIMIT && !shared.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(4));
        }
        let cancel = shared.cancel.locked().clone();
        // The volume gate and the eject guard are the caller's: it leaves out what may not be
        // read. A read that is under way is counted so an eject waits for it.
        let _reading = crate::volumes::read_guard(&req.path);
        if let Some(p) = placeholder(&req, &dir) {
            deliver(shared, &req, p, true);
        }
        match render(&req, &dir, Some(&cancel)) {
            Ok(Some(p)) => deliver(shared, &req, p, false),
            Ok(None) => {}
            Err(Failure::Cancelled | Failure::InCloud) => {}
            Err(Failure::Picture(e)) => {
                tracing::debug!("no thumbnail for {}: {e}", req.path.display());
            }
        }
        shared.made.fetch_add(1, Ordering::Relaxed);
    }
}

fn deliver(shared: &Shared, req: &Request, p: Pixels, placeholder: bool) {
    let image =
        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&p.rgba, p.width, p.height);
    shared.inbox.push(Delivery {
        path: req.path.clone(),
        image,
        edge: if placeholder { 0 } else { req.edge },
        placeholder,
    });
    if !shared.inbox.dirty.swap(true, Ordering::AcqRel) {
        (shared.ring)();
    }
}

fn lower_priority() {
    use thread_priority::{ThreadPriority, set_current_thread_priority};
    if let Err(e) = set_current_thread_priority(ThreadPriority::Min) {
        tracing::debug!("photo thumbnail threads keep their priority: {e:?}");
    }
}

/// The pictures a window keeps, newest used last out: at most `cap` of them. Pure, so the rule
/// is tested without a window; the window stores its `slint::Image`s in it.
pub struct Lru<V> {
    cap: usize,
    tick: u64,
    items: HashMap<PathBuf, (V, u64)>,
}

impl<V> Lru<V> {
    pub fn new(cap: usize) -> Self {
        Lru {
            cap: cap.max(1),
            tick: 0,
            items: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub fn contains(&self, path: &Path) -> bool {
        self.items.contains_key(path)
    }

    /// The picture of `path`, counted as used now.
    pub fn get(&mut self, path: &Path) -> Option<&V> {
        self.tick += 1;
        let tick = self.tick;
        self.items.get_mut(path).map(|e| {
            e.1 = tick;
            &e.0
        })
    }

    /// Counts `path` as used now without reading it.
    pub fn touch(&mut self, path: &Path) {
        self.tick += 1;
        let tick = self.tick;
        if let Some(e) = self.items.get_mut(path) {
            e.1 = tick;
        }
    }

    /// Keeps `value` for `path`. Returns the paths pushed out to stay within the cap, least
    /// recently used first. The path just stored is never one of them.
    pub fn insert(&mut self, path: PathBuf, value: V) -> Vec<PathBuf> {
        self.tick += 1;
        self.items.insert(path.clone(), (value, self.tick));
        let mut out = Vec::new();
        while self.items.len() > self.cap {
            let Some(oldest) = self
                .items
                .iter()
                .filter(|(p, _)| **p != path)
                .min_by_key(|(_, (_, used))| *used)
                .map(|(p, _)| p.clone())
            else {
                break;
            };
            self.items.remove(&oldest);
            out.push(oldest);
        }
        out
    }

    /// Changes the bound. Returns the paths pushed out to stay within it, least recently used
    /// first.
    pub fn set_cap(&mut self, cap: usize) -> Vec<PathBuf> {
        self.cap = cap.max(1);
        let mut out = Vec::new();
        while self.items.len() > self.cap {
            let Some(oldest) = self
                .items
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(p, _)| p.clone())
            else {
                break;
            };
            self.items.remove(&oldest);
            out.push(oldest);
        }
        out
    }

    /// Takes the picture of `path` out.
    pub fn remove(&mut self, path: &Path) -> Option<V> {
        self.items.remove(path).map(|e| e.0)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(name: &str, show: bool) -> Request {
        Request {
            path: PathBuf::from(format!("/p/{name}")),
            size: 10,
            mtime: SystemTime::UNIX_EPOCH,
            edge: LONG_EDGE,
            show,
        }
    }

    #[test]
    fn rows_up_to_a_quarter_larger_use_the_usual_thumbnails_and_larger_ones_the_large() {
        assert_eq!(edge_for(0.6), LONG_EDGE);
        assert_eq!(edge_for(1.0), LONG_EDGE);
        assert_eq!(edge_for(1.25), LONG_EDGE);
        assert_eq!(edge_for(1.5), LONG_EDGE_LARGE);
        assert_eq!(edge_for(2.5), LONG_EDGE_LARGE);
        // Each size has its own file in the cache.
        let t = SystemTime::UNIX_EPOCH;
        let p = Path::new("/p/a.jpg");
        assert_ne!(
            cache_name_at(p, 1, t, LONG_EDGE),
            cache_name_at(p, 1, t, LONG_EDGE_LARGE)
        );
        assert_eq!(cache_name_at(p, 1, t, LONG_EDGE), cache_name(p, 1, t));
    }

    #[test]
    fn a_smaller_bound_lets_the_least_recently_used_go() {
        let mut lru = Lru::new(4);
        for name in ["a", "b", "c", "d"] {
            lru.insert(PathBuf::from(name), ());
        }
        lru.touch(Path::new("a"));
        let gone = lru.set_cap(2);
        assert_eq!(gone, [PathBuf::from("b"), PathBuf::from("c")]);
        assert!(lru.contains(Path::new("a")) && lru.contains(Path::new("d")));
        assert!(lru.set_cap(9).is_empty());
    }

    #[test]
    fn a_new_request_replaces_the_old_one() {
        let mut q = Queue::default();
        let first = q.submit(vec![req("a", true), req("b", true), req("c", false)]);
        assert_eq!(q.pop().unwrap().path, PathBuf::from("/p/a"));
        // The user scrolled: what was wanted is dropped, what is wanted now is next.
        let second = q.submit(vec![req("x", true), req("a", true)]);
        assert!(second > first);
        assert_eq!(q.generation(), second);
        assert_eq!(q.len(), 2);
        assert_eq!(q.pop().unwrap().path, PathBuf::from("/p/x"));
        assert_eq!(q.pop().unwrap().path, PathBuf::from("/p/a"));
        assert!(q.pop().is_none());
    }

    #[test]
    fn clearing_forgets_everything_and_counts_as_a_request() {
        let mut q = Queue::default();
        let g = q.submit(vec![req("a", true)]);
        q.clear();
        assert!(q.pop().is_none());
        assert!(q.generation() > g);
    }

    #[test]
    fn the_cache_name_follows_the_file_as_it_was_listed() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let a = cache_name(Path::new("/p/a.jpg"), 10, t);
        assert_eq!(a, cache_name(Path::new("/p/a.jpg"), 10, t));
        assert!(a.ends_with("-480.jpg"), "{a}");
        // A change of path, size or time is another picture (a microsecond, since Windows keeps
        // times in steps of 100 ns).
        assert_ne!(a, cache_name(Path::new("/p/b.jpg"), 10, t));
        assert_ne!(a, cache_name(Path::new("/p/a.jpg"), 11, t));
        assert_ne!(
            a,
            cache_name(Path::new("/p/a.jpg"), 10, t + Duration::from_micros(1))
        );
    }

    #[test]
    fn the_lru_pushes_out_the_least_recently_used() {
        let mut lru = Lru::new(3);
        let p = |n: &str| PathBuf::from(n);
        assert!(lru.insert(p("a"), 1).is_empty());
        assert!(lru.insert(p("b"), 2).is_empty());
        assert!(lru.insert(p("c"), 3).is_empty());
        // Reading "a" makes "b" the oldest.
        assert_eq!(lru.get(Path::new("a")), Some(&1));
        assert_eq!(lru.insert(p("d"), 4), vec![p("b")]);
        assert!(!lru.contains(Path::new("b")));
        // Touching keeps one alive without reading it.
        lru.touch(Path::new("c"));
        assert_eq!(lru.insert(p("e"), 5), vec![p("a")]);
        assert_eq!(lru.len(), 3);
        // Storing again replaces the picture and counts as use; nothing is pushed out.
        assert!(lru.insert(p("e"), 50).is_empty());
        assert_eq!(lru.get(Path::new("e")), Some(&50));
        assert_eq!(lru.remove(Path::new("e")), Some(50));
        assert_eq!(lru.len(), 2);
    }

    #[test]
    fn the_lru_never_pushes_out_what_it_just_stored() {
        let mut lru = Lru::new(1);
        assert!(lru.insert(PathBuf::from("a"), 1).is_empty());
        assert_eq!(lru.insert(PathBuf::from("b"), 2), vec![PathBuf::from("a")]);
        assert!(lru.contains(Path::new("b")));
        // A cap of zero is a cap of one.
        let mut lru = Lru::new(0);
        lru.insert(PathBuf::from("a"), 1);
        assert_eq!(lru.len(), 1);
    }

    /// A JPEG of `w` by `h` with a horizontal gradient, as a file.
    fn photo(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _y in 0..h {
            for x in 0..w {
                let v = (x * 255 / w) as u8;
                rgba.extend_from_slice(&[v, 255 - v, 90, 255]);
            }
        }
        let jpeg = vuna_image::encode_jpeg(&rgba, w, h, 90, [255, 255, 255]).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, jpeg).unwrap();
        path
    }

    fn request_of(path: &Path, show: bool) -> Request {
        let meta = std::fs::metadata(path).unwrap();
        Request {
            path: path.to_path_buf(),
            size: meta.len(),
            mtime: meta.modified().unwrap(),
            edge: LONG_EDGE,
            show,
        }
    }

    #[test]
    fn a_thumbnail_is_made_once_and_then_read_from_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = photo(tmp.path(), "a.jpg", 1200, 800);
        let req = request_of(&path, true);
        let file = cache.join(cache_name(&req.path, req.size, req.mtime));

        let made = render(&req, &cache, None).unwrap().unwrap();
        // The whole photo: 480 on the long side, the aspect ratio kept (1200x800 is 3:2).
        assert_eq!((made.width, made.height), (480, 320));
        assert_eq!(made.rgba.len(), 480 * 320 * 4);
        assert!(file.is_file());
        assert!(!file.with_extension("jpg.part").exists());
        let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();

        // The second time the cache answers: the same size, and the file is not written again.
        let again = render(&req, &cache, None).unwrap().unwrap();
        assert_eq!((again.width, again.height), (480, 320));
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), stamp);

        // A request that does not show anything finds it there and does nothing.
        assert!(
            render(&request_of(&path, false), &cache, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_request_that_does_not_show_still_fills_the_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = photo(tmp.path(), "a.jpg", 640, 480);
        let req = request_of(&path, false);
        assert!(render(&req, &cache, None).unwrap().is_none());
        assert!(
            cache
                .join(cache_name(&req.path, req.size, req.mtime))
                .is_file()
        );
    }

    #[test]
    fn a_changed_photo_gets_a_new_thumbnail() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = photo(tmp.path(), "a.jpg", 640, 480);
        let before = request_of(&path, true);
        render(&before, &cache, None).unwrap();
        // The file is replaced by another picture of another size.
        photo(tmp.path(), "a.jpg", 800, 600);
        let after = request_of(&path, true);
        assert_ne!(
            cache_name(&before.path, before.size, before.mtime),
            cache_name(&after.path, after.size, after.mtime)
        );
        render(&after, &cache, None).unwrap();
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 2);
    }

    #[test]
    fn a_damaged_cache_file_is_made_again() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = photo(tmp.path(), "a.jpg", 640, 480);
        let req = request_of(&path, true);
        std::fs::create_dir_all(&cache).unwrap();
        let file = cache.join(cache_name(&req.path, req.size, req.mtime));
        std::fs::write(&file, b"not a jpeg").unwrap();
        let made = render(&req, &cache, None).unwrap().unwrap();
        assert_eq!((made.width, made.height), (480, 360));
        assert!(std::fs::metadata(&file).unwrap().len() > 100);
    }

    #[test]
    fn a_file_that_is_no_picture_is_a_failure_and_leaves_no_cache_file() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = tmp.path().join("broken.jpg");
        std::fs::write(&path, b"this is not a photo at all").unwrap();
        let req = request_of(&path, true);
        assert!(matches!(
            render(&req, &cache, None),
            Err(Failure::Picture(_))
        ));
        assert!(!cache.exists() || std::fs::read_dir(&cache).unwrap().count() == 0);
        // And a file that is gone.
        let gone = Request {
            path: tmp.path().join("gone.jpg"),
            ..req
        };
        assert!(render(&gone, &cache, None).is_err());
    }

    #[test]
    fn a_cancelled_decode_is_not_a_failure_of_the_photo() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = photo(tmp.path(), "a.jpg", 640, 480);
        let token = CancelToken::new();
        token.cancel();
        let req = request_of(&path, true);
        assert!(matches!(
            render(&req, &cache, Some(&token)),
            Err(Failure::Cancelled)
        ));
        assert!(!cache.exists() || std::fs::read_dir(&cache).unwrap().count() == 0);
    }

    #[test]
    fn a_placeholder_is_offered_only_before_the_thumbnail_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let path = photo(tmp.path(), "a.jpg", 640, 480);
        let req = request_of(&path, true);
        // A plain JPEG has no embedded picture: no placeholder, and no error either.
        assert!(placeholder(&req, &cache).is_none());
        // A request that is not shown never asks for one.
        assert!(placeholder(&request_of(&path, false), &cache).is_none());
    }

    #[test]
    fn asking_for_nothing_starts_no_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let thumbs = PhotoThumbs::in_dir(Some(tmp.path().join("cache")), || {});
        thumbs.submit(Vec::new());
        thumbs.reset();
        assert!(!thumbs.shared.started.load(Ordering::Acquire));
        // The first real request starts them.
        let path = photo(tmp.path(), "a.jpg", 64, 48);
        thumbs.submit(vec![request_of(&path, true)]);
        assert!(thumbs.shared.started.load(Ordering::Acquire));
    }

    #[test]
    fn the_threads_deliver_what_is_wanted_first_and_the_window_takes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let rung = Arc::new(AtomicUsize::new(0));
        let r = rung.clone();
        let thumbs = PhotoThumbs::in_dir(Some(tmp.path().join("cache")), move || {
            r.fetch_add(1, Ordering::SeqCst);
        });
        let paths: Vec<PathBuf> = (0..4)
            .map(|i| photo(tmp.path(), &format!("p{i}.jpg"), 320, 240))
            .collect();
        thumbs.submit(paths.iter().map(|p| request_of(p, true)).collect());
        let started = std::time::Instant::now();
        let mut got: Vec<Delivery> = Vec::new();
        while got.len() < 4 && started.elapsed() < Duration::from_secs(20) {
            got.extend(thumbs.take());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got.len(), 4, "pictures delivered");
        assert!(got.iter().all(|d| !d.placeholder));
        // A picture smaller than the thumbnail is not enlarged.
        assert!(got.iter().all(|d| d.image.width() == 320));
        let mut names: Vec<_> = got.iter().map(|d| d.path.clone()).collect();
        names.sort();
        assert_eq!(names, paths);
        assert!(rung.load(Ordering::SeqCst) >= 1);
        assert_eq!(thumbs.queued(), 0);
        // Dropping stops the threads (they end at their next wake-up).
        drop(thumbs);
    }
}
