//! The video editor of a window (phase E4, research in `docs/research/video-edit-2026-10.md`).
//!
//! The editor follows the video tab it was opened on. Its edit list only marks parts as kept or
//! removed; the file is never touched. Reading the packet index and exporting run on worker
//! threads with the sidecar ffmpeg (`vuna-videoedit`), and wake the window when they have news.
//! The strip's frames come from the same silent mpv thumbnailer as the chapter list.
//! Nothing here runs while the editor is closed, and nothing polls while it is open and idle.

use super::{EditKey, video_edit_available};
use crate::app::App;
use crate::chapter_thumbs::ChapterThumbs;
use crate::sync::MutexExt;
use crate::{AppWindow, EditMark, EditSegment, EditThumb, VideoEditState};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use vuna_core::{Clock, MediaId, PlayerCommand, SeekTarget, TabId};
use vuna_videoedit::edl::{neighbour_keyframes, snap};
use vuna_videoedit::{
    Backend, CancelFlag, EditList, ExportError, ExportPlan, ExportRequest, ExportResult, Ffmpeg,
    MediaIndex, PlanError, PlanOptions, PlanWarning, Precision, naming, plan,
};

/// How many earlier edit lists a window keeps, so closing and reopening the editor (or coming
/// back to a video) finds the cuts again.
const KEPT_LISTS: usize = 8;
/// The shortest stretch the strip zooms in to, seconds.
const MIN_SPAN: f64 = 2.0;
/// Packet indexes kept in memory across editors (one per recently edited file).
const CACHED_INDEXES: usize = 3;
/// How long a preview's skip waits for its seek before trying again.
const SKIP_RETRY: Duration = Duration::from_millis(400);
/// Keyframe ticks are drawn only when they are at least this far apart on average (px).
const TICK_ROOM: f64 = 8.0;
/// Snapping a split to a keyframe in fast mode, within this many pixels of the strip.
const SNAP_PX: f64 = 6.0;

/// The editor state of one window.
#[derive(Default)]
pub(crate) struct Slot {
    editor: Option<Editor>,
    /// Edit lists of videos edited earlier in this window, newest last.
    kept: Vec<(PathBuf, EditList)>,
    /// A file chosen in the "Browse" dialog for ffmpeg, waiting for the UI thread.
    browsed: Arc<Mutex<Option<PathBuf>>>,
}

/// Reading the packet index.
enum Load {
    Reading,
    Ready(Arc<MediaIndex>),
    /// The file could not be read; the message is ffprobe's.
    Failed(String),
    NoTool,
    OldTool(String),
}

/// An export in progress or finished.
#[derive(Default)]
struct JobShared {
    fraction: f64,
    result: Option<Result<ExportResult, ExportError>>,
}

enum Job {
    Idle,
    Running {
        cancel: CancelFlag,
        shared: Arc<Mutex<JobShared>>,
    },
    Done(ExportResult),
    Failed(ExportError),
    Cancelled,
}

struct Editor {
    tab: TabId,
    path: PathBuf,
    edl: EditList,
    load: Arc<Mutex<Load>>,
    load_cancel: CancelFlag,
    index: Option<Arc<MediaIndex>>,
    keyframes: Vec<f64>,
    frame: f64,
    /// The precision the export sheet shows, and which ones this file and ffmpeg allow.
    precision: Precision,
    smart_ok: bool,
    exact_ok: bool,
    /// Plans for the estimates, made when the edit list or the index changes.
    plans: [Option<Result<ExportPlan, PlanError>>; 3],
    plans_for: u64,
    selected: Option<usize>,
    view: (f64, f64),
    strip_px: f64,
    /// Width over height of the picture, for the size of the strip's frames: the player's
    /// until a frame is made, then the frame's (which is turned as the video is shown).
    aspect: f64,
    aspect_from_frame: bool,
    previewing: bool,
    /// The last seek a preview made, so a pending one is not sent again at once.
    preview_seek: Option<(f64, Instant)>,
    /// When the preview started, and whether the player was seen playing since: a pause after
    /// that ends the preview, the pause before the player starts does not.
    preview_since: Option<(Instant, bool)>,
    sheet_open: bool,
    job: Job,
    thumbs: Option<ChapterThumbs>,
    /// Bumped on every change of the edit list.
    version: u64,
    /// What the window last got, so an unchanged state is not pushed again.
    pushed: Option<Pushed>,
}

#[derive(Clone, PartialEq)]
struct Pushed {
    version: u64,
    view: (u64, u64),
    strip_px: u64,
    selected: Option<usize>,
    load_state: i32,
    precision: Precision,
    plans_for: u64,
    sheet_open: bool,
    job: u8,
}

/// Packet indexes read lately, oldest first.
type IndexCache = Mutex<Vec<(IndexKey, Arc<MediaIndex>)>>;

fn index_cache() -> &'static IndexCache {
    static CACHE: OnceLock<IndexCache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// A file as it is now: an index stays valid while none of this changes.
