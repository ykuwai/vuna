//! Reading the video's packet index and its waveform on worker threads, and finding the ffmpeg
//! to use (the user's own, chosen in the settings, or the one vuna finds).

use super::*;

/// Packet indexes kept in memory across editors (one per recently edited file).
pub(super) const CACHED_INDEXES: usize = 3;

/// Reading the packet index.
pub(super) enum Load {
    Reading,
    Ready(Arc<MediaIndex>),
    /// The file could not be read; the message is ffprobe's.
    Failed(String),
    NoTool,
    OldTool(String),
}

/// Packet indexes read lately, oldest first.
pub(super) type IndexCache = Mutex<Vec<(IndexKey, Arc<MediaIndex>)>>;

pub(super) fn index_cache() -> &'static IndexCache {
    static CACHE: OnceLock<IndexCache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// Waveforms read lately, oldest first, kept like the indexes: trimming a song again (or going
/// back to a video) shows its waveform at once instead of decoding it again.
type WaveCache = Mutex<Vec<(IndexKey, Arc<Peaks>)>>;

fn wave_cache() -> &'static WaveCache {
    static CACHE: OnceLock<WaveCache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// A file as it is now: an index stays valid while none of this changes.
#[derive(Clone, PartialEq)]
pub(super) struct IndexKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl IndexKey {
    fn of(path: &Path) -> Option<IndexKey> {
        let meta = std::fs::metadata(path).ok()?;
        Some(IndexKey {
            path: path.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// The ffmpeg in use, found once per settings path.
pub(super) type Tools = Mutex<Option<Result<Arc<Ffmpeg>, ToolProblem>>>;

pub(super) fn tools() -> &'static Tools {
    static TOOLS: OnceLock<Tools> = OnceLock::new();
    TOOLS.get_or_init(Mutex::default)
}

#[derive(Clone)]
pub(super) enum ToolProblem {
    Missing,
    Old(String),
}

pub(super) fn find_tools() -> Result<Arc<Ffmpeg>, ToolProblem> {
    if let Some(found) = tools().locked().clone() {
        return found;
    }
    let configured = settings_path();
    let found = match Ffmpeg::locate(configured.as_deref()) {
        Ok(f) => {
            tracing::info!("video editor uses {} ({:?})", f.ffmpeg.display(), f.caps);
            Ok(Arc::new(f))
        }
        Err(ExportError::ToolTooOld { path, missing }) => Err(ToolProblem::Old(format!(
            "{} lacks {missing}",
            path.display()
        ))),
        Err(_) => Err(ToolProblem::Missing),
    };
    *tools().locked() = Some(found.clone());
    found
}

pub(super) fn settings_path() -> Option<PathBuf> {
    settings::Settings::load().ffmpeg()
}

/// Saves the ffmpeg path, keeping the editor's other settings (the microphone, the timing).
pub(super) fn save_settings_path(path: &str) {
    settings::Settings::change(|s| s.set_ffmpeg(path));
    *tools().locked() = None;
}

/// Starts reading the packet index of `path` on a worker thread (or takes it from the cache).
pub(super) fn start_load(
    path: &Path,
    ui: &slint::Weak<AppWindow>,
) -> (Arc<Mutex<Load>>, CancelFlag) {
    let cancel = CancelFlag::new();
    let key = IndexKey::of(path);
    if let Some(key) = &key
        && let Some((_, index)) = index_cache().locked().iter().find(|(k, _)| k == key)
    {
        return (Arc::new(Mutex::new(Load::Ready(index.clone()))), cancel);
    }
    let load = Arc::new(Mutex::new(Load::Reading));
    let (out, flag, ui, path) = (load.clone(), cancel.clone(), ui.clone(), path.to_path_buf());
    crate::spawn::named("vuna-edit-index", move || {
        // An eject waits for this read (see `volumes::pending_work`).
        let _reading = crate::volumes::read_guard(&path);
        let result = match find_tools() {
            Err(ToolProblem::Missing) => Load::NoTool,
            Err(ToolProblem::Old(why)) => Load::OldTool(why),
            Ok(tools) => match tools.probe(&path, &flag) {
                // A video, or a song (cut by its sound).
                Ok(index)
                    if index.main_video().is_some() || vuna_videoedit::is_audio_only(&index) =>
                {
                    let index = Arc::new(index);
                    if let Some(key) = key {
                        let mut cache = index_cache().locked();
                        cache.retain(|(k, _)| k.path != key.path);
                        cache.push((key, index.clone()));
                        if cache.len() > CACHED_INDEXES {
                            cache.remove(0);
                        }
                    }
                    Load::Ready(index)
                }
                Ok(_) => Load::Failed("no video or audio stream".into()),
                Err(ExportError::Cancelled) => return,
                Err(e) => Load::Failed(e.to_string()),
            },
        };
        *out.locked() = result;
        crate::app::notify::tick(&ui);
    });
    (load, cancel)
}

/// The waveform's reader. Dropping it stops the ffmpeg it started.
#[derive(Default)]
pub(super) struct Wave {
    cancel: CancelFlag,
    ready: Arc<Mutex<Option<Arc<Peaks>>>>,
    /// Told to the window as `wave-id` (never 0).
    pub(super) id: i32,
    pub(super) peaks: Option<Arc<Peaks>>,
    /// What the window was last given: the editor, the view, the strip's width, the Original's
    /// regions.
    pub(super) pushed: Last<(i32, u64, u64, u64, u64)>,
}

impl Wave {
    /// Reads the waveform of the video's own sound on its timeline (the stream the mix uses,
    /// placed where it starts: a sound that starts late is drawn late too).
    pub(super) fn start(
        &mut self,
        path: &Path,
        index: Arc<MediaIndex>,
        wake: slint::Weak<AppWindow>,
    ) {
        let (out, cancel, path) = (self.ready.clone(), self.cancel.clone(), path.to_path_buf());
        let key = IndexKey::of(&path);
        if let Some(key) = &key
            && let Some((_, peaks)) = wave_cache().locked().iter().find(|(k, _)| k == key)
        {
            *out.locked() = Some(peaks.clone());
            return;
        }
        crate::spawn::named("vuna-edit-wave", move || {
            let Ok(tools) = find_tools() else { return };
            // An eject waits for this read (see `volumes::pending_work`).
            let _reading = crate::volumes::read_guard(&path);
            if let Ok(Some(peaks)) = tools.waveform_of_video(&path, &index, &cancel) {
                let peaks = Arc::new(peaks);
                if let Some(key) = key {
                    let mut cache = wave_cache().locked();
                    cache.retain(|(k, _)| k.path != key.path);
                    cache.push((key, peaks.clone()));
                    if cache.len() > CACHED_INDEXES {
                        cache.remove(0);
                    }
                }
                *out.locked() = Some(peaks);
                crate::app::notify::tick(&wake);
            }
        });
    }

    /// Takes the peaks once the worker has them.
    pub(super) fn pick_up(&mut self) {
        if self.peaks.is_none()
            && let Some(p) = self.ready.locked().take()
        {
            static NEXT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
            self.id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.peaks = Some(p);
        }
    }
}

impl Drop for Wave {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Editor {
    pub(super) fn load_state(&self) -> i32 {
        match &*self.load.locked() {
            Load::Reading => 0,
            Load::Ready(_) => 1,
            Load::Failed(_) => 2,
            Load::NoTool => 3,
            Load::OldTool(_) => 4,
        }
    }

    /// Takes the index once the worker has it.
    pub(super) fn pick_up_index(&mut self) {
        if self.index.is_some() {
            return;
        }
        let ready = match &*self.load.locked() {
            Load::Ready(index) => Some(index.clone()),
            _ => None,
        };
        let Some(index) = ready else { return };
        // The saved edit is of a video of another length (the file was replaced): it is set
        // aside, never written over, and the edit starts from the whole video. Compared with
        // the index's length, which the sidecar's came from (mpv's can differ).
        if !self.touched
            && let Some(sc) = &self.loaded
            && index.duration_secs.is_finite()
            && (sc.duration - index.duration_secs).abs() > 1.0
        {
            tracing::warn!(
                "edit of {} is of a video {:.1} s long, this one is {:.1} s: set aside",
                self.path.display(),
                sc.duration,
                index.duration_secs
            );
            match sidecar::quarantine(&self.path) {
                Ok(kept) => {
                    self.set_aside = kept.file_name().map(|n| n.to_string_lossy().into_owned());
                    if let Some(store) = self.store {
                        store.forget(&self.path);
                    }
                }
                Err(e) => tracing::warn!("edit of {} not set aside: {e}", self.path.display()),
            }
            self.start_over();
        }
        self.frame = index.frame_duration().unwrap_or(1.0 / 30.0);
        // mpv's duration and the container's can differ a little; the index decides.
        if (index.duration_secs - self.edl.duration()).abs() > 0.05
            && !self.edl.has_work()
            && index.duration_secs.is_finite()
            && index.duration_secs > 0.0
        {
            self.edl = EditList::new(index.duration_secs);
            self.strip.view = (0.0, index.duration_secs);
        }
        if let Ok(tools) = find_tools() {
            let smart = tools.supports(Precision::Smart, &index);
            self.export.smart_ok = smart.is_ok();
            self.export.exact_ok = tools.supports(Precision::Exact, &index).is_ok();
            if let Some(v) = index.main_video() {
                let info = &index.streams[v];
                self.export.codec = info.codec.to_uppercase();
                self.export.smart_why = reencode_reason(info, smart.err().as_deref());
            }
        }
        let has_audio = index
            .streams
            .iter()
            .any(|s| s.kind == Some(StreamKind::Audio));
        if has_audio && let Some(wake) = self.wake.clone() {
            self.strip.wave.start(&self.path, index.clone(), wake);
        }
        self.index = Some(index);
        self.version += 1;
    }
}

impl App {
    pub(super) fn pick_up_browsed(&mut self) {
        let chosen = self.slot().browsed.locked().take();
        if let Some(path) = chosen {
            self.video_edit_set_tool_path(&path.to_string_lossy());
        }
    }

    /// The settings field for ffmpeg: saved, then looked for again.
    pub(super) fn video_edit_set_tool_path(&mut self, path: &str) {
        save_settings_path(path);
        self.ui()
            .global::<VideoEditState>()
            .set_ffmpeg_path(path.trim().into());
        // Read the file again with the new tools.
        let weak = self.ui.clone();
        if let Some(e) = self.front_editor_mut()
            && e.index.is_none()
        {
            // The read with the old tools stops: its answer would be about them.
            e.load_cancel.cancel();
            let (load, cancel) = start_load(&e.path, &weak);
            e.load = load;
            e.load_cancel = cancel;
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    pub(super) fn video_edit_browse_tool(&self) {
        let slot_out = self.slot().browsed.clone();
        let (dialog, parent) = crate::dialog::parented(&self.ui(), rfd::AsyncFileDialog::new());
        let future = dialog.pick_file();
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        crate::spawn::named("vuna-file-dialog", move || {
            if let Some(file) = pollster::block_on(future) {
                *slot_out.locked() = Some(file.path().to_path_buf());
                crate::app::notify::tick(&weak);
            }
        });
    }
}
