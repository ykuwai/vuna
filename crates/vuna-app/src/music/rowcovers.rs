//! The small covers of the songs a song's play page lists (Up next and the list): found and
//! decoded on a worker, a batch at a time, only for the songs around the one playing, and kept
//! while the window lives. A song's own picture comes from the cover cache (`covers`), else its
//! folder's cover; one without either shows the note.

use crate::sync::MutexExt;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use vuna_library::Library;

/// The long side of a row's cover (64 logical pixels, twice that on a sharp screen).
const EDGE: u32 = 128;

type Made = Vec<(PathBuf, Option<SharedPixelBuffer<Rgba8Pixel>>)>;

#[derive(Default)]
pub struct RowCovers {
    /// What was made: the picture, or `None` for a song without any cover.
    shown: HashMap<PathBuf, Option<slint::Image>>,
    asked: HashSet<PathBuf>,
    inbox: Arc<Mutex<Made>>,
    busy: Arc<AtomicBool>,
}

impl RowCovers {
    /// The cover of `path`, when it was made and there is one.
    pub fn get(&self, path: &Path) -> Option<slint::Image> {
        self.shown.get(path).cloned().flatten()
    }

    /// The song at `path` changed (a new cover written into it): its cover is made again.
    pub fn forget(&mut self, path: &Path) {
        self.shown.remove(path);
        self.asked.remove(path);
    }

    /// Takes what the worker made. True when anything came.
    pub fn take(&mut self) -> bool {
        let made = std::mem::take(&mut *self.inbox.locked());
        let any = !made.is_empty();
        for (path, pixels) in made {
            self.shown
                .insert(path, pixels.map(slint::Image::from_rgba8));
        }
        any
    }

    /// Asks for the covers of `paths` that were not asked for yet; `ring` is called when they
    /// are in. One batch at a time: the next ask after it is done brings the rest.
    pub fn ask(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        lib: Option<Arc<Library>>,
        ring: impl Fn() + Send + 'static,
    ) {
        if self.busy.load(Ordering::Acquire) {
            return;
        }
        let wanted: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !self.asked.contains(p))
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.asked.extend(wanted.iter().cloned());
        let (inbox, busy) = (self.inbox.clone(), self.busy.clone());
        busy.store(true, Ordering::Release);
        let started = crate::spawn::named("vuna-row-covers", move || {
            let mut folders: HashMap<PathBuf, (Vec<vuna_library::AudioEntry>, Option<PathBuf>)> =
                HashMap::new();
            for path in wanted {
                let cover = cover_of(lib.as_deref(), &path, &mut folders);
                let pixels = cover.as_deref().and_then(decode);
                inbox.locked().push((path, pixels));
            }
            busy.store(false, Ordering::Release);
            ring();
        });
        if !started {
            self.busy.store(false, Ordering::Release);
        }
    }
}

/// The picture to show for the song at `path`: its own (cached by the music scan), else its
/// folder's. Blocking; `folders` keeps what one folder said for the next song of it.
fn cover_of(
    lib: Option<&Library>,
    path: &Path,
    folders: &mut HashMap<PathBuf, (Vec<vuna_library::AudioEntry>, Option<PathBuf>)>,
) -> Option<PathBuf> {
    let dir = path.parent()?;
    let (rows, folder_cover) = folders.entry(dir.to_path_buf()).or_insert_with(|| {
        let rows = lib
            .and_then(|lib| lib.audio_in_folder(dir).ok())
            .unwrap_or_default();
        (rows, vuna_audio::cover::find_folder_cover(dir))
    });
    let name = path.file_name();
    rows.iter()
        .find(|r| r.path.file_name() == name && r.meta.has_embedded_cover)
        .and_then(|r| super::covers::cached(&r.meta.media))
        .or_else(|| folder_cover.clone())
}

fn decode(path: &Path) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let options = vuna_image::DecodeOptions {
        max_size: Some((EDGE, EDGE)),
        prefer_scaled: true,
        ..Default::default()
    };
    let image = vuna_image::decode(path, &options).ok()?;
    Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        &image.rgba,
        image.width,
        image.height,
    ))
}