#[derive(Clone, PartialEq)]
struct IndexKey {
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
type Tools = Mutex<Option<Result<Arc<Ffmpeg>, ToolProblem>>>;

fn tools() -> &'static Tools {
    static TOOLS: OnceLock<Tools> = OnceLock::new();
    TOOLS.get_or_init(Mutex::default)
}

#[derive(Clone)]
enum ToolProblem {
    Missing,
    Old(String),
}

fn find_tools() -> Result<Arc<Ffmpeg>, ToolProblem> {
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

/// Where the editor's own settings live: only the ffmpeg path so far.
fn settings_file() -> Option<PathBuf> {
    crate::prefs::config_dir().map(|d| d.join("video-edit.json"))
}

fn settings_path() -> Option<PathBuf> {
    let text = std::fs::read_to_string(settings_file()?).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let path = value.get("ffmpeg")?.as_str()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

fn save_settings_path(path: &str) {
    let Some(file) = settings_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let value = serde_json::json!({ "ffmpeg": path.trim() });
    if let Err(e) = std::fs::write(&file, value.to_string()) {
        tracing::warn!("video editor settings not saved: {e}");
    }
    *tools().locked() = None;
}

/// Starts reading the packet index of `path` on a worker thread (or takes it from the cache).
fn start_load(path: &Path, ui: &slint::Weak<AppWindow>) -> (Arc<Mutex<Load>>, CancelFlag) {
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
                Ok(index) if index.main_video().is_some() => {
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
                Ok(_) => Load::Failed("no video stream".into()),
                Err(ExportError::Cancelled) => return,
                Err(e) => Load::Failed(e.to_string()),
            },
        };
        *out.locked() = result;
        crate::app::notify::tick(&ui);
    });
    (load, cancel)
}

impl Editor {
    fn new(
        tab: TabId,
        path: PathBuf,
        duration: f64,
        edl: Option<EditList>,
        ui: &slint::Weak<AppWindow>,
    ) -> Editor {
        let (load, load_cancel) = start_load(&path, ui);
        let edl = edl.unwrap_or_else(|| EditList::new(duration.max(0.001)));
        let full = (0.0, edl.duration());
        Editor {
            tab,
            path,
            edl,
            load,
            load_cancel,
            index: None,
            keyframes: Vec::new(),
            frame: 1.0 / 30.0,
            precision: Precision::Fast,
            smart_ok: false,
            exact_ok: false,
            plans: [None, None, None],
            plans_for: u64::MAX,
            selected: None,
            view: full,
            strip_px: 800.0,
            aspect: 16.0 / 9.0,
            aspect_from_frame: false,
            previewing: false,
            preview_seek: None,
            preview_since: None,
            sheet_open: false,
            job: Job::Idle,
            thumbs: None,
            version: 0,
            pushed: None,
        }
    }

    fn exporting(&self) -> bool {
        matches!(self.job, Job::Running { .. })
    }

    fn load_state(&self) -> i32 {
        match &*self.load.locked() {
            Load::Reading => 0,
            Load::Ready(_) => 1,
            Load::Failed(_) => 2,
            Load::NoTool => 3,
            Load::OldTool(_) => 4,
        }
    }

    /// Takes the index once the worker has it.
    fn pick_up_index(&mut self) {
        if self.index.is_some() {
            return;
        }
        let ready = match &*self.load.locked() {
            Load::Ready(index) => Some(index.clone()),
            _ => None,
        };
        let Some(index) = ready else { return };
        self.keyframes = index.keyframes();
        self.frame = index.frame_duration().unwrap_or(1.0 / 30.0);
        // mpv's duration and the container's can differ a little; the index decides.
        if (index.duration_secs - self.edl.duration()).abs() > 0.05
            && !self.edl.is_modified()
            && index.duration_secs > 0.0
        {
            self.edl = EditList::new(index.duration_secs);
            self.view = (0.0, index.duration_secs);
        }
        if let Ok(tools) = find_tools() {
            self.smart_ok = tools.supports(Precision::Smart, &index).is_ok();
            self.exact_ok = tools.supports(Precision::Exact, &index).is_ok();
        }
        self.index = Some(index);
        self.version += 1;
    }

    fn changed(&mut self) {
        self.version += 1;
        if let Some(i) = self.selected
            && i >= self.edl.segments().len()
        {
            self.selected = None;
        }
    }

    fn options(precision: Precision) -> PlanOptions {
        PlanOptions {
            precision,
            ..PlanOptions::default()
        }
    }

    /// The plans for the three precisions, for the marks and the estimates.
    fn refresh_plans(&mut self) {
        let Some(index) = self.index.clone() else {
            return;
        };
        if self.plans_for == self.version {
            return;
        }
        let keep = self.edl.kept_ranges();
        self.plans[0] = Some(plan(&index, &keep, &Self::options(Precision::Fast)));
        self.plans[1] = self
            .smart_ok
            .then(|| plan(&index, &keep, &Self::options(Precision::Smart)));
        self.plans[2] = self
            .exact_ok
            .then(|| plan(&index, &keep, &Self::options(Precision::Exact)));
        self.plans_for = self.version;
    }

    fn fast_plan(&self) -> Option<&ExportPlan> {
        self.plans[0].as_ref()?.as_ref().ok()
    }

    /// The segment the tools act on: the chosen one, else the one under the playhead.
    fn target_segment(&self, position: f64) -> usize {
        self.selected
            .unwrap_or_else(|| self.edl.segment_at(position))
    }

    fn set_view(&mut self, start: f64, span: f64) {
        let total = self.edl.duration();
        let span = span.clamp(MIN_SPAN.min(total), total);
        let start = start.clamp(0.0, (total - span).max(0.0));
        self.view = (start, start + span);
    }

    /// Keeps the playhead inside the view while playing (a page at a time).
    fn follow(&mut self, position: f64) {
        let (a, b) = self.view;
        let span = b - a;
        if span >= self.edl.duration() - 1e-6 {
            return;
        }
        if position > b || position < a {
            self.set_view(position - span * 0.1, span);
        }
    }

    /// The strip's frame times: a grid of steps that stays put while scrolling, so frames are
    /// reused. Each tile is `(start, end, time of its frame)`.
    fn tiles(&self, aspect: f64) -> Vec<(f64, f64, f64)> {
        let (a, b) = self.view;
        let span = (b - a).max(1e-3);
        let tile_px = (64.0 * aspect).clamp(48.0, 200.0);
        let count = (self.strip_px / tile_px).ceil().max(1.0);
        let step = nice_step(span / count);
        let first = (a / step).floor() as i64;
        let last = (b / step).ceil() as i64;
        (first..last)
            .map(|k| {
                let s = k as f64 * step;
                let e = (s + step).min(self.edl.duration());
                (
                    s,
                    e,
                    (s + step * 0.5).min(self.edl.duration() - 0.05).max(0.0),
                )
            })
            .filter(|(s, e, _)| e > s)
            .collect()
    }
}

/// The step from a list of round values that is at least `raw` seconds.
fn nice_step(raw: f64) -> f64 {
    const STEPS: [f64; 22] = [
        0.1, 0.2, 0.25, 0.5, 1.0, 2.0, 2.5, 5.0, 10.0, 15.0, 20.0, 30.0, 60.0, 120.0, 180.0, 300.0,
        600.0, 900.0, 1200.0, 1800.0, 3600.0, 7200.0,
    ];
    STEPS.iter().copied().find(|s| *s >= raw).unwrap_or(raw)
}

impl App {
    fn slot(&self) -> &Slot {
        &self.video_edit.inner
    }

    fn slot_mut(&mut self) -> &mut Slot {
        &mut self.video_edit.inner
    }

    /// The editor, when it belongs to the video tab in front.
    fn front_editor(&self) -> Option<&Editor> {
        let e = self.slot().editor.as_ref()?;
        (self.has_media() && !self.photo_mode() && !self.showing_home && e.tab == self.tab().id)
            .then_some(e)
    }

    fn front_editor_mut(&mut self) -> Option<&mut Editor> {
        let front = self.has_media()
            && !self.photo_mode()
            && !self.showing_home
            && self
                .slot()
                .editor
                .as_ref()
                .is_some_and(|e| e.tab == self.tab().id);
        if front {
            self.slot_mut().editor.as_mut()
        } else {
            None
        }
    }

    /// Whether the editor is open over the video in front (for the keymap).
    pub fn video_editing(&self) -> bool {
        self.front_editor().is_some()
    }

    /// E, the control bar's button and the menu: opens the editor on the video in front, or
    /// closes it.
    pub fn video_edit_toggle(&mut self) {
        if self.front_editor().is_some() {
            self.video_edit_close();
        } else {
            self.video_edit_open();
        }
    }

    fn video_edit_open(&mut self) {
        if !video_edit_available() || !self.has_media() || self.photo_mode() || self.showing_home {
            return;
        }
        let Some(path) = self.tab().path.clone() else {
            return;
        };
        let duration = self.duration();
        if duration <= 0.0 {
            return;
        }
        // An editor still exporting for another video keeps running and is not replaced.
        if self.slot().editor.as_ref().is_some_and(Editor::exporting) {
            return;
        }
        self.stash_editor();
        let tab = self.tab().id;
        let slot = self.slot_mut();
        let edl = slot
            .kept
            .iter()
            .position(|(p, _)| *p == path)
            .map(|i| slot.kept.remove(i).1);
        let editor = Editor::new(tab, path, duration, edl, &self.ui.clone());
        self.slot_mut().editor = Some(editor);
        self.video_edit_sync();
    }

    /// Puts the open editor's edit list aside and drops the editor.
    fn stash_editor(&mut self) {
        let slot = self.slot_mut();
        if let Some(e) = slot.editor.take() {
            e.load_cancel.cancel();
            if e.edl.is_modified() {
                slot.kept.retain(|(p, _)| *p != e.path);
                slot.kept.push((e.path.clone(), e.edl.clone()));
                if slot.kept.len() > KEPT_LISTS {
                    slot.kept.remove(0);
                }
            }
        }
    }

    fn video_edit_close(&mut self) {
        if self.slot().editor.as_ref().is_some_and(Editor::exporting) {
            return;
        }
        self.stash_editor();
        let ui = self.ui();
        ui.global::<VideoEditState>().set_open(false);
        ui.global::<VideoEditState>().set_sheet_open(false);
    }

    /// Esc: the export sheet first, then the editor. `false` when neither is open.
    pub fn video_edit_escape(&mut self) -> bool {
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        if e.sheet_open {
            if !e.exporting() {
                e.sheet_open = false;
                if !matches!(e.job, Job::Running { .. }) {
                    e.job = Job::Idle;
                }
                e.pushed = None;
                self.video_edit_sync();
            }
            return true;
        }
        if e.exporting() {
            return true;
        }
        self.video_edit_close();
        true
    }

    /// The editor's keys and tool buttons.
    pub fn video_edit_key(&mut self, key: EditKey) {
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.index.is_none() && !matches!(key, EditKey::Undo | EditKey::Redo) {
            return;
        }
        let mut seek: Option<f64> = None;
        let mut play: Option<bool> = None;
        match key {
            EditKey::Split => {
                // In fast mode a split close to a keyframe goes onto it: that cut is exact.
                let tolerance = SNAP_PX * (e.view.1 - e.view.0) / e.strip_px.max(1.0);
                let at = if e.precision == Precision::Fast {
                    snap(position, &e.keyframes, tolerance.min(e.frame * 3.0))
                } else {
                    position
                };
                if let Some(i) = e.edl.split(at) {
                    // The part after the playhead is chosen, ready to be removed.
                    e.selected = Some(if position >= at {
                        i
                    } else {
                        i.saturating_sub(1)
                    });
                    e.changed();
                }
            }
            EditKey::Remove => {
                let i = e.target_segment(position);
                if e.edl.toggle(i) {
                    e.selected = Some(i);
                    e.changed();
                }
            }
            EditKey::StartHere => {
                if e.edl.trim_start(position) {
                    e.selected = None;
                    e.changed();
                }
            }
            EditKey::EndHere => {
                if e.edl.trim_end(position) {
                    e.selected = None;
                    e.changed();
                }
            }
            EditKey::KeyframePrev | EditKey::KeyframeNext => {
                let (before, after) = neighbour_keyframes(position, &e.keyframes);
                seek = if key == EditKey::KeyframePrev {
                    before
                } else {
                    after
                };
            }
            EditKey::Undo => {
                if e.edl.undo() {
                    e.selected = None;
                    e.changed();
                }
            }
            EditKey::Redo => {
                if e.edl.redo() {
                    e.selected = None;
                    e.changed();
                }
            }
            EditKey::Preview => {
                if e.previewing {
                    e.previewing = false;
                    play = Some(false);
                } else if e.edl.is_modified() {
                    e.previewing = true;
                    e.preview_seek = None;
                    e.preview_since = Some((Instant::now(), false));
                    let ranges = e.edl.kept_ranges();
                    // From where the playhead is, or from the start of the result when the
                    // playhead is past its end or inside a removed part at the end.
                    let at_end = ranges.last().is_none_or(|r| position >= r.1 - e.frame);
                    if at_end {
                        seek = ranges.first().map(|r| r.0);
                    } else if let Some(t) = e.edl.skip_target(position) {
                        seek = Some(t);
                    }
                    play = Some(true);
                }
            }
        }
        if let Some(t) = seek {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        match play {
            Some(true) if paused => self.apply(PlayerCommand::Play),
            Some(false) if !paused => self.apply(PlayerCommand::Pause),
            _ => {}
        }
        self.video_edit_sync();
    }

    /// Runs on every sync of the window: follows the tab in front, picks up the workers' news,
    /// skips removed parts while previewing, and hands the window what changed.
    pub fn video_edit_sync(&mut self) {
        self.pick_up_browsed();
        let ui = self.ui();
        let state = ui.global::<VideoEditState>();
        // The editor's video was replaced in its tab: its cuts are put aside.
        let replaced = self.slot().editor.as_ref().is_some_and(|e| {
            !e.exporting()
                && self.tabs.iter().find(|t| t.id == e.tab).is_none_or(|t| {
                    t.path.as_deref() != Some(e.path.as_path()) || t.photo.is_some()
                })
        });
        if replaced {
            self.stash_editor();
        }
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            if state.get_open() {
                state.set_open(false);
                state.set_sheet_open(false);
            }
            return;
        };
        e.pick_up_index();
        let job_changed = poll_job(e);
        if e.index.is_some() && (e.sheet_open || e.precision == Precision::Fast) {
            e.refresh_plans();
        }

        // Previewing the result: removed parts are skipped, the end stops.
        let mut seek: Option<f64> = None;
        let mut pause = false;
        if e.previewing {
            let (since, seen_playing) = e.preview_since.unwrap_or((Instant::now(), true));
            if !paused && !seen_playing {
                e.preview_since = Some((since, true));
            }
            if paused {
                // Paused by the user once playing (or never started): the preview is over.
                if seen_playing || since.elapsed() > Duration::from_secs(2) {
                    e.previewing = false;
                }
            } else if let Some(target) = e.edl.skip_target(position) {
                let fresh = e
                    .preview_seek
                    .is_none_or(|(t, at)| (t - target).abs() > 1e-3 || at.elapsed() > SKIP_RETRY);
                if target >= e.edl.duration() - e.frame {
                    pause = true;
                    e.previewing = false;
                } else if fresh {
                    seek = Some(target);
                    e.preview_seek = Some((target, Instant::now()));
                }
            } else if let Some(last) = e.edl.kept_ranges().last()
                && position >= last.1 - e.frame * 0.5
            {
                pause = true;
                e.previewing = false;
            }
        }
        if !paused {
            e.follow(position);
        }
        let window_open = !state.get_open();
        push_state(e, &ui, position, window_open || job_changed);
        if window_open {
            state.set_open(true);
        }
        if let Some(t) = seek {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        if pause {
            self.apply(PlayerCommand::Pause);
        }
        self.want_strip_frames();
    }

    /// Asks the thumbnailer for the strip's frames (made once the video's fingerprint is known).
    fn want_strip_frames(&mut self) {
        let media: Option<MediaId> = self.tab().media.clone();
        let aspect = self
            .state()
            .media
            .as_ref()
            .and_then(|m| Some(f64::from(m.width?) / f64::from(m.height?.max(1))))
            .unwrap_or(16.0 / 9.0);
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.index.is_none() {
            return;
        }
        if e.thumbs.is_none() {
            let Some(media) = media else { return };
            e.thumbs = Some(ChapterThumbs::new(media, &e.path, move || {
                crate::app::notify::tick(&weak)
            }));
        }
        if !e.aspect_from_frame {
            e.aspect = aspect;
        }
        let tiles = e.tiles(e.aspect);
        let Some(thumbs) = e.thumbs.as_ref() else {
            return;
        };
        // The middle of the view first.
        let mid = (e.view.0 + e.view.1) / 2.0;
        let mut order: Vec<f64> = tiles.iter().map(|t| t.2).collect();
        order.sort_by(|a, b| (a - mid).abs().total_cmp(&(b - mid).abs()));
        thumbs.want(&order);
    }

    fn pick_up_browsed(&mut self) {
        let chosen = self.slot().browsed.locked().take();
        if let Some(path) = chosen {
            self.video_edit_set_tool_path(&path.to_string_lossy());
        }
    }

    /// The settings field for ffmpeg: saved, then looked for again.
    fn video_edit_set_tool_path(&mut self, path: &str) {
        save_settings_path(path);
        self.ui()
            .global::<VideoEditState>()
            .set_ffmpeg_path(path.trim().into());
        // Read the file again with the new tools.
        let weak = self.ui.clone();
        if let Some(e) = self.front_editor_mut()
            && e.index.is_none()
        {
            let (load, cancel) = start_load(&e.path, &weak);
            e.load = load;
            e.load_cancel = cancel;
            e.pushed = None;
        }
        self.video_edit_sync();
    }

    fn video_edit_browse_tool(&self) {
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

    fn video_edit_pick(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let t = t.clamp(0.0, e.edl.duration());
        e.selected = Some(e.edl.segment_at(t));
        e.previewing = false;
        self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        self.video_edit_sync();
    }

    fn video_edit_scrub(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let t = t.clamp(0.0, e.edl.duration());
        self.tab().scrub(t);
    }

    fn video_edit_zoom(&mut self, factor: f64, anchor: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let (a, b) = e.view;
        let span = b - a;
        let at = a + span * anchor.clamp(0.0, 1.0);
        let new_span = span * factor;
        e.set_view(at - new_span * anchor, new_span);
        self.video_edit_sync();
    }

    fn video_edit_scroll(&mut self, fraction: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let span = e.view.1 - e.view.0;
        e.set_view(e.view.0 + span * fraction, span);
        self.video_edit_sync();
    }

    fn video_edit_strip(&mut self, px: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if (e.strip_px - px).abs() >= 1.0 {
            e.strip_px = px.max(1.0);
            self.video_edit_sync();
        }
    }

    fn video_edit_sheet(&mut self, open: bool) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.exporting() {
            return;
        }
        e.sheet_open = open;
        if !open {
            e.job = Job::Idle;
        }
        e.pushed = None;
        self.video_edit_sync();
    }

    fn video_edit_precision(&mut self, p: i32) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let precision = match p {
            1 if e.smart_ok => Precision::Smart,
            2 if e.exact_ok => Precision::Exact,
            _ => Precision::Fast,
        };
        if precision != e.precision && !e.exporting() {
            e.precision = precision;
            if !matches!(e.job, Job::Running { .. }) {
                e.job = Job::Idle;
            }
        }
        self.video_edit_sync();
    }

    fn video_edit_export(&mut self) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let Some(index) = e.index.clone() else { return };
        if e.exporting() || !e.edl.is_modified() {
            return;
        }
        let tools = match find_tools() {
            Ok(t) => t,
            Err(_) => {
                e.job = Job::Failed(ExportError::ToolMissing);
                self.video_edit_sync();
                return;
            }
        };
        e.previewing = false;
        let keep = e.edl.kept_ranges();
        let planned = match plan(&index, &keep, &Editor::options(e.precision)) {
            Ok(p) => p,
            Err(err) => {
                e.job = Job::Failed(ExportError::Plan(err));
                self.video_edit_sync();
                return;
            }
        };
        let request = ExportRequest {
            source: e.path.clone(),
            index,
            plan: planned,
            dest_dir: None,
        };
        let cancel = CancelFlag::new();
        let shared = Arc::new(Mutex::new(JobShared::default()));
        let (flag, out) = (cancel.clone(), shared.clone());
        let started = crate::spawn::named("vuna-edit-export", move || {
            let _reading = crate::volumes::read_guard(&request.source);
            let mut last = Instant::now() - Duration::from_secs(1);
            let result = tools.export(
                &request,
                &mut |p| {
                    out.locked().fraction = p.fraction;
                    // A redraw at most a few times a second.
                    if last.elapsed() >= Duration::from_millis(200) {
                        last = Instant::now();
                        crate::app::notify::tick(&weak);
                    }
                },
                &flag,
            );
            if let Err(err) = &result {
                tracing::warn!("video export failed: {err}");
            }
            out.locked().result = Some(result);
            crate::app::notify::tick(&weak);
        });
        if started {
            e.job = Job::Running { cancel, shared };
            e.sheet_open = true;
        }
        self.video_edit_sync();
    }

    fn video_edit_cancel(&mut self) {
        if let Some(e) = self.slot().editor.as_ref()
            && let Job::Running { cancel, .. } = &e.job
        {
            cancel.cancel();
        }
    }

    fn video_edit_result(&self) -> Option<PathBuf> {
        match &self.front_editor()?.job {
            Job::Done(r) => Some(r.path.clone()),
            _ => None,
        }
    }
}

/// Moves a finished export's result into the editor. `true` when something changed.
fn poll_job(e: &mut Editor) -> bool {
    let Job::Running { shared, .. } = &e.job else {
        return false;
    };
    let Some(result) = shared.locked().result.take() else {
        return false;
    };
    e.job = match result {
        Ok(r) => Job::Done(r),
        Err(ExportError::Cancelled) => Job::Cancelled,
        Err(err) => Job::Failed(err),
    };
    e.sheet_open = true;
    true
}

/// Hands the window the editor's state. The models are rebuilt only when something they show
/// changed; the playhead and the progress are cheap and always set.
fn push_state(e: &mut Editor, ui: &AppWindow, position: f64, force: bool) {
    let st = ui.global::<VideoEditState>();
    st.set_position(position as f32);
    st.set_previewing(e.previewing);
    if let Job::Running { shared, .. } = &e.job {
        st.set_progress(shared.locked().fraction as f32);
    }
    let now = Pushed {
        version: e.version,
        view: (e.view.0.to_bits(), e.view.1.to_bits()),
        strip_px: e.strip_px as u64,
        selected: e.selected,
        load_state: e.load_state(),
        precision: e.precision,
        plans_for: e.plans_for,
        sheet_open: e.sheet_open,
        job: match e.job {
            Job::Idle => 0,
            Job::Running { .. } => 1,
            Job::Done(_) => 2,
            Job::Failed(_) => 3,
            Job::Cancelled => 4,
        },
    };
    let same = !force && e.pushed.as_ref() == Some(&now);
    // Frames arrive on their own: the strip's are looked at on every sync while the editor
    // shows (cheap, `ChapterThumbs` keeps the images it made).
    push_frames(e, ui);
    if same {
        return;
    }
    e.pushed = Some(now);

    let total = e.edl.duration();
    st.set_duration(total as f32);
    st.set_ready(e.index.is_some());
    st.set_state(e.load_state());
    let detail = match &*e.load.locked() {
        Load::Failed(why) | Load::OldTool(why) => why.clone(),
        _ => String::new(),
    };
    let (a, b) = e.view;
    st.set_view_start(a as f32);
    st.set_view_end(b as f32);

    // Only what is in view.
    let segments: Vec<EditSegment> = e
        .edl
        .segments()
        .iter()
        .enumerate()
        .filter(|(_, s)| s.end > a && s.start < b)
        .map(|(i, s)| EditSegment {
            start: s.start as f32,
            end: s.end as f32,
            kept: s.kept,
            selected: e.selected == Some(i),
        })
        .collect();
    st.set_segments(ModelRc::new(VecModel::from(segments)));
    let visible: Vec<f32> = {
        let lo = e.keyframes.partition_point(|k| *k < a);
        let hi = e.keyframes.partition_point(|k| *k <= b);
        let n = hi.saturating_sub(lo);
        if n > 0 && e.strip_px / (n as f64) >= TICK_ROOM {
            e.keyframes[lo..hi].iter().map(|k| *k as f32).collect()
        } else {
            Vec::new()
        }
    };
    st.set_keyframes(ModelRc::new(VecModel::from(visible)));
    let target = e.selected;
    st.set_has_selection(target.is_some());
    st.set_selected_kept(
        target
            .and_then(|i| e.edl.segments().get(i))
            .is_none_or(|s| s.kept),
    );
    st.set_can_undo(e.edl.can_undo());
    st.set_can_redo(e.edl.can_redo());
    st.set_modified(e.edl.is_modified());
    st.set_kept_length(Clock(e.edl.kept_duration()).to_string().into());
    st.set_full_length(Clock(total).to_string().into());

    // The marks of fast mode: where the cuts really land.
    let mut marks = Vec::new();
    let mut merged = 0;
    if let Some(p) = e.fast_plan() {
        let half = e.frame * 0.5;
        for k in &p.kept {
            let ((ra, rb), (ea, eb)) = (k.requested, k.effective);
            if (ea - ra).abs() > half {
                marks.push(EditMark {
                    from: ra as f32,
                    at: ea as f32,
                    extra: ea < ra,
                });
            }
            if (eb - rb).abs() > half && rb < total - half {
                marks.push(EditMark {
                    from: rb as f32,
                    at: eb as f32,
                    extra: eb > rb,
                });
            }
        }
        merged = p
            .warnings
            .iter()
            .filter(|w| matches!(w, PlanWarning::MergedCut { .. }))
            .count();
    }
    if e.precision != Precision::Fast {
        marks.clear();
    }
    st.set_marks(ModelRc::new(VecModel::from(marks)));
    st.set_merged(merged as i32);

    // The sheet.
    st.set_sheet_open(e.sheet_open);
    st.set_precision(match e.precision {
        Precision::Fast => 0,
        Precision::Smart => 1,
        Precision::Exact => 2,
    });
    st.set_smart_ok(e.smart_ok && matches!(e.plans[1], Some(Ok(_))));
    st.set_exact_ok(e.exact_ok);
    let mut mb = [0f32; 3];
    let mut secs = [0f32; 3];
    if let Some(index) = &e.index {
        for (i, p) in e.plans.iter().enumerate() {
            if let Some(Ok(p)) = p {
                mb[i] = (p.estimated_bytes as f64 / 1_048_576.0) as f32;
                secs[i] = vuna_videoedit::plan::estimate_seconds(p, index) as f32;
            }
        }
    }
    st.set_est_mb(ModelRc::new(VecModel::from(mb.to_vec())));
    st.set_est_secs(ModelRc::new(VecModel::from(secs.to_vec())));
    st.set_out_name(output_name(e).into());
    st.set_max_parts(PlanOptions::default().max_ranges as i32);
    let (job, job_error, job_detail) = match &e.job {
        Job::Idle => (0, 0, String::new()),
        Job::Running { .. } => (1, 0, String::new()),
        Job::Done(r) if r.report.ok() => (2, 0, String::new()),
        Job::Done(r) => (3, 0, describe_problems(r)),
        Job::Failed(err) => {
            let code = match err {
                ExportError::NoSpace { .. } => 1,
                ExportError::ReadOnly(_) => 2,
                ExportError::Plan(PlanError::TooManySegments { .. }) => 3,
                ExportError::Plan(PlanError::NothingKept) => 4,
                ExportError::ToolMissing => 5,
                _ => 0,
            };
            (4, code, error_detail(err))
        }
        Job::Cancelled => (5, 0, String::new()),
    };
    st.set_job(job);
    st.set_job_error(job_error);
    st.set_detail(
        if job == 0 || job == 1 {
            detail
        } else {
            job_detail
        }
        .into(),
    );
    if let Job::Done(r) = &e.job {
        st.set_out_name(
            r.path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
                .into(),
        );
    }
}

/// The strip's frames: every tile of the view, with its picture once made.
fn push_frames(e: &mut Editor, ui: &AppWindow) {
    let Some(thumbs) = e.thumbs.as_ref() else {
        return;
    };
    let tiles = e.tiles(e.aspect);
    let times: Vec<f64> = tiles.iter().map(|t| t.2).collect();
    let images = thumbs.images_for(&times);
    // The first frame tells the real shape (a phone video turned upright is narrow).
    if !e.aspect_from_frame
        && let Some(size) = images.iter().flatten().map(slint::Image::size).next()
        && size.height > 0
    {
        e.aspect = f64::from(size.width) / f64::from(size.height);
        e.aspect_from_frame = true;
        return;
    }
    let model: Vec<EditThumb> = tiles
        .iter()
        .zip(images)
        .filter_map(|((s, end, _), image)| {
            Some(EditThumb {
                start: *s as f32,
                end: *end as f32,
                image: image?,
            })
        })
        .collect();
    let st = ui.global::<VideoEditState>();
    let old = st.get_thumbs();
    use slint::Model;
    if old.row_count() == model.len()
        && old
            .iter()
            .zip(&model)
            .all(|(a, b)| a.start == b.start && a.end == b.end)
    {
        return;
    }
    st.set_thumbs(ModelRc::new(VecModel::from(model)));
}

/// The name the export will get: the first free one next to the source.
fn output_name(e: &Editor) -> String {
    let format = e.index.as_ref().map_or("", |i| i.format_name.as_str());
    let container = naming::container_for(&e.path, format);
    let stem = e
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = naming::default_dir(&e.path);
    (1..100)
        .map(|n| naming::cut_file_name(&stem, &container.extension, n))
        .find(|name| !dir.join(name).exists())
        .unwrap_or_else(|| naming::cut_file_name(&stem, &container.extension, 1))
}

fn describe_problems(r: &ExportResult) -> String {
    r.report
        .problems
        .iter()
        .map(|p| format!("{p:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The technical end of an error for the small print (ffmpeg's last line).
fn error_detail(err: &ExportError) -> String {
    match err {
        ExportError::Ffmpeg { log, .. } => log
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .chars()
            .take(240)
            .collect(),
        other => other.to_string(),
    }
}

/// Connects the editor's callbacks of a window.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoEditState>();
    let handle = |app: &Rc<RefCell<App>>, f: fn(&mut App)| {
        let app = app.clone();
        move || f(&mut app.borrow_mut())
    };
    ui.on_toggle_edit(handle(app, App::video_edit_toggle));
    st.on_close(handle(app, App::video_edit_close));
    st.on_split(handle(app, |a| a.video_edit_key(EditKey::Split)));
    st.on_toggle_selected(handle(app, |a| a.video_edit_key(EditKey::Remove)));
    st.on_start_here(handle(app, |a| a.video_edit_key(EditKey::StartHere)));
    st.on_end_here(handle(app, |a| a.video_edit_key(EditKey::EndHere)));
    st.on_prev_keyframe(handle(app, |a| a.video_edit_key(EditKey::KeyframePrev)));
    st.on_next_keyframe(handle(app, |a| a.video_edit_key(EditKey::KeyframeNext)));
    st.on_undo(handle(app, |a| a.video_edit_key(EditKey::Undo)));
    st.on_redo(handle(app, |a| a.video_edit_key(EditKey::Redo)));
    st.on_preview(handle(app, |a| a.video_edit_key(EditKey::Preview)));
    st.on_open_sheet(handle(app, |a| a.video_edit_sheet(true)));
    st.on_close_sheet(handle(app, |a| a.video_edit_sheet(false)));
    st.on_export(handle(app, App::video_edit_export));
    st.on_cancel(handle(app, App::video_edit_cancel));
    st.on_browse_ffmpeg(handle(app, |a| a.video_edit_browse_tool()));
    st.on_retry(handle(app, |a| a.video_edit_set_tool_path("")));
    st.on_reveal(handle(app, |a| {
        if let Some(p) = a.video_edit_result() {
            a.reveal(&p);
        }
    }));
    st.on_open_result(handle(app, |a| {
        if let Some(p) = a.video_edit_result() {
            a.open_in_new_tab(&p);
        }
    }));
    let a = app.clone();
    st.on_zoom(move |factor, anchor| {
        a.borrow_mut()
            .video_edit_zoom(f64::from(factor), f64::from(anchor))
    });
    let a = app.clone();
    st.on_scroll(move |fraction| a.borrow_mut().video_edit_scroll(f64::from(fraction)));
    let a = app.clone();
    st.on_pick(move |t| a.borrow_mut().video_edit_pick(f64::from(t)));
    let a = app.clone();
    st.on_scrub(move |t| a.borrow_mut().video_edit_scrub(f64::from(t)));
    let a = app.clone();
    st.on_strip_resized(move |w| a.borrow_mut().video_edit_strip(f64::from(w)));
    let a = app.clone();
    st.on_set_precision(move |p| a.borrow_mut().video_edit_precision(p));
    let a = app.clone();
    st.on_set_ffmpeg_path(move |text: SharedString| {
        a.borrow_mut().video_edit_set_tool_path(text.as_str())
    });
    st.set_ffmpeg_path(
        settings_path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
            .into(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_round() {
        assert_eq!(nice_step(0.05), 0.1);
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(11.0), 15.0);
        assert_eq!(nice_step(5000.0), 7200.0);
        assert_eq!(nice_step(9000.0), 9000.0);
    }
}
