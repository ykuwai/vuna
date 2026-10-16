//! The video editor of a window (phase E4, research in `docs/research/video-edit-2026-10.md`).
//!
//! The editor follows the video tab it was opened on. Its edit list only marks parts as kept or
//! removed; the file is never touched. Reading the packet index and exporting run on worker
//! threads with the sidecar ffmpeg (`vuna-videoedit`), and wake the window when they have news.
//! The strip's frames come from the same silent mpv thumbnailer as the chapter list.
//! Nothing here runs while the editor is closed, and nothing polls while it is open and idle.
//!
//! An export belongs to its editor: closing the editor's tab or window asks first, and dropping
//! the editor stops the export, kills ffmpeg and removes the unfinished file. The export's news
//! is picked up on every sync of the window, whichever tab is in front.

mod arrange;
mod close_ask;
mod page;

use page::push_edit_flags;
pub(super) use page::sync_page;

use super::{Closing, EditKey, video_edit_available};

/// Ending a take and writing the edit whenever the editor is left.
mod leave;
/// Checking the microphone's level before a take.
mod mictest;
/// Recording a take over the dragged range (`vuna-record`).
mod record;
/// The clips under the picture, the take's controls, hearing the edited sound.
mod sound;
/// The time after the end of the video while a clip runs on.
mod tail;
/// The sound tracks: their header column and menu.
mod tracks;
use crate::app::App;
use crate::chapter_thumbs::ChapterThumbs;
use crate::sync::MutexExt;
use crate::{
    AppWindow, EditSegment, EditThumb, ExportProblem, VideoEditRow, VideoEditState, VideoEditsState,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use vuna_core::{Clock, MediaId, PlayerCommand, SeekTarget, TabId};
use vuna_videoedit::{
    Backend, CancelFlag, EditList, EditState, EditStore, ExportError, ExportJob, ExportPlan,
    ExportRequest, ExportResult, Ffmpeg, MediaIndex, Peaks, PlanError, PlanOptions, Precision,
    Sidecar, StreamKind, TempLedger, VerifyProblem, naming, plan_with_masks, sidecar,
};

mod masks;
/// Videos placed over the picture.
mod overlays;
/// One floating panel at a time.
mod popovers;
/// Removing the preview's mix files, also those the player still holds or a crash left.
mod preview_files;
/// A renamed video takes its edit along.
mod renamed;
#[cfg(test)]
mod testing;

/// How many earlier edit lists a window keeps, so closing and reopening the editor (or coming
/// back to a video) finds the cuts again.
const KEPT_LISTS: usize = 8;
/// The shortest stretch the strip zooms in to, seconds.
const MIN_SPAN: f64 = 2.0;
/// Packet indexes kept in memory across editors (one per recently edited file).
const CACHED_INDEXES: usize = 3;
/// How long a preview's skip waits for its seek before trying again.
const SKIP_RETRY: Duration = Duration::from_millis(400);
/// The shortest range the edge handles leave, seconds.
const MIN_RANGE: f64 = 0.2;
/// The question before closing stops an export ignores its stopping button this long after it
/// opened (as the Slint side's `Theme.arm-delay`), so a held key cannot answer it.
const ARM_AFTER: Duration = Duration::from_millis(450);
/// The ledger of temporary export files, in the app's own data folder.
const LEDGER_FILE: &str = "video-edit-temp.json";
/// The list of videos with an edit, in the app's data folder (the sidecars are next to the videos).
const EDITS_FILE: &str = "video-edits.json";
/// How long a video opened from the "Video editing" page waits for its editor.
const EDIT_WAIT: Duration = Duration::from_secs(15);

/// The editor state of one window.
#[derive(Default)]
pub(crate) struct Slot {
    editor: Option<Editor>,
    /// Edit lists of videos edited earlier in this window, newest last.
    kept: Vec<(PathBuf, EditList)>,
    /// A file chosen in the "Browse" dialog for ffmpeg, waiting for the UI thread.
    browsed: Arc<Mutex<Option<PathBuf>>>,
    /// Closing that waits for "stop the export and close?", and when the question opened.
    confirm: Option<(Closing, Instant)>,
    /// The videos on the "Video editing" page, in the order of its rows.
    listed: Mutex<Vec<PathBuf>>,
    /// A video opened from that page: its editor opens as soon as it plays.
    want_edit: Option<(PathBuf, Instant)>,
    /// What the page keeps between syncs (the pictures of its rows).
    page: page::PageState,
    /// The question "keep this edit?" before the editor closes.
    ask: close_ask::KeepAsk,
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

/// An export in progress or finished. Dropping a running one stops it (see [`ExportJob`]).
enum Job {
    Idle,
    Running(ExportJob),
    Done(ExportResult),
    Failed(ExportError),
    /// Not started: a sound clip's file (this name) is not there.
    MissingClip(String),
    /// Not started: this many masks of the edit (from a newer vuna) cannot be drawn by this
    /// build; exporting would leave what they cover as it is.
    UndrawableMasks(usize),
    Cancelled,
}

/// Playing only the dragged range (the button over it): from its start to its end, then it
/// pauses. The button (and Space) pause it and play it on; an edge dragged moves where it stops
/// or starts. Ends by itself when a new range is dragged, the player is paused by something else,
/// or the end is reached.
#[derive(Clone, Copy)]
struct RangePlay {
    range: (f64, f64),
    /// Paused by its button or Space: it plays on from where it is when pressed again.
    held: bool,
    since: Instant,
    /// The player was seen playing since the start (a pause before that is the player's
    /// start-up, not the user's).
    seen_playing: bool,
    /// The playhead was seen inside the range: the seek landed. The end is looked for only
    /// then, since the playhead is where it was until the player has gone to the start.
    arrived: bool,
}

/// Why a video cannot be made again in pieces, as the export sheet says it
/// (`VideoEditState.reencode-why`): 1 its picture is not H.264, 2 interlaced, 3 Dolby Vision,
/// 4 mirrored, 5 how its picture is stored, 6 this ffmpeg cannot; 0 when it can (`smart` is the
/// tools' answer).
fn reencode_reason(info: &vuna_videoedit::StreamInfo, smart: Option<&str>) -> i32 {
    let Some(why) = smart else { return 0 };
    if info.codec != "h264" {
        1
    } else if matches!(info.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt")) {
        2
    } else if info.dolby_vision {
        3
    } else if info.mirrored {
        4
    } else if why.contains("ffmpeg") {
        6
    } else {
        5
    }
}

/// A range dragged from `a` to `b` in either direction: ordered, within the timeline `[0, total]`.
fn ordered_range(a: f64, b: f64, total: f64) -> (f64, f64) {
    let (a, b) = (a.clamp(0.0, total), b.clamp(0.0, total));
    (a.min(b), a.max(b))
}

/// The range with its start edge (`edge` 1) or its end edge (2) dragged to `t`: the edge stays
/// within `[0, total]` and at least `min` seconds from the other one, which does not move.
fn moved_edge(range: (f64, f64), edge: i32, t: f64, total: f64, min: f64) -> (f64, f64) {
    let min = min.min(total.max(0.0));
    let (a, b) = range;
    if edge == 1 {
        (t.clamp(0.0, (b - min).max(0.0)), b)
    } else {
        (a, t.clamp((a + min).min(total), total))
    }
}

struct Editor {
    tab: TabId,
    path: PathBuf,
    edl: EditList,
    load: Arc<Mutex<Load>>,
    load_cancel: CancelFlag,
    index: Option<Arc<MediaIndex>>,
    frame: f64,
    /// How the export is made is chosen by itself (see [`Editor::effective`]). Only the
    /// advanced choice to make the whole video again is the user's.
    reencode_all: bool,
    /// The advanced choice to leave the location tags (GPS) out of the result.
    strip_location: bool,
    smart_ok: bool,
    exact_ok: bool,
    /// Why the video cannot be made again in pieces (`VideoEditState.reencode-why`, 0 when it
    /// can), and its picture's codec, for the sheet's plain words.
    smart_why: i32,
    codec: String,
    /// Plans for the estimates, made when the edit list or the index changes.
    plans: [Option<Result<ExportPlan, PlanError>>; 3],
    plans_for: u64,
    /// The chosen segments (sorted), and the one a Shift click extends from.
    selected: Vec<usize>,
    anchor: Option<usize>,
    /// The in-point set with I, waiting for O.
    mark_in: Option<f64>,
    /// The range dragged on the strip (start before end): Delete removes it, the tools act on it.
    range: Option<(f64, f64)>,
    /// Only the range is playing (see [`RangePlay`]).
    range_play: Option<RangePlay>,
    /// The edge of the range being dragged (1 the start, 2 the end); `None` while a new range
    /// is dragged.
    range_edge: Option<i32>,
    view: (f64, f64),
    strip_px: f64,
    /// The strip's height, in steps of 24 px so dragging the band does not remake the frames at
    /// every pixel.
    strip_h: f64,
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
    /// The width (device pixels) the strip's frames are made at, and the set made at the size
    /// before, which keeps standing in for frames the new size has not made yet.
    thumbs_width: u32,
    thumbs_prev: Option<ChapterThumbs>,
    /// The waveform behind the strip: read on a worker thread of its own once the index says
    /// there is audio, stopped when the editor goes. Nothing is shown (and nothing said) when
    /// there is no audio or no ffmpeg.
    wave: Wave,
    /// Wakes the window when the waveform is ready (none in tests).
    wake: Option<slint::Weak<AppWindow>>,
    /// Bumped on every change of the edit list.
    version: u64,
    /// Where the edit is remembered (none in tests), what the sidecar held when it was last
    /// read or written, and the state of the work.
    store: Option<&'static EditStore>,
    loaded: Option<Sidecar>,
    state: EditState,
    /// The edit was changed in this editor (what is only opened and looked at is not asked
    /// about when it closes).
    touched: bool,
    /// The edit list's undo steps already noted in the editor's order of steps (the masks keep
    /// their own list): see [`Editor::note_edl_steps`].
    seen_pushes: u64,
    /// The floating panels open at the last sync (`popovers::settle`).
    popovers_seen: Vec<popovers::Popover>,
    /// Bumped on every change that is remembered, and its value when the running export
    /// started: an export is marked as the edit's only when nothing changed while it ran (the
    /// file it made does not have those changes).
    edits: u64,
    export_for: u64,
    /// What the window last got, so an unchanged state is not pushed again.
    pushed: Option<Pushed>,
    /// The name a saved edit that did not fit the video was set aside as, for the window to say.
    set_aside: Option<String>,
    /// The name the export will get, looked for once (it asks the folder about each name it
    /// tries) until an export starts or ends.
    out_name: Option<String>,
    /// The clips, the take being recorded, the rendered mix (see `sound`).
    sound: sound::Sound,
    /// Mosaic, blur or colour over parts of the picture (`masks.rs`).
    masks: masks::Masks,
    /// Videos placed over the picture: what is chosen, what is being read (`overlays.rs`).
    overlays: overlays::Overlays,
    /// The playhead after the end of the video (`tail.rs`).
    tail: tail::Tail,
}

#[derive(Clone, PartialEq)]
struct Pushed {
    version: u64,
    view: (u64, u64),
    strip_px: u64,
    strip_h: u64,
    selected: Vec<usize>,
    mark_in: Option<u64>,
    range: Option<(u64, u64)>,
    load_state: i32,
    precision: Precision,
    plans_for: u64,
    sheet_open: bool,
    job: u8,
    sound: u64,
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

/// The app's folders. Tests get folders of their own in the temporary folder, never the user's.
fn profile() -> Option<vuna_library::profile::Profile> {
    if cfg!(test) {
        let base = std::env::temp_dir().join("vuna-test-profile");
        return Some(vuna_library::profile::Profile {
            config: base.join("config"),
            data: base.join("data"),
            cache: base.join("cache"),
        });
    }
    vuna_library::profile::profile()
}

/// Where the editor's own settings live: only the ffmpeg path so far.
fn settings_file() -> Option<PathBuf> {
    profile().map(|p| p.config.join("video-edit.json"))
}

fn settings_path() -> Option<PathBuf> {
    let all = sound::read_settings();
    let path = all.get("ffmpeg")?.as_str()?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// Saves the ffmpeg path, keeping the editor's other settings (the microphone, the pre-roll).
fn save_settings_path(path: &str) {
    sound::write_setting("ffmpeg", serde_json::json!(path.trim()));
    *tools().locked() = None;
}

/// The list of edited videos and the saver of their sidecars. `None` without a data folder.
fn edit_store() -> Option<&'static EditStore> {
    static STORE: OnceLock<Option<EditStore>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let file = profile()?.data.join(EDITS_FILE);
            Some(EditStore::new(file))
        })
        .as_ref()
}

fn ledger_file() -> Option<PathBuf> {
    profile().map(|p| p.data.join(LEDGER_FILE))
}

/// A new ledger for one export (in memory only when there is no data folder).
fn new_ledger() -> TempLedger {
    ledger_file().map(TempLedger::new).unwrap_or_default()
}

/// Removes, on a worker thread, the preview mix files that earlier runs left in the cache (a
/// crash, a kill). Run once at start.
pub(super) fn sweep_preview_mixes() {
    preview_files::sweep_at_start(sound::preview_dir());
}

/// The app is quitting: the preview mixes of processes that are gone (and nothing of a running
/// one) go now.
pub(super) fn sweep_preview_mixes_now() {
    preview_files::sweep(&sound::preview_dir());
}

/// Removes, on a worker thread, the leftovers on the ledger that `allowed` lets it look at.
pub(super) fn clean_leftovers(allowed: impl Fn(&Path) -> bool + Send + 'static) {
    let Some(file) = ledger_file().filter(|f| f.exists()) else {
        return;
    };
    crate::spawn::named("vuna-edit-leftovers", move || {
        // Which volumes are removable must be known first (D-084).
        crate::volumes::wait_ready(crate::volumes::READY_WAIT);
        let removed = vuna_videoedit::leftovers::sweep(&file, allowed);
        if !removed.is_empty() {
            tracing::info!("removed {} unfinished export file(s)", removed.len());
        }
    });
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
        loaded: Option<Sidecar>,
        ui: &slint::Weak<AppWindow>,
    ) -> Editor {
        let load = start_load(&path, ui);
        let mut e = Editor::with_load(tab, path, duration, edl, load);
        tail::adopt_setting(&mut e.edl, loaded.as_ref(), tail::setting());
        // Replace or layer, as the last take was made (in any video).
        e.sound.take_replace = sound::settings().take_replace;
        e.wake = Some(ui.clone());
        e.state = loaded.as_ref().map_or(EditState::Editing, |sc| sc.state);
        e.masks = masks::Masks::from_list(
            loaded
                .as_ref()
                .map(vuna_videoedit::mask::read)
                .unwrap_or_default(),
        );
        e.loaded = loaded;
        e.store = edit_store();
        // Takes a crash or a kill left half written are mended and offered.
        e.offer_recovered();
        e
    }

    /// An editor whose index comes through `load`.
    fn with_load(
        tab: TabId,
        path: PathBuf,
        duration: f64,
        edl: Option<EditList>,
        (load, load_cancel): (Arc<Mutex<Load>>, CancelFlag),
    ) -> Editor {
        let edl = edl.unwrap_or_else(|| EditList::new(duration.max(0.001)));
        let full = (0.0, edl.timeline_end());
        Editor {
            tab,
            path,
            edl,
            load,
            load_cancel,
            index: None,
            frame: 1.0 / 30.0,
            reencode_all: false,
            strip_location: false,
            smart_ok: false,
            exact_ok: false,
            smart_why: 0,
            codec: String::new(),
            plans: [None, None, None],
            plans_for: u64::MAX,
            selected: Vec::new(),
            anchor: None,
            mark_in: None,
            range: None,
            range_play: None,
            range_edge: None,
            view: full,
            strip_px: 800.0,
            strip_h: 64.0,
            aspect: 16.0 / 9.0,
            aspect_from_frame: false,
            previewing: false,
            preview_seek: None,
            preview_since: None,
            sheet_open: false,
            job: Job::Idle,
            thumbs: None,
            thumbs_width: 0,
            thumbs_prev: None,
            wave: Wave::default(),
            wake: None,
            version: 0,
            store: None,
            loaded: None,
            state: EditState::Editing,
            touched: false,
            seen_pushes: 0,
            popovers_seen: Vec::new(),
            edits: 0,
            export_for: 0,
            pushed: None,
            set_aside: None,
            out_name: None,
            sound: sound::Sound::new(),
            masks: masks::Masks::default(),
            overlays: overlays::Overlays::default(),
            tail: tail::Tail::default(),
        }
    }

    fn exporting(&self) -> bool {
        matches!(self.job, Job::Running(_))
    }

    /// How the export is made, without asking anyone. The cuts are always where the user put
    /// them: the picture is copied as it is when nothing needs making again (only the sound
    /// changed, or every cut falls where a copy can start); else only the moments around the
    /// cuts (and masks, videos over the picture) are made again and the rest copied (smart); a
    /// video that cannot be made again in pieces is made again whole (exact). A copy whose cuts
    /// move is only the last resort, for an ffmpeg that cannot make the picture at all. Making the
    /// whole video again is also the advanced option.
    fn effective(&self) -> Precision {
        if self.reencode_all && self.exact_ok {
            Precision::Exact
        } else if self.copy_is_exact() {
            Precision::Fast
        } else if self.smart_ok && matches!(self.plans[1], Some(Ok(_))) {
            Precision::Smart
        } else if self.exact_ok {
            Precision::Exact
        } else {
            Precision::Fast
        }
    }

    /// The plain copy gives exactly the edit: every kept part starts and ends where it was put
    /// (within half a frame; the end of the video counts as put), nothing is merged, and there
    /// is nothing to draw on the picture.
    fn copy_is_exact(&self) -> bool {
        let half = self.frame * 0.5;
        let total = self.edl.duration();
        self.masks.is_empty()
            && self.edl.overlays().is_empty()
            && self.edl.tail() <= 0.0
            && self.plans_for == self.version
            && self.fast_plan().is_some_and(|p| {
                p.warnings.is_empty()
                    && p.kept.iter().all(|k| {
                        let ((ra, rb), (ea, eb)) = (k.requested, k.effective);
                        (ea - ra).abs() <= half && ((eb - rb).abs() <= half || rb >= total - half)
                    })
            })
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
            self.view = (0.0, index.duration_secs);
        }
        if let Ok(tools) = find_tools() {
            let smart = tools.supports(Precision::Smart, &index);
            self.smart_ok = smart.is_ok();
            self.exact_ok = tools.supports(Precision::Exact, &index).is_ok();
            if let Some(v) = index.main_video() {
                let info = &index.streams[v];
                self.codec = info.codec.to_uppercase();
                self.smart_why = reencode_reason(info, smart.err().as_deref());
            }
        }
        let has_audio = index
            .streams
            .iter()
            .any(|s| s.kind == Some(StreamKind::Audio));
        if has_audio && let Some(wake) = self.wake.clone() {
            self.wave.start(&self.path, index.clone(), wake);
        }
        self.index = Some(index);
        self.version += 1;
    }

    /// Remembers the edit list next to the video (saved a moment later, once the changes stop).
    /// An edit that is back to nothing is forgotten. Any change makes the work "being edited"
    /// again, also after an export.
    fn remember(&mut self) {
        self.touched = true;
        self.edits += 1;
        let Some(store) = self.store else { return };
        self.state = EditState::Editing;
        let sc = self.sidecar_now(EditState::Editing);
        // Back to nothing: the file goes, unless it holds something this build does not know
        // (fields of a newer vuna, an export noted), which is kept with the edit as it is.
        if !self.edl.has_work() && self.masks.is_empty() && sc.is_empty_edit() {
            self.loaded = None;
            store.schedule_remove(&self.path);
        } else {
            self.loaded = Some(sc.clone());
            store.schedule(&self.path, sc);
        }
    }

    /// The sidecar of the edit as it is now, in `state`: the one read or written last, brought
    /// up to date (what this build does not know is kept), or a new one. A sidecar whose cuts
    /// cannot be taken over is set aside first, never written over.
    fn sidecar_now(&mut self, state: EditState) -> Sidecar {
        let mut sc = match self
            .loaded
            .as_ref()
            .map(|old| old.try_updated(&self.edl, state))
        {
            Some(Ok(sc)) => sc,
            Some(Err(e)) => {
                tracing::warn!("edit of {} set aside: {e}", self.path.display());
                if let Err(e) = sidecar::quarantine(&self.path) {
                    tracing::warn!("edit of {} not set aside: {e}", self.path.display());
                }
                Sidecar::new(&self.edl, state)
            }
            None => Sidecar::new(&self.edl, state),
        };
        vuna_videoedit::mask::write(&mut sc, self.masks.list());
        sc
    }

    /// The export made `made`: the work is marked finished (at once, it is a rare event).
    fn remember_export(&mut self, made: &Path) {
        let Some(store) = self.store else { return };
        if !self.edl.has_work() && self.masks.is_empty() {
            return;
        }
        let mut sc = self.sidecar_now(EditState::Exported);
        sc.exported = Some(made.to_string_lossy().into_owned());
        self.state = EditState::Exported;
        self.loaded = Some(sc.clone());
        store.save_now(&self.path, sc);
    }

    /// The result starts playing: from the playhead, or from the start of the result when the
    /// playhead is past its end or inside a removed part at the end. Returns where to seek and
    /// whether to play (not yet while the edited sound is being made).
    fn start_preview(&mut self, position: f64) -> (Option<f64>, Option<bool>) {
        self.previewing = true;
        self.preview_seek = None;
        self.preview_since = Some((Instant::now(), false));
        // Asked again: a sound that could not be made, or a clip file that was missing, is
        // tried once more (the file may be back).
        self.sound_retry();
        // The playhead may be in the tail, where the player cannot be.
        let position = self.tail.at.unwrap_or(position);
        let ranges = self.edl.kept_ranges_with_tail();
        let at_end = ranges.last().is_none_or(|r| position >= r.1 - self.frame);
        let seek = if at_end {
            ranges.first().map(|r| r.0)
        } else {
            self.tail_preview_start(position)
                .or_else(|| self.edl.skip_target(position))
        };
        (seek, (!self.preview_hold()).then_some(true))
    }

    fn changed(&mut self) {
        self.refreshed();
    }

    /// Every undo step the edit list took since the last look (cuts, sound, tracks, overlays)
    /// goes into the editor's order of steps beside the masks', so Undo takes back whichever
    /// change came last. Counted from the list itself, so a change that took no step adds none
    /// and one made without telling the editor is still counted.
    fn note_edl_steps(&mut self) {
        let pushes = self.edl.undo_pushes();
        let new = pushes.saturating_sub(self.seen_pushes);
        for _ in 0..new.min(vuna_videoedit::edl::UNDO_DEPTH as u64) {
            self.masks.note_cuts();
        }
        // A drag's step that was dropped again (it changed nothing) leaves no step either.
        for _ in 0..self.seen_pushes.saturating_sub(pushes).min(16) {
            self.masks.unnote_cuts();
        }
        self.seen_pushes = pushes;
    }

    /// Undo: the last change of the cuts, the sound, the tracks, the overlays or the masks,
    /// whichever came last. A drag still held ends first (as one step, which this takes back).
    fn undo_step(&mut self) -> bool {
        self.end_drags();
        self.note_edl_steps();
        match self.masks.take_undo() {
            masks::Step::Masks => {
                self.masks_changed();
                true
            }
            masks::Step::Cuts => {
                let done = self.edl.undo();
                if done {
                    self.select(Vec::new());
                    self.select_clip(None);
                    self.refreshed();
                }
                done
            }
        }
    }

    /// Redo: the step Undo took back last, of whichever list.
    fn redo_step(&mut self) -> bool {
        self.end_drags();
        self.note_edl_steps();
        match self.masks.take_redo() {
            None => false,
            Some(masks::Step::Masks) => {
                self.masks_changed();
                true
            }
            Some(masks::Step::Cuts) => {
                let done = self.edl.redo();
                if done {
                    self.select(Vec::new());
                    self.select_clip(None);
                    self.refreshed();
                }
                done
            }
        }
    }

    /// After the edit list changed (also by Undo and Redo).
    fn refreshed(&mut self) {
        self.note_edl_steps();
        self.remember();
        self.version += 1;
        self.overlays.touch();
        self.range = None;
        let n = self.edl.segments().len();
        self.selected.retain(|&i| i < n);
        if self.anchor.is_some_and(|i| i >= n) {
            self.anchor = None;
        }
    }

    fn select(&mut self, indices: Vec<usize>) {
        self.anchor = indices.first().copied();
        self.selected = indices;
    }

    /// The plan options of `precision` for this edit (its sound included).
    fn options(&self, precision: Precision) -> PlanOptions {
        PlanOptions {
            precision,
            audio: sound::plan_audio(self),
            tail_mode: self.edl.tail_mode(),
            overlays: overlays::plan_overlays(self),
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
        let masks = self.masks.list().to_vec();
        let options =
            [Precision::Fast, Precision::Smart, Precision::Exact].map(|p| self.options(p));
        let planned = |i: usize| plan_with_masks(&index, &keep, &options[i], &masks);
        self.plans[0] = Some(planned(0));
        self.plans[1] = self.smart_ok.then(|| planned(1));
        self.plans[2] = self.exact_ok.then(|| planned(2));
        self.plans_for = self.version;
    }

    fn fast_plan(&self) -> Option<&ExportPlan> {
        self.plans[0].as_ref()?.as_ref().ok()
    }

    /// I: the range to keep starts here (it is only remembered until O).
    fn mark_range_start(&mut self, position: f64) {
        let at = position;
        if self.mark_in != Some(at) {
            self.mark_in = Some(at);
            self.version += 1;
        }
    }

    /// O: keeps the range from the in-point to here (to here from the start of the video when
    /// no in-point is set; the ends are swapped when O comes first). The first range keeps only
    /// itself, every later one joins what is kept already. One undo step.
    fn keep_range_to(&mut self, position: f64) {
        let end = position;
        let start = self.mark_in.take().unwrap_or(0.0);
        let (from, to) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let add = self.edl.is_modified();
        if let Some(range) = self.edl.keep_range(from, to, add) {
            self.select(range.collect());
        }
        self.changed();
    }

    /// The range dragged on the strip, ends swapped when needed, exactly where it was dragged.
    /// A range too short to see is no range.
    fn set_range(&mut self, a: f64, b: f64) {
        let (a, b) = ordered_range(a, b, self.edl.duration());
        let range = (b - a > self.frame * 0.5).then_some((a, b));
        self.range_edge = None;
        if self.range != range {
            self.range = range;
            self.selected.clear();
            self.anchor = None;
            self.previewing = false;
            self.pushed = None;
        }
        // One thing is chosen at a time: Delete removes the range now, not a mask, an overlay
        // or a clip chosen before.
        if self.range.is_some() {
            self.masks.deselect();
            self.overlays.deselect();
            self.select_clip(None);
        }
    }

    /// An edge of the dragged range (1 the start, 2 the end) taken to `t`, never closer to the
    /// other edge than [`MIN_RANGE`].
    fn set_range_edge(&mut self, edge: i32, t: f64) {
        let Some(range) = self.range else { return };
        let total = self.edl.duration();
        let t = t.clamp(0.0, total);
        let moved = moved_edge(range, edge, t, total, MIN_RANGE);
        self.range_edge = Some(edge);
        if moved != range {
            self.range = Some(moved);
            self.previewing = false;
            self.pushed = None;
            // A range that plays goes on: only where it stops (or starts) moves.
            if let Some(rp) = self.range_play.as_mut() {
                rp.range = moved;
            }
        }
    }

    /// The range dragged on the strip was let go. A new range: the playhead goes to its start.
    /// Its end edge: nothing jumps, a range that plays stops at the new end. Its start edge: a
    /// range that plays starts again from the new start; otherwise the playhead goes there only
    /// when it is outside the range now. The seek and whether to play.
    fn range_released(&mut self, position: f64, paused: bool) -> (Option<f64>, Option<bool>) {
        let Some((start, end)) = self.range else {
            return (None, None);
        };
        let edge = self.range_edge.take();
        self.pushed = None;
        let inside = position >= start - 1e-6 && position < end;
        match edge {
            None => {
                self.previewing = false;
                self.range_play = None;
                (Some(start), None)
            }
            Some(2) => (None, None),
            Some(_) => match self.range_play.as_mut() {
                Some(rp) if !rp.held && !paused => {
                    rp.range = (start, end);
                    rp.since = Instant::now();
                    rp.arrived = false;
                    (Some(start), Some(true))
                }
                _ if !inside => (Some(start), None),
                _ => (None, None),
            },
        }
    }

    /// The play button over the range (and Space while it plays): pauses a range that plays,
    /// else plays it on from the playhead when that is inside it, or from its start.
    fn range_play_press(&mut self, position: f64, paused: bool) -> (Option<f64>, Option<bool>) {
        let Some(range) = self.range else {
            return (None, None);
        };
        self.previewing = false;
        self.pushed = None;
        if let Some(rp) = self.range_play.as_mut()
            && !rp.held
            && !paused
        {
            rp.held = true;
            return (None, Some(false));
        }
        let inside = position >= range.0 - 1e-6 && position < range.1 - self.frame * 0.5;
        self.range_play = Some(RangePlay {
            range,
            held: false,
            since: Instant::now(),
            seen_playing: false,
            arrived: inside,
        });
        ((!inside).then_some(range.0), Some(true))
    }

    /// Whether the range is playing now (its button shows pause).
    fn range_playing(&self, paused: bool) -> bool {
        self.range_play.is_some_and(|rp| !rp.held) && !paused
    }

    /// Removes the dragged range (split at its ends), as one undo step.
    fn remove_dragged_range(&mut self) {
        let Some((a, b)) = self.range else { return };
        if let Some(r) = self.edl.remove_range(a, b) {
            self.select(r.collect());
        }
        self.changed();
    }

    /// Keeps only the dragged range, or adds it to what is kept when something is removed.
    fn keep_dragged_range(&mut self) {
        let Some((a, b)) = self.range else { return };
        let add = self.edl.is_modified();
        if let Some(r) = self.edl.keep_range(a, b, add) {
            self.select(r.collect());
        }
        self.changed();
    }

    /// The segments the tools act on: the chosen ones, else the one under the playhead.
    fn targets(&self, position: f64) -> Vec<usize> {
        if self.selected.is_empty() {
            vec![self.edl.segment_at(position)]
        } else {
            self.selected.clone()
        }
    }

    fn set_view(&mut self, start: f64, span: f64) {
        let total = self.extent();
        let span = span.clamp(MIN_SPAN.min(total), total);
        let start = start.clamp(0.0, (total - span).max(0.0));
        self.view = (start, start + span);
    }

    /// Keeps the playhead inside the view while playing (a page at a time).
    fn follow(&mut self, position: f64) {
        let (a, b) = self.view;
        let span = b - a;
        if span >= self.extent() - 1e-6 {
            return;
        }
        if position > b || position < a {
            self.set_view(position - span * 0.1, span);
        }
    }

    /// How wide a frame is shown, points.
    fn tile_width(&self, aspect: f64) -> f64 {
        (self.strip_h * aspect).clamp(48.0, 480.0)
    }

    /// The strip's frame times: a grid of steps that stays put while scrolling, so frames are
    /// reused. Each tile is `(start, end, time of its frame)`.
    fn tiles(&self, aspect: f64) -> Vec<(f64, f64, f64)> {
        let (a, b) = self.view;
        let span = (b - a).max(1e-3);
        let tile_px = self.tile_width(aspect);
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

/// The widths the strip's frames are made at, device pixels.
const FRAME_WIDTHS: [u32; 6] = [192, 256, 384, 512, 768, 1024];

/// The least step that is at least `px` wide (the biggest when none is).
fn frame_width(px: f64) -> u32 {
    FRAME_WIDTHS
        .iter()
        .copied()
        .find(|w| f64::from(*w) >= px - 1.0)
        .unwrap_or(FRAME_WIDTHS[FRAME_WIDTHS.len() - 1])
}

/// The waveform's reader. Dropping it stops the ffmpeg it started.
#[derive(Default)]
struct Wave {
    cancel: CancelFlag,
    ready: Arc<Mutex<Option<Arc<Peaks>>>>,
    /// Told to the window as `wave-id` (never 0).
    id: i32,
    peaks: Option<Arc<Peaks>>,
    /// What the window was last given: the editor, the view, the strip's width.
    pushed: Option<(i32, u64, u64, u64)>,
}

impl Wave {
    /// Reads the waveform of the video's own sound on its timeline (the stream the mix uses,
    /// placed where it starts: a sound that starts late is drawn late too).
    fn start(&mut self, path: &Path, index: Arc<MediaIndex>, wake: slint::Weak<AppWindow>) {
        let (out, cancel, path) = (self.ready.clone(), self.cancel.clone(), path.to_path_buf());
        crate::spawn::named("vuna-edit-wave", move || {
            let Ok(tools) = find_tools() else { return };
            // An eject waits for this read (see `volumes::pending_work`).
            let _reading = crate::volumes::read_guard(&path);
            if let Ok(Some(peaks)) = tools.waveform_of_video(&path, &index, &cancel) {
                *out.locked() = Some(Arc::new(peaks));
                crate::app::notify::tick(&wake);
            }
        });
    }

    /// Takes the peaks once the worker has them.
    fn pick_up(&mut self) {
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

impl Drop for Editor {
    /// The index read stops; a running export stops when `job` goes right after (ffmpeg is
    /// killed and the unfinished file removed).
    fn drop(&mut self) {
        self.load_cancel.cancel();
        // A take still running becomes a clip, and what waits for its moment is written now:
        // the editor is going away.
        let _ = self.settle();
    }
}

/// What to do with the sidecar found when the editor opens.
#[derive(Debug)]
enum Adopt {
    /// Its cuts (none when there is no sidecar).
    Use(Option<Box<Sidecar>>),
    /// It holds what this build cannot use (damaged, cuts that are no edit list): set aside under
    /// another name before anything is written, then a new edit starts. (An edit of a video of
    /// another length is found out once the index is read, see `Editor::pick_up_index`.)
    SetAside(String),
    /// It cannot be read now (permissions, a disk error) or was written by a newer vuna: the
    /// editor does not open, so nothing writes over it.
    Refuse(String),
}

/// [`Adopt`] for what `sidecar::read` gave.
fn adopt_sidecar(read: Result<Option<Sidecar>, sidecar::ReadError>) -> Adopt {
    match read {
        Ok(None) => Adopt::Use(None),
        Ok(Some(sc)) if sc.edit_list().is_none() => {
            Adopt::SetAside(sidecar::ReadError::Unadoptable.to_string())
        }
        Ok(Some(sc)) => Adopt::Use(Some(Box::new(sc))),
        Err(e @ (sidecar::ReadError::TooNew { .. } | sidecar::ReadError::Unreadable(_))) => {
            Adopt::Refuse(e.to_string())
        }
        Err(e) => Adopt::SetAside(e.to_string()),
    }
}

/// The zoom slider's place (0 the whole timeline, 1 the narrowest view) for a view `span`
/// seconds wide on a timeline `total` long: a log scale, so each step of the slider zooms by the
/// same factor.
fn zoom_level(span: f64, total: f64) -> f64 {
    let least = MIN_SPAN.min(total);
    if total.is_nan() || total <= least || span.is_nan() || span <= 0.0 {
        return 0.0;
    }
    ((total / span).ln() / (total / least).ln()).clamp(0.0, 1.0)
}

/// The view's width for the zoom slider at `level` ([`zoom_level`] the other way).
fn zoom_span(level: f64, total: f64) -> f64 {
    let least = MIN_SPAN.min(total);
    if total.is_nan() || total <= least {
        return total;
    }
    total * (least / total).powf(level.clamp(0.0, 1.0))
}

/// How far the zoom buttons move the slider: a view 1.5 times wider or narrower.
fn zoom_step(total: f64) -> f64 {
    let least = MIN_SPAN.min(total);
    if total.is_nan() || total <= least {
        return 1.0;
    }
    (1.5f64.ln() / (total / least).ln()).min(1.0)
}

/// Where in the view a zoom keeps its moment: the playhead's place when it is in view, else
/// the middle.
fn zoom_anchor(view: (f64, f64), position: f64) -> f64 {
    let (a, b) = view;
    if b > a && position >= a && position <= b {
        (position - a) / (b - a)
    } else {
        0.5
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

    /// The editor, when it belongs to the video tab in front and that tab still shows the
    /// editor's video (an editor that exports keeps its tab while another video plays there: it
    /// is not that video's editor).
    fn front_editor(&self) -> Option<&Editor> {
        let e = self.slot().editor.as_ref()?;
        self.editor_in_front(e).then_some(e)
    }

    fn editor_in_front(&self, e: &Editor) -> bool {
        self.has_media()
            && !self.photo_mode()
            && !self.showing_home
            && e.tab == self.tab().id
            && self.tab().path.as_deref() == Some(e.path.as_path())
    }

    fn front_editor_mut(&mut self) -> Option<&mut Editor> {
        let front = self
            .slot()
            .editor
            .as_ref()
            .is_some_and(|e| self.editor_in_front(e));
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

    /// The play button of the control bar and a click on the picture while editing: what Space
    /// does (the result with the edited sound; a take keeps the player).
    pub fn video_edit_play_result(&mut self) {
        if !self.video_edit_recording() {
            self.video_edit_key(EditKey::PlayResult);
        }
    }

    /// E, the control bar's button and the menu: opens the editor on the video in front, or
    /// closes it.
    pub fn video_edit_toggle(&mut self) {
        // A video playing over a page is edited in a tab of its own.
        if self.edit_over_page_video() {
            return;
        }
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
        // A live stream or a file mpv cannot tell the length of has no timeline to edit.
        if !(duration.is_finite() && duration > 0.0) {
            return;
        }
        // An editor still exporting for another video keeps running and is not replaced.
        if self.slot().editor.as_ref().is_some_and(Editor::exporting) {
            let ui = self.ui();
            self.note(ui.global::<crate::Strings>().get_export_busy_open());
            return;
        }
        // One editor per video: two windows would write over each other's edit.
        if self.edited_elsewhere(&path) {
            let ui = self.ui();
            self.note(ui.global::<crate::Strings>().get_edit_open_elsewhere());
            return;
        }
        self.stash_editor();
        let tab = self.tab().id;
        // What another editor of this video still waits to write is written first, so the
        // sidecar read is the newest, and no other window keeps an older list of it to bring
        // back later.
        if let Some(store) = edit_store() {
            store.flush_one(&path);
        }
        crate::windows::each_other_app(|a| a.drop_kept(&path));
        // The cuts remembered next to the video. A file that cannot be used is never written
        // over: it is set aside first (or, when it may be read later, the editor does not open).
        let loaded = match adopt_sidecar(sidecar::read(&path)) {
            Adopt::Use(sc) => sc.map(|sc| *sc),
            Adopt::Refuse(why) => {
                tracing::warn!("edit of {} not opened: {why}", path.display());
                let ui = self.ui();
                self.note_error(
                    ui.global::<crate::Strings>()
                        .invoke_edit_unreadable(why.into()),
                );
                return;
            }
            Adopt::SetAside(why) => {
                tracing::warn!("edit of {} set aside: {why}", path.display());
                let ui = self.ui();
                let strings = ui.global::<crate::Strings>();
                match sidecar::quarantine(&path) {
                    Ok(kept) => {
                        let name = kept
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        self.note_error(strings.invoke_edit_set_aside(name.into()));
                    }
                    Err(e) => {
                        // Not set aside: not opened either, so nothing writes over it.
                        tracing::warn!("edit of {} not set aside: {e}", path.display());
                        self.note_error(strings.invoke_edit_unreadable(why.into()));
                        return;
                    }
                }
                None
            }
        };
        let slot = self.slot_mut();
        let edl = slot
            .kept
            .iter()
            .position(|(p, _)| *p == path)
            .map(|i| slot.kept.remove(i).1)
            .or_else(|| loaded.as_ref().and_then(Sidecar::edit_list));
        // Unfinished files that a crash left in this folder go now: the user is working here.
        if let Some(dir) = path.parent().map(Path::to_path_buf) {
            clean_leftovers(move |p| p.parent() == Some(dir.as_path()));
        }
        let editor = Editor::new(tab, path, duration, edl, loaded, &self.ui.clone());
        self.slot_mut().editor = Some(editor);
        self.video_edit_sync();
    }

    /// Puts the open editor's edit list aside and drops the editor (stopping its export and a
    /// take; the player gets its own sound back).
    fn stash_editor(&mut self) {
        // The take ends, the drags end, the player gets its sound, filter and picture back.
        self.settle_editor();
        self.masks_release();
        self.overlays_release();
        tracks::reset_ui(&self.ui());
        let slot = self.slot_mut();
        if let Some(e) = slot.editor.take()
            && e.edl.has_work()
        {
            slot.kept.retain(|(p, _)| *p != e.path);
            slot.kept.push((e.path.clone(), e.edl.clone()));
            if slot.kept.len() > KEPT_LISTS {
                slot.kept.remove(0);
            }
        }
    }

    fn video_edit_close(&mut self) {
        if self.slot().editor.as_ref().is_some_and(Editor::exporting) {
            return;
        }
        // An edit that is not exported asks what to do with its cuts first.
        if self.ask_keep(Closing::Editor) {
            return;
        }
        self.video_edit_close_now();
    }

    fn video_edit_close_now(&mut self) {
        self.stash_editor();
        let ui = self.ui();
        ui.global::<VideoEditState>().set_open(false);
        ui.global::<VideoEditState>().set_sheet_open(false);
    }

    /// Esc: the export sheet first, then the editor. `false` when neither is open.
    pub fn video_edit_escape(&mut self) -> bool {
        if self.video_edit_stop_recording() {
            return true;
        }
        // The microphone settings close first.
        if self.front_editor().is_some() {
            let ui = self.ui();
            let sound = ui.global::<crate::VideoSoundState>();
            if sound.get_volume_target() != -2 {
                if let Some(e) = self.front_editor_mut() {
                    // A drag under way ends where it is (one undo step), as letting go would.
                    e.end_drags();
                    e.sound.volume = None;
                    e.pushed = None;
                }
                self.video_edit_sync();
                return true;
            }
            if sound.get_track_menu() != -2 {
                sound.set_track_menu(-2);
                return true;
            }
            let overlays = ui.global::<crate::OverlayState>();
            if overlays.get_menu_open() {
                overlays.set_menu_open(false);
                return true;
            }
            if sound.get_settings_open() {
                sound.set_settings_open(false);
                self.mic_test(false);
                return true;
            }
            if sound.get_mic_stage() != 0 {
                self.mic_test(false);
                return true;
            }
        }
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        if e.sheet_open {
            if !e.exporting() {
                e.sheet_open = false;
                if !matches!(e.job, Job::Running(_)) {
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
        if key == EditKey::Remove && (self.mask_delete_key() || self.overlay_delete_key()) {
            return;
        }
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.index.is_none() && !matches!(key, EditKey::Undo | EditKey::Redo) {
            // Not read yet: the space bar is the plain play and pause.
            if matches!(key, EditKey::PlayResult | EditKey::PlayOriginal) {
                self.apply(PlayerCommand::TogglePause);
            }
            return;
        }
        // Space (and the play button) while only the range plays or is held: its own pause.
        if key == EditKey::PlayResult && e.range_play.is_some() && !e.sound.recording() {
            let (seek, play) = e.range_play_press(position, paused);
            self.range_player(seek, play, paused);
            return;
        }
        // A take is running: the timeline stays as it is, and the player is the take's. Space
        // and K do nothing then either (Esc or the stop button end the take); the control bar's
        // pause sign is not flashed for a key that did nothing (see `keys.rs`).
        if e.sound.recording() {
            return;
        }
        // Undo and Redo wait for a drag to end: its one step is taken when it is let go.
        if matches!(key, EditKey::Undo | EditKey::Redo) && e.dragging() {
            return;
        }
        let mut seek: Option<f64> = None;
        let mut play: Option<bool> = None;
        let mut step: Option<bool> = None;
        match key {
            EditKey::Split => {
                let at = position;
                if let Some(i) = e.edl.split(at) {
                    // The part after the playhead is chosen, ready to be removed.
                    e.select(vec![if position >= at {
                        i
                    } else {
                        i.saturating_sub(1)
                    }]);
                    e.changed();
                }
            }
            EditKey::Remove if e.sound.selected.is_some() => {
                e.delete_selected_clip();
            }
            EditKey::Remove if e.range.is_some() => {
                e.remove_dragged_range();
            }
            EditKey::Remove => {
                let chosen = e.targets(position);
                if e.edl.toggle_many(&chosen) {
                    e.select(chosen);
                    e.changed();
                }
            }
            EditKey::Use | EditKey::Skip => {
                let chosen = e.targets(position);
                if e.edl.set_kept_many(&chosen, key == EditKey::Use) {
                    e.select(chosen);
                    e.changed();
                }
            }
            EditKey::SelectAll => {
                let all = (0..e.edl.segments().len()).collect();
                e.select(all);
                e.pushed = None;
            }
            EditKey::KeepOnly if e.range.is_some() => {
                e.keep_dragged_range();
            }
            EditKey::KeepOnly => {
                let chosen = e.targets(position);
                if e.edl.keep_only(&chosen) {
                    e.select(chosen);
                    e.changed();
                }
            }
            EditKey::Invert => {
                if e.edl.invert() {
                    e.changed();
                }
            }
            EditKey::StartHere => e.mark_range_start(position),
            EditKey::EndHere => e.keep_range_to(position),
            // A frame step pauses the player (mpv's own frame stepping), so a preview ends.
            EditKey::FramePrev | EditKey::FrameNext => {
                e.previewing = false;
                step = Some(key == EditKey::FrameNext);
            }
            // The last change of the cuts or of the masks, whichever came last.
            EditKey::Undo => {
                e.undo_step();
            }
            EditKey::Redo => {
                e.redo_step();
            }
            EditKey::Preview => {
                if e.previewing {
                    e.previewing = false;
                    play = Some(false);
                } else if e.edl.has_changes() {
                    (seek, play) = e.start_preview(position);
                }
            }
            // Space: plays or pauses the result. With nothing changed the result is the video.
            EditKey::PlayResult => {
                if e.previewing && paused && e.preview_waiting() {
                    // Waiting for the edited sound: Space gives the wait up.
                    e.previewing = false;
                } else if !paused {
                    e.previewing = false;
                    play = Some(false);
                } else if e.edl.has_changes() {
                    (seek, play) = e.start_preview(position);
                } else {
                    play = Some(true);
                }
            }
            // Shift+Space: the video as it was. While the result plays this goes on with the
            // original from the same place.
            EditKey::PlayOriginal => {
                if e.previewing {
                    e.previewing = false;
                    play = Some(true);
                } else {
                    play = Some(paused);
                }
            }
        }
        if let Some(t) = seek {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        if let Some(forward) = step {
            self.apply(PlayerCommand::FrameStep { forward });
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
        self.settle_hidden_editor();
        self.pick_up_browsed();
        self.open_wanted_editor();
        // The Video editing page: a list read on its worker, pictures made.
        page::page_news(self);
        let ui = self.ui();
        push_edit_flags(&ui);
        let state = ui.global::<VideoEditState>();
        // The export's news first, whichever tab is in front.
        let finished = self.slot_mut().editor.as_mut().is_some_and(poll_job);
        // The editor's video was replaced in its tab, or the tab is gone: its
        // cuts are put aside (an export runs on until it ends).
        let gone = self.slot().editor.as_ref().filter(|e| {
            !e.exporting()
                && self.tabs.iter().find(|t| t.id == e.tab).is_none_or(|t| {
                    t.path.as_deref() != Some(e.path.as_path()) || t.photo.is_some()
                })
        });
        if let Some(e) = gone {
            if finished {
                // It ended out of sight: a word about it, since its sheet cannot show.
                let strings = ui.global::<crate::Strings>();
                match &e.job {
                    Job::Done(_) => self.note(strings.get_export_done()),
                    Job::Failed(_) => self.note_error(strings.get_export_failed()),
                    _ => {}
                }
            }
            self.stash_editor();
        }
        // A panel that has just opened closes the others.
        self.popovers_sync();
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            if state.get_open() {
                state.set_open(false);
                state.set_sheet_open(false);
                // Another tab, Home: its sheets and sliders are not left open for the next
                // editor to show.
                tracks::reset_ui(&ui);
            }
            self.masks_sync();
            self.overlays_sync();
            return;
        };
        e.pick_up_index();
        // A change made without telling the editor still gets its place in the order of steps.
        e.note_edl_steps();
        if let Some(name) = e.set_aside.take() {
            let text = ui
                .global::<crate::Strings>()
                .invoke_edit_set_aside(name.into());
            self.note_error(text);
        }
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let job_changed = finished;
        if e.index.is_some() {
            e.refresh_plans();
        }
        self.video_sound_sync();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        // Past the end of the video the editor keeps the playhead (`tail.rs`).
        let position = e.tail_position(position, paused, Instant::now());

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
                // Waiting for its sound to be made is not a pause.
                if !e.preview_waiting()
                    && (seen_playing || since.elapsed() > Duration::from_secs(2))
                {
                    e.previewing = false;
                }
            } else if let Some(target) = e.edl.skip_target(position) {
                let fresh = e
                    .preview_seek
                    .is_none_or(|(t, at)| (t - target).abs() > 1e-3 || at.elapsed() > SKIP_RETRY);
                if target >= e.edl.timeline_end() - e.frame {
                    pause = true;
                    e.previewing = false;
                } else if fresh {
                    seek = Some(target);
                    e.preview_seek = Some((target, Instant::now()));
                }
            } else if let Some(last) = e.edl.kept_ranges_with_tail().last()
                && position >= last.1 - e.frame * 0.5
            {
                pause = true;
                e.previewing = false;
            }
        }
        // Playing only the dragged range: it pauses at the range's end.
        if let Some(rp) = e.range_play {
            if e.range != Some(rp.range) {
                // The range was changed or went: what plays goes on as it is.
                e.range_play = None;
            } else if paused {
                if !rp.held && (rp.seen_playing || rp.since.elapsed() > Duration::from_secs(2)) {
                    e.range_play = None;
                }
            } else {
                let arrived = rp.arrived || (position >= rp.range.0 - 0.3 && position < rp.range.1);
                e.range_play = Some(RangePlay {
                    seen_playing: true,
                    arrived,
                    held: false,
                    ..rp
                });
                if arrived && position >= rp.range.1 - e.frame * 0.5 {
                    pause = true;
                    seek = seek.or(Some(rp.range.1));
                    e.range_play = None;
                } else if !arrived && rp.since.elapsed() > Duration::from_secs(3) {
                    // The player never went to the start: give up.
                    e.range_play = None;
                }
            }
        }
        if !paused || e.sound.recording() {
            e.follow(position);
        }
        let window_open = !state.get_open();
        if window_open {
            tracks::reset_ui(&ui);
        }
        state.set_playing(!paused);
        state.set_range_playing(e.range_playing(paused));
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
        self.tail_sync(position);
        self.masks_sync();
        self.overlays_sync();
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
        let scale = f64::from(self.ui().window().scale_factor());
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.index.is_none() {
            return;
        }
        if !e.aspect_from_frame {
            e.aspect = aspect;
        }
        // Frames are made at the size they are shown at, in device pixels (twice the points on
        // a Retina screen), in a few steps: a band that is dragged taller makes a new set only
        // when it crosses a step, and the set before stands in until the new frames are in.
        let width = frame_width(e.tile_width(e.aspect) * scale);
        if e.thumbs.is_some() && e.thumbs_width != width {
            e.thumbs_prev = e.thumbs.take();
        }
        if e.thumbs.is_none() {
            let Some(media) = media else { return };
            e.thumbs_width = width;
            e.thumbs = Some(ChapterThumbs::sized(media, &e.path, width, move || {
                crate::app::notify::tick(&weak)
            }));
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
            // The read with the old tools stops: its answer would be about them.
            e.load_cancel.cancel();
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

    /// A press on the strip. `mode` 0 chooses the segment there and goes there, 1 (Ctrl or
    /// Command) adds it to or takes it out of the choice, 2 (Shift) chooses everything from the
    /// last one chosen to it. The last two leave the playhead where it is.
    fn video_edit_pick(&mut self, t: f64, mode: i32) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        if t > e.edl.duration() && mode == 0 && self.video_edit_tail_pick(t) {
            return;
        }
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let t = t.clamp(0.0, e.edl.duration());
        e.masks.deselect();
        e.overlays.deselect();
        let i = e.edl.segment_at(t);
        if mode != 3 || !e.range.is_some_and(|(a, b)| t >= a && t <= b) {
            e.range = None;
        }
        e.select_clip(None);
        e.sound.volume = None;
        // Going to a place while the result plays goes on playing the result from there.
        let keep_previewing = e.previewing && (mode == 0 || mode == 3);
        match mode {
            1 => {
                match e.selected.binary_search(&i) {
                    Ok(at) => {
                        e.selected.remove(at);
                    }
                    Err(at) => e.selected.insert(at, i),
                }
                e.anchor = Some(i);
            }
            2 => {
                let from = e.anchor.unwrap_or(i);
                e.selected = (from.min(i)..=from.max(i)).collect();
                e.anchor = Some(from);
            }
            // A right click: the part under the pointer, unless it is already among the chosen.
            3 => {
                if !e.selected.contains(&i) {
                    e.select(vec![i]);
                }
            }
            _ => e.select(vec![i]),
        }
        e.previewing = keep_previewing;
        if keep_previewing {
            // The playing check starts over: the seek is no pause.
            e.preview_seek = None;
            e.preview_since = Some((Instant::now(), true));
        }
        e.pushed = None;
        if mode == 0 || mode == 3 {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        self.video_edit_sync();
    }

    /// A drag on the strip from `a` to `b` seconds.
    fn video_edit_range(&mut self, a: f64, b: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        e.select_clip(None);
        e.set_range(a, b);
        self.video_edit_sync();
    }

    /// An edge of the dragged range moved (1 the start, 2 the end).
    fn video_edit_range_edge(&mut self, edge: i32, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        e.set_range_edge(edge, t);
        self.video_edit_sync();
    }

    /// The range was dragged or its edge moved, and let go: the playhead goes to its start (the
    /// smaller time, whichever way it was dragged), so Play starts there.
    fn video_edit_range_done(&mut self) {
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        let (seek, play) = e.range_released(position, paused);
        self.range_player(seek, play, paused);
    }

    /// Applies what a range's press or release asks of the player, then syncs.
    fn range_player(&mut self, seek: Option<f64>, play: Option<bool>, paused: bool) {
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

    /// The button over the range: plays the range (with the edited sound) to its end, or
    /// pauses it while it plays.
    fn video_edit_play_range(&mut self) {
        let position = self.state().position;
        let paused = self.state().paused;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.recording() {
            return;
        }
        let (seek, play) = e.range_play_press(position, paused);
        self.range_player(seek, play, paused);
    }

    /// The bar under the strip: the view's left edge goes to `t`.
    fn video_edit_view_to(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let span = e.view.1 - e.view.0;
        e.set_view(t, span);
        self.video_edit_sync();
    }

    fn video_edit_scrub(&mut self, t: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let end = e.edl.duration();
        if t > end && self.video_edit_tail_pick(t) {
            return;
        }
        self.tab().scrub(t.clamp(0.0, end));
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

    /// The zoom slider: the view as wide as `level` says, around the playhead.
    fn video_edit_zoom_to(&mut self, level: f64) {
        let position = self.state().position;
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let (a, b) = e.view;
        let anchor = zoom_anchor(e.view, position);
        let at = a + (b - a) * anchor;
        let span = zoom_span(level, e.extent());
        e.set_view(at - span * anchor, span);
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

    fn video_edit_strip(&mut self, px: f64, height: f64) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let height = ((height / 24.0).round() * 24.0).max(48.0);
        if (e.strip_px - px).abs() >= 1.0 || e.strip_h != height {
            e.strip_px = px.max(1.0);
            e.strip_h = height;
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
        } else {
            // A file may have come or gone since: the name is looked for again.
            e.out_name = None;
        }
        e.pushed = None;
        self.video_edit_sync();
    }

    /// The advanced choice of the export sheet: leave the location tags out of the result.
    fn video_edit_strip_location(&mut self, on: bool) {
        if let Some(e) = self.front_editor_mut()
            && !e.exporting()
        {
            e.strip_location = on;
            e.pushed = None;
        }
        self.video_edit_sync();
    }

    /// The advanced choice of the export sheet: make the whole video again.
    fn video_edit_reencode_all(&mut self, on: bool) {
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if on != e.reencode_all && !e.exporting() {
            e.reencode_all = on && e.exact_ok;
            e.job = Job::Idle;
        }
        self.video_edit_sync();
    }

    fn video_edit_export(&mut self) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let Some(index) = e.index.clone() else { return };
        if e.exporting() || (!e.edl.has_changes() && e.masks.is_empty()) || e.sound.recording() {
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
        // Masks this build cannot draw (made by a newer vuna) would leave what they hide as it
        // is: no export.
        let undrawable = e
            .loaded
            .as_ref()
            .map_or(0, vuna_videoedit::mask::undrawable);
        if undrawable > 0 {
            e.job = Job::UndrawableMasks(undrawable);
            e.sheet_open = true;
            self.video_edit_sync();
            return;
        }
        // A sound file that is gone would stop ffmpeg with its own words: said plainly first.
        if sound::plan_audio(e).is_some()
            && let Some(name) = e.first_missing_clip()
        {
            e.job = Job::MissingClip(name);
            e.sheet_open = true;
            self.video_edit_sync();
            return;
        }
        e.previewing = false;
        let keep = e.edl.kept_ranges();
        // The plans of this very version decide how it is made (a stale one could copy with a
        // cut moved, or make the whole video again for nothing).
        e.refresh_plans();
        let options = e.options(e.effective());
        let planned = match plan_with_masks(&index, &keep, &options, e.masks.list()) {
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
            temps: new_ledger(),
        };
        // An eject waits for the export (see `volumes::pending_work`): the guard lives in the
        // waker, which the export's thread keeps until it ends.
        let reading = crate::volumes::read_guard(&request.source);
        let wake = move || {
            let _ = &reading;
            crate::app::notify::tick(&weak);
        };
        let options = vuna_videoedit::ExportOptions {
            strip_location: e.strip_location,
        };
        match ExportJob::start_with(tools, request, options, wake) {
            Ok(job) => {
                e.job = Job::Running(job);
                e.export_for = e.edits;
                e.sheet_open = true;
            }
            Err(err) => tracing::warn!("thread vuna-edit-export not started: {err}"),
        }
        self.video_edit_sync();
    }

    fn video_edit_cancel(&mut self) {
        if let Some(e) = self.slot().editor.as_ref()
            && let Job::Running(job) = &e.job
        {
            job.cancel();
        }
    }

    fn video_edit_result(&self) -> Option<PathBuf> {
        match &self.front_editor()?.job {
            Job::Done(r) => Some(r.path.clone()),
            _ => None,
        }
    }

    /// Before `closing` goes. When it would stop a running export, the question "stop the
    /// export and close?" opens instead, and `true` says to wait for the answer.
    pub fn video_edit_hold_close(&mut self, closing: Closing) -> bool {
        if !self.slot_mut().hold(closing) {
            // No export runs; an edit that is worth keeping asks about its cuts instead.
            return self.ask_keep(closing);
        }
        let ui = self.ui();
        let st = ui.global::<VideoEditState>();
        if !st.get_stop_confirm_open() {
            // "Keep exporting" has the ring: Enter alone never stops an export.
            st.set_stop_confirm_focus(0);
            st.set_stop_confirm_open(true);
        }
        true
    }

    /// Whether the video of tab `id` is being exported.
    pub fn video_edit_exporting(&self, id: TabId) -> bool {
        self.slot()
            .editor
            .as_ref()
            .is_some_and(|e| e.tab == id && e.exporting())
    }

    /// The window or the app is going: a running export stops now (ffmpeg is killed and its
    /// unfinished file removed) and the editor goes with it.
    pub fn video_edit_stop(&mut self) {
        self.slot_mut().confirm = None;
        self.stash_editor();
    }

    /// "Keep exporting", Esc, or a click beside the question.
    fn video_edit_confirm_no(&mut self) {
        self.slot_mut().confirm = None;
        self.ui()
            .global::<VideoEditState>()
            .set_stop_confirm_open(false);
    }

    /// "Stop and close": the export stops, then what waited closes.
    fn video_edit_confirm_yes(&mut self) {
        let Some(closing) = self.slot_mut().answer_stop() else {
            return;
        };
        self.video_edit_confirm_no();
        self.video_edit_stop();
        match closing {
            Closing::Tab(id) => self.close_by_id(id),
            // Only a tab, a window or the app can wait for an export to stop.
            Closing::Editor => self.video_edit_close_now(),
            Closing::Window => crate::windows::request_close(self.window),
            // Not from inside this window's callback (see `windows::quit`). The other windows
            // still ask about their own exports and edits: this answer was about this one's.
            Closing::Quit => {
                let _ = slint::invoke_from_event_loop(crate::windows::quit);
            }
        }
    }

    /// While the question is open it has the keyboard, and every key stops here. Left, Right
    /// and Tab move between its two buttons, Enter presses the one with the ring, Esc keeps
    /// exporting.
    pub fn video_edit_confirm_key(&mut self, text: &str) -> bool {
        use slint::platform::Key;
        if self.keep_confirm_key(text) {
            return true;
        }
        if self.slot().confirm.is_none() {
            return false;
        }
        let is = |k: Key| text == SharedString::from(k).as_str();
        let ui = self.ui();
        let st = ui.global::<VideoEditState>();
        if is(Key::LeftArrow) || is(Key::RightArrow) || is(Key::Tab) || is(Key::Backtab) {
            st.set_stop_confirm_focus(1 - st.get_stop_confirm_focus());
        } else if is(Key::Return) {
            if st.get_stop_confirm_focus() == 1 {
                self.video_edit_confirm_yes();
            } else {
                self.video_edit_confirm_no();
            }
        } else if is(Key::Escape) {
            self.video_edit_confirm_no();
        }
        true
    }
}

impl Slot {
    /// Whether `closing` stops a running export and must wait for the user's answer. If so, it
    /// is what the question now waits for.
    fn hold(&mut self, closing: Closing) -> bool {
        let Some(e) = self.editor.as_ref() else {
            return false;
        };
        if !e.exporting() || matches!(closing, Closing::Tab(id) if id != e.tab) {
            return false;
        }
        // Asked again while open (the system's close, say): the wider closing is kept, and so
        // is the moment the question opened.
        self.confirm = Some(match self.confirm {
            Some((old, at)) if breadth(old) > breadth(closing) => (old, at),
            Some((_, at)) => (closing, at),
            None => (closing, Instant::now()),
        });
        true
    }

    /// "Stop and close" was pressed: what waited, unless the question opened too recently for
    /// the press to count.
    fn answer_stop(&mut self) -> Option<Closing> {
        let (closing, opened) = self.confirm?;
        if opened.elapsed() < ARM_AFTER {
            return None;
        }
        self.confirm = None;
        Some(closing)
    }
}

/// How much a closing takes with it: the app, then a window, then a tab.
fn breadth(closing: Closing) -> u8 {
    match closing {
        Closing::Tab(_) | Closing::Editor => 0,
        Closing::Window => 1,
        Closing::Quit => 2,
    }
}

/// Moves a finished export's result into the editor. `true` when something changed.
fn poll_job(e: &mut Editor) -> bool {
    let Job::Running(job) = &mut e.job else {
        return false;
    };
    let Some(result) = job.take_result() else {
        return false;
    };
    // The next export looks for a free name again (this one took one).
    e.out_name = None;
    e.job = match result {
        Ok(r) => {
            // Changed while it ran: the file is of the edit as it was, and the edit stays one
            // being worked on.
            if e.edits == e.export_for {
                e.remember_export(&r.path);
            }
            Job::Done(r)
        }
        Err(ExportError::Cancelled) => Job::Cancelled,
        Err(err) => Job::Failed(err),
    };
    e.sheet_open = true;
    true
}

/// Whether the part the Use / Do not use switch acts on is used now: any of the chosen parts, or,
/// when none is chosen, the part under the playhead (the same parts `Editor::targets` gives).
fn targets_kept(edl: &EditList, selected: &[usize], position: f64) -> bool {
    let kept_at = |i: usize| edl.segments().get(i).is_none_or(|s| s.kept);
    if selected.is_empty() {
        kept_at(edl.segment_at(position))
    } else {
        selected.iter().any(|&i| kept_at(i))
    }
}

/// Hands the window the editor's state. The models are rebuilt only when something they show
/// changed; the playhead and the progress are cheap and always set.
fn push_state(e: &mut Editor, ui: &AppWindow, position: f64, force: bool) {
    // What the sheet says comes from the plans of the edit as it is now.
    if e.index.is_some() {
        e.refresh_plans();
    }
    let st = ui.global::<VideoEditState>();
    st.set_position(position as f32);
    // A write that failed (a read-only folder, a name too long) is said while it lasts.
    let save_error = e
        .store
        .and_then(|s| s.last_error(&e.path))
        .unwrap_or_default();
    if st.get_save_error() != save_error.as_str() {
        st.set_save_error(save_error.into());
    }
    st.set_previewing(e.previewing);
    if let Job::Running(job) = &e.job {
        st.set_progress(job.fraction() as f32);
    }
    let now = Pushed {
        version: e.version,
        view: (e.view.0.to_bits(), e.view.1.to_bits()),
        strip_px: e.strip_px as u64,
        strip_h: e.strip_h as u64,
        selected: e.selected.clone(),
        mark_in: e.mark_in.map(f64::to_bits),
        range: e.range.map(|(a, b)| (a.to_bits(), b.to_bits())),
        load_state: e.load_state(),
        precision: e.effective(),
        plans_for: e.plans_for,
        sheet_open: e.sheet_open,
        job: match e.job {
            Job::Idle => 0,
            Job::Running(_) => 1,
            Job::Done(_) => 2,
            Job::Failed(_) | Job::MissingClip(_) | Job::UndrawableMasks(_) => 3,
            Job::Cancelled => 4,
        },
        sound: sound::generation(e),
    };
    // The toggle's side follows the playhead while no part is chosen, so it is set on every sync.
    st.set_selected_kept(targets_kept(&e.edl, &e.selected, position));
    let same = !force && e.pushed.as_ref() == Some(&now);
    // Frames arrive on their own: the strip's are looked at on every sync while the editor
    // shows (cheap, `ChapterThumbs` keeps the images it made).
    push_frames(e, ui);
    push_wave(e, ui);
    sound::push(e, ui, !same);
    if same {
        return;
    }
    e.pushed = Some(now);

    let total = e.edl.duration();
    st.set_duration(e.extent() as f32);
    st.set_ready(e.index.is_some());
    st.set_state(e.load_state());
    let detail = match &*e.load.locked() {
        Load::Failed(why) | Load::OldTool(why) => why.clone(),
        _ => String::new(),
    };
    let (a, b) = e.view;
    st.set_view_start(a as f32);
    st.set_view_end(b as f32);
    st.set_zoom_level(zoom_level(b - a, e.extent()) as f32);
    st.set_zoom_step(zoom_step(e.extent()) as f32);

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
            selected: e.selected.contains(&i),
        })
        .collect();
    st.set_segments(ModelRc::new(VecModel::from(segments)));
    st.set_has_selection(!e.selected.is_empty());
    st.set_selected_count(e.selected.len() as i32);
    st.set_mark_in(e.mark_in.map_or(-1.0, |t| t as f32));
    st.set_range_start(e.range.map_or(-1.0, |r| r.0 as f32));
    st.set_range_end(e.range.map_or(-1.0, |r| r.1 as f32));
    st.set_mark_in_text(e.mark_in.map(fine_clock).unwrap_or_default().into());
    st.set_can_undo(e.edl.can_undo() || e.masks.can_undo());
    st.set_can_redo(e.masks.can_redo_any());
    st.set_modified(e.edl.is_modified());
    st.set_changed(e.edl.has_changes());
    st.set_kept_length(Clock(e.edl.output_duration()).to_string().into());
    // What the sheet says is what the plan of the chosen precision will really give.
    let precision = e.effective();
    let planned = match precision {
        Precision::Fast => e.plans[0].as_ref(),
        Precision::Smart => e.plans[1].as_ref(),
        Precision::Exact => e.plans[2].as_ref(),
    }
    .and_then(|p| p.as_ref().ok())
    .map_or(e.edl.kept_duration(), |p| p.duration);
    st.set_result_length(Clock(planned).to_string().into());
    st.set_kept_count(e.edl.kept_ranges().len() as i32);
    st.set_cut_points(cut_points_text(&e.edl.cut_points()).into());
    st.set_full_length(Clock(total).to_string().into());

    // The sheet.
    st.set_sheet_open(e.sheet_open);
    st.set_precision(match precision {
        Precision::Fast => 0,
        Precision::Smart => 1,
        Precision::Exact => 2,
    });
    st.set_smart_ok(e.smart_ok && matches!(e.plans[1], Some(Ok(_))));
    // Copied although a cut needs making again: this ffmpeg cannot (the cuts move a little).
    st.set_cuts_move(precision == Precision::Fast && e.edl.is_modified() && !e.copy_is_exact());
    // Made again whole without being asked: why, in plain words.
    st.set_reencode_why(if precision == Precision::Exact && !e.reencode_all {
        if e.smart_why == 0 { 5 } else { e.smart_why }
    } else {
        0
    });
    st.set_codec(e.codec.clone().into());
    st.set_exact_ok(e.exact_ok);
    st.set_reencode_all(e.reencode_all && e.exact_ok);
    st.set_strip_location(e.strip_location);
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
    let out_name = match &e.out_name {
        Some(name) => name.clone(),
        None => {
            let name = output_name(e);
            e.out_name = Some(name.clone());
            name
        }
    };
    st.set_out_name(out_name.into());
    st.set_max_parts(PlanOptions::default().max_ranges as i32);
    let (job, job_error, job_detail) = match &e.job {
        Job::Idle => (0, 0, String::new()),
        Job::Running(_) => (1, 0, String::new()),
        Job::Done(r) if r.report.ok() => (2, 0, String::new()),
        Job::Done(r) => (3, 0, unreadable_detail(r)),
        Job::Failed(err) => {
            let code = match err {
                ExportError::NoSpace { .. } => 1,
                ExportError::ReadOnly(_) => 2,
                ExportError::Plan(PlanError::TooManySegments { .. }) => 3,
                ExportError::Plan(PlanError::NothingKept) => 4,
                ExportError::ToolMissing => 5,
                ExportError::OverlayMissing(_) => 6,
                _ => 0,
            };
            (4, code, error_detail(err))
        }
        Job::MissingClip(name) => (4, 7, name.clone()),
        Job::UndrawableMasks(n) => (4, 8, n.to_string()),
        Job::Cancelled => (5, 0, String::new()),
    };
    let problems = match &e.job {
        Job::Done(r) => problem_rows(&r.report.problems),
        _ => Vec::new(),
    };
    st.set_problems(ModelRc::new(VecModel::from(problems)));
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
    let mut images = thumbs.images_for(&times);
    // Frames of the size before stand in for the ones not made yet; once every tile has its
    // own, the old set goes.
    if let Some(prev) = e.thumbs_prev.as_ref() {
        if images.iter().all(Option::is_some) {
            e.thumbs_prev = None;
        } else {
            for (image, old) in images.iter_mut().zip(prev.images_for(&times)) {
                if image.is_none() {
                    *image = old;
                }
            }
        }
    }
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

/// The waveform as bars over the strip's view: made again when the view, the strip's width or
/// the editor in front changes.
fn push_wave(e: &mut Editor, ui: &AppWindow) {
    e.wave.pick_up();
    let st = ui.global::<VideoEditState>();
    let key = (
        e.wave.id,
        e.view.0.to_bits(),
        e.view.1.to_bits(),
        e.strip_px as u64,
    );
    if e.wave.pushed == Some(key) {
        return;
    }
    e.wave.pushed = Some(key);
    st.set_wave_id(e.wave.id);
    let bars = match &e.wave.peaks {
        Some(p) => {
            // A bar every 2 px: the finer the peaks (a hundred a second), the more of them show.
            let n = ((e.strip_px / 2.0) as usize).clamp(50, 1600);
            p.bars(e.view.0, e.view.1, n)
        }
        None => Vec::new(),
    };
    st.set_wave_buckets(bars.len() as f32);
    st.set_wave_bars(ModelRc::new(VecModel::from(bars)));
}

/// The places where the output is cut, as the sheet lists them: the first few, then a count.
fn cut_points_text(points: &[f64]) -> String {
    const SHOWN: usize = 6;
    let mut text: Vec<String> = points
        .iter()
        .take(SHOWN)
        .map(|t| Clock(*t).to_string())
        .collect();
    if points.len() > SHOWN {
        text.push(format!("+{}", points.len() - SHOWN));
    }
    text.join(", ")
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

/// What the check after exporting found, one row per finding: `kind` picks the sentence in the
/// sheet (`ExportSheet.problem-text`), `a` and `b` are the numbers it names.
fn problem_rows(problems: &[VerifyProblem]) -> Vec<ExportProblem> {
    let row = |kind: i32, a: String, b: String| ExportProblem {
        kind,
        a: a.into(),
        b: b.into(),
    };
    let mut rows: Vec<ExportProblem> = Vec::new();
    for p in problems {
        let next = match p {
            VerifyProblem::DurationOff { expected, actual } => {
                row(0, fine_clock(*actual), fine_clock(*expected))
            }
            VerifyProblem::AvOffset(offset) if *offset >= 0.0 => {
                row(1, format!("{offset:.2}"), String::new())
            }
            VerifyProblem::AvOffset(offset) => row(2, format!("{:.2}", -offset), String::new()),
            VerifyProblem::NonMonotonic { .. } => row(3, String::new(), String::new()),
            VerifyProblem::Gap { at, .. } => row(4, Clock(*at).to_string(), String::new()),
            VerifyProblem::MissingStream(StreamKind::Video) => row(5, String::new(), String::new()),
            VerifyProblem::MissingStream(StreamKind::Audio) => row(6, String::new(), String::new()),
            VerifyProblem::MissingStream(StreamKind::Subtitle) => {
                row(7, String::new(), String::new())
            }
            VerifyProblem::MissingStream(_) => row(9, String::new(), String::new()),
            VerifyProblem::Unreadable(_) => row(8, String::new(), String::new()),
        };
        // One sentence says it once (several streams can have the same finding).
        if !rows
            .iter()
            .any(|r| r.kind == next.kind && r.a == next.a && r.b == next.b)
        {
            rows.push(next);
        }
    }
    rows
}

/// A length as the player shows it, with hundredths: `1:02.50`.
fn fine_clock(secs: f64) -> String {
    let secs = secs.max(0.0);
    let whole = secs.floor();
    let hundredths = (((secs - whole) * 100.0).round() as u32).min(99);
    format!("{}.{hundredths:02}", Clock(whole))
}

/// ffprobe's words when the new file could not be read back, for the small print.
fn unreadable_detail(r: &ExportResult) -> String {
    r.report
        .problems
        .iter()
        .find_map(|p| match p {
            VerifyProblem::Unreadable(why) => Some(why.chars().take(240).collect()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The technical end of an error for the small print (ffmpeg's last line).
fn error_detail(err: &ExportError) -> String {
    match err {
        ExportError::OverlayMissing(path) => path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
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
    st.on_keep_only(handle(app, |a| a.video_edit_key(EditKey::KeepOnly)));
    st.on_use_part(handle(app, |a| a.video_edit_key(EditKey::Use)));
    st.on_skip_part(handle(app, |a| a.video_edit_key(EditKey::Skip)));
    st.on_invert(handle(app, |a| a.video_edit_key(EditKey::Invert)));
    st.on_start_here(handle(app, |a| a.video_edit_key(EditKey::StartHere)));
    st.on_end_here(handle(app, |a| a.video_edit_key(EditKey::EndHere)));
    st.on_prev_frame(handle(app, |a| a.video_edit_key(EditKey::FramePrev)));
    st.on_next_frame(handle(app, |a| a.video_edit_key(EditKey::FrameNext)));
    st.on_undo(handle(app, |a| a.video_edit_key(EditKey::Undo)));
    st.on_redo(handle(app, |a| a.video_edit_key(EditKey::Redo)));
    st.on_preview(handle(app, |a| a.video_edit_key(EditKey::Preview)));
    st.on_open_sheet(handle(app, |a| a.video_edit_sheet(true)));
    st.on_close_sheet(handle(app, |a| a.video_edit_sheet(false)));
    st.on_export(handle(app, App::video_edit_export));
    st.on_cancel(handle(app, App::video_edit_cancel));
    st.on_stop_confirm_yes(handle(app, App::video_edit_confirm_yes));
    st.on_stop_confirm_no(handle(app, App::video_edit_confirm_no));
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
    sound::wire(ui, app);
    tracks::wire(ui, app);
    masks::wire(ui, app);
    overlays::wire(ui, app);
    tail::wire(ui, app);
    page::wire(ui, app);
    close_ask::wire(ui, app);
    let a = app.clone();
    st.on_zoom(move |factor, anchor| {
        a.borrow_mut()
            .video_edit_zoom(f64::from(factor), f64::from(anchor))
    });
    let a = app.clone();
    st.on_zoom_to(move |level| a.borrow_mut().video_edit_zoom_to(f64::from(level)));
    let a = app.clone();
    st.on_scroll(move |fraction| a.borrow_mut().video_edit_scroll(f64::from(fraction)));
    let a = app.clone();
    st.on_pick(move |t, mode| a.borrow_mut().video_edit_pick(f64::from(t), mode));
    let a = app.clone();
    st.on_range(move |from, to| {
        a.borrow_mut()
            .video_edit_range(f64::from(from), f64::from(to))
    });
    let a = app.clone();
    st.on_range_edge(move |edge, t| a.borrow_mut().video_edit_range_edge(edge, f64::from(t)));
    let a = app.clone();
    st.on_range_done(move || a.borrow_mut().video_edit_range_done());
    let a = app.clone();
    st.on_play_range(move || a.borrow_mut().video_edit_play_range());
    let a = app.clone();
    st.on_view_to(move |t| a.borrow_mut().video_edit_view_to(f64::from(t)));
    let a = app.clone();
    st.on_scrub(move |t| a.borrow_mut().video_edit_scrub(f64::from(t)));
    let a = app.clone();
    st.on_strip_resized(move |w, h| a.borrow_mut().video_edit_strip(f64::from(w), f64::from(h)));
    st.on_split_saved(|px| {
        // The divider between the picture and the sound, remembered (0: the default again).
        sound::write_setting(
            "strip_split",
            if px > 0.0 {
                serde_json::json!(f64::from(px).round())
            } else {
                serde_json::Value::Null
            },
        );
    });
    st.on_head_saved(|px| {
        // The track headers' column, remembered (0: the default again).
        sound::write_setting(
            "head_w",
            if px > 0.0 {
                serde_json::json!(f64::from(px).round())
            } else {
                serde_json::Value::Null
            },
        );
    });
    let a = app.clone();
    st.on_set_reencode_all(move |on| a.borrow_mut().video_edit_reencode_all(on));
    let a = app.clone();
    st.on_set_strip_location(move |on| a.borrow_mut().video_edit_strip_location(on));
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

    #[test]
    fn the_zoom_slider_runs_from_the_whole_video_to_the_narrowest_view() {
        let total = 600.0;
        assert_eq!(zoom_level(total, total), 0.0);
        assert!((zoom_level(MIN_SPAN, total) - 1.0).abs() < 1e-12);
        assert!((zoom_span(0.0, total) - total).abs() < 1e-9);
        assert!((zoom_span(1.0, total) - MIN_SPAN).abs() < 1e-9);
        // A log scale: the middle is the geometric mean, and each place comes back.
        assert!((zoom_span(0.5, total) - (total * MIN_SPAN).sqrt()).abs() < 1e-9);
        for f in [0.0, 0.1, 0.33, 0.5, 0.9, 1.0] {
            assert!((zoom_level(zoom_span(f, total), total) - f).abs() < 1e-9);
        }
        // Out of range or a video no longer than the narrowest view: the ends, never NaN.
        assert_eq!(zoom_level(total * 2.0, total), 0.0);
        assert_eq!(zoom_level(0.5, total), 1.0);
        assert_eq!(zoom_level(1.0, 1.5), 0.0);
        assert_eq!(zoom_span(0.7, 1.5), 1.5);
        // The playhead keeps its place in the view; out of view, the middle does.
        // A button's step is a view 1.5 times as wide.
        let f = zoom_level(60.0, total);
        let wider = zoom_span(f - zoom_step(total), total);
        assert!((wider / 60.0 - 1.5).abs() < 1e-9);
        assert_eq!(zoom_step(1.0), 1.0);
        assert!((zoom_anchor((10.0, 20.0), 12.5) - 0.25).abs() < 1e-12);
        assert_eq!(zoom_anchor((10.0, 20.0), 30.0), 0.5);
    }
    use super::testing::{editor, remembering};
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use vuna_videoedit::{Progress, Stage, VerifyReport};

    /// A backend whose export waits until it is let go (`finish`) or cancelled, and notes that
    /// it saw the cancel.
    struct Fake {
        finish: Arc<Mutex<Option<Result<ExportResult, ExportError>>>>,
        saw_cancel: Arc<AtomicBool>,
    }

    impl Backend for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn probe(&self, _: &Path, _: &CancelFlag) -> Result<MediaIndex, ExportError> {
            Err(ExportError::ToolMissing)
        }
        fn supports(&self, _: Precision, _: &MediaIndex) -> Result<(), String> {
            Ok(())
        }
        fn export(
            &self,
            _: &ExportRequest,
            progress: &mut dyn FnMut(Progress),
            cancel: &CancelFlag,
        ) -> Result<ExportResult, ExportError> {
            progress(Progress {
                stage: Stage::Copy,
                fraction: 0.25,
            });
            loop {
                if cancel.is_cancelled() {
                    self.saw_cancel.store(true, Ordering::Relaxed);
                    return Err(ExportError::Cancelled);
                }
                if let Some(result) = self.finish.locked().take() {
                    return result;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }

    type Finish = Arc<Mutex<Option<Result<ExportResult, ExportError>>>>;

    /// An editor on tab `tab` with an export running on a fake backend.
    fn exporting(tab: TabId) -> (Editor, Finish, Arc<AtomicBool>) {
        let mut e = editor();
        e.tab = tab;
        let (finish, saw_cancel) = start_fake_export(&mut e);
        (e, finish, saw_cancel)
    }

    /// Starts an export of `e` on a fake backend, as `video_edit_export` would.
    fn start_fake_export(e: &mut Editor) -> (Finish, Arc<AtomicBool>) {
        let finish: Finish = Arc::default();
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(Fake {
            finish: finish.clone(),
            saw_cancel: saw_cancel.clone(),
        });
        let index = Arc::new(MediaIndex::default());
        let request = ExportRequest {
            source: PathBuf::from("/videos/clip.mp4"),
            index,
            plan: ExportPlan {
                precision: Precision::Fast,
                kept: Vec::new(),
                streams: Vec::new(),
                video_pieces: Vec::new(),
                audio_streams: Vec::new(),
                chapters: Vec::new(),
                duration: 1.0,
                estimated_bytes: 1,
                seek_to: None,
                warnings: Vec::new(),
                identity: false,
                audio_mix: None,
                masks: Vec::new(),
                overlays: Vec::new(),
            },
            dest_dir: None,
            temps: TempLedger::default(),
        };
        e.job = Job::Running(ExportJob::start(backend, request, || {}).unwrap());
        e.export_for = e.edits;
        (finish, saw_cancel)
    }

    fn result() -> ExportResult {
        ExportResult {
            path: PathBuf::from("/videos/clip cut.mp4"),
            bytes: 1,
            elapsed: Duration::ZERO,
            report: VerifyReport::default(),
        }
    }

    /// Polls until the job leaves `Running`.
    fn poll_until_over(e: &mut Editor) {
        let start = Instant::now();
        while !poll_job(e) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the job did not end"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_finished_export_is_picked_up_once() {
        let (mut e, finish, _) = exporting(1);
        assert!(e.exporting());
        assert!(!poll_job(&mut e));
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert!(matches!(e.job, Job::Done(_)));
        assert!(!e.exporting());
        assert!(e.sheet_open);
        assert!(!poll_job(&mut e));
    }

    #[test]
    fn a_failed_or_stopped_export_ends_the_job() {
        let (mut e, finish, _) = exporting(1);
        *finish.locked() = Some(Err(ExportError::NoFreeName(PathBuf::from("/videos"))));
        poll_until_over(&mut e);
        assert!(matches!(e.job, Job::Failed(ExportError::NoFreeName(_))));

        let (mut e, _, saw_cancel) = exporting(1);
        if let Job::Running(job) = &e.job {
            job.cancel();
        }
        poll_until_over(&mut e);
        assert!(matches!(e.job, Job::Cancelled));
        assert!(saw_cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn dropping_the_editor_stops_its_export() {
        let (e, _, saw_cancel) = exporting(1);
        let load_cancel = e.load_cancel.clone();
        drop(e);
        // The drop waited for the export to stop.
        assert!(saw_cancel.load(Ordering::Relaxed));
        assert!(load_cancel.is_cancelled());
    }

    #[test]
    fn only_closing_what_exports_waits_for_the_question() {
        let mut slot = Slot::default();
        assert!(!slot.hold(Closing::Window));
        slot.editor = Some(editor());
        assert!(!slot.hold(Closing::Window));
        assert!(!slot.hold(Closing::Quit));
        let (e, _, _) = exporting(1);
        slot.editor = Some(e);
        // Another tab closes as usual.
        assert!(!slot.hold(Closing::Tab(2)));
        assert!(slot.confirm.is_none());
        assert!(slot.hold(Closing::Tab(1)));
        assert_eq!(slot.confirm.map(|c| c.0), Some(Closing::Tab(1)));
    }

    #[test]
    fn the_wider_closing_waits() {
        let (e, _, _) = exporting(1);
        let mut slot = Slot {
            editor: Some(e),
            ..Slot::default()
        };
        assert!(slot.hold(Closing::Tab(1)));
        let opened = slot.confirm.unwrap().1;
        assert!(slot.hold(Closing::Quit));
        assert!(slot.hold(Closing::Window));
        assert!(slot.hold(Closing::Tab(1)));
        assert_eq!(slot.confirm, Some((Closing::Quit, opened)));
    }

    #[test]
    fn stop_and_close_counts_only_once_armed() {
        let (e, _, _) = exporting(1);
        let mut slot = Slot {
            editor: Some(e),
            ..Slot::default()
        };
        assert_eq!(slot.answer_stop(), None);
        assert!(slot.hold(Closing::Window));
        // A key held down from before the question opened.
        assert_eq!(slot.answer_stop(), None);
        assert!(slot.confirm.is_some());
        slot.confirm = Some((Closing::Window, Instant::now() - ARM_AFTER));
        assert_eq!(slot.answer_stop(), Some(Closing::Window));
        assert!(slot.confirm.is_none());
    }

    #[test]
    fn findings_are_sentences_with_their_numbers() {
        let rows = problem_rows(&[
            VerifyProblem::DurationOff {
                expected: 62.5,
                actual: 61.25,
            },
            VerifyProblem::AvOffset(0.125),
            VerifyProblem::AvOffset(-0.5),
            VerifyProblem::NonMonotonic { stream: 0 },
            VerifyProblem::NonMonotonic { stream: 1 },
            VerifyProblem::Gap {
                stream: 0,
                at: 75.0,
            },
            VerifyProblem::MissingStream(StreamKind::Video),
            VerifyProblem::MissingStream(StreamKind::Audio),
            VerifyProblem::MissingStream(StreamKind::Subtitle),
            VerifyProblem::MissingStream(StreamKind::Data),
            VerifyProblem::Unreadable("moov atom not found".into()),
        ]);
        let got: Vec<(i32, String, String)> = rows
            .iter()
            .map(|r| (r.kind, r.a.to_string(), r.b.to_string()))
            .collect();
        let s = |a: &str| a.to_string();
        assert_eq!(
            got,
            [
                (0, s("1:01.25"), s("1:02.50")),
                (1, s("0.12"), s("")),
                (2, s("0.50"), s("")),
                // Said once for both streams.
                (3, s(""), s("")),
                (4, s("1:15"), s("")),
                (5, s(""), s("")),
                (6, s(""), s("")),
                (7, s(""), s("")),
                (9, s(""), s("")),
                (8, s(""), s("")),
            ]
        );
        assert_eq!(fine_clock(3723.999), "1:02:03.99");
        assert_eq!(fine_clock(-1.0), "0:00.00");
    }

    #[test]
    fn every_finding_has_a_sentence_in_the_sheet() {
        let sheet = include_str!("../../ui/videoedit.slint");
        let po = include_str!("../../../../locales/ja/LC_MESSAGES/vuna-app.po");
        let body = sheet
            .split("function problem-text")
            .nth(1)
            .and_then(|s| s.split("\n    }\n").next())
            .expect("problem-text");
        // Kinds 0 to 8 by number, 9 as the last word.
        for kind in 0..=8 {
            assert!(body.contains(&format!("p.kind == {kind}")), "kind {kind}");
        }
        for msgid in body
            .split("@tr(\"")
            .skip(1)
            .filter_map(|s| s.split('"').next())
        {
            assert!(
                po.contains(&format!("msgctxt \"ExportSheet\"\nmsgid \"{msgid}\"")),
                "no translation for {msgid}"
            );
        }
    }

    #[test]
    fn cut_points_are_listed_in_the_sheet() {
        assert_eq!(cut_points_text(&[]), "");
        assert_eq!(cut_points_text(&[7.0, 73.0]), "0:07, 1:13");
        let many: Vec<f64> = (1..=9).map(f64::from).collect();
        assert_eq!(
            cut_points_text(&many),
            "0:01, 0:02, 0:03, 0:04, 0:05, 0:06, +3"
        );
    }

    #[test]
    fn the_tools_act_on_the_chosen_segments_or_the_one_under_the_playhead() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert_eq!(e.targets(30.0), vec![1]);
        e.select(vec![0, 2]);
        assert_eq!(e.targets(30.0), vec![0, 2]);
        assert_eq!(e.anchor, Some(0));
        // A change that leaves fewer segments drops the choice that no longer exists.
        e.selected = vec![1, 7];
        e.anchor = Some(7);
        e.changed();
        assert_eq!(e.selected, vec![1]);
        assert_eq!(e.anchor, None);
    }

    #[test]
    fn the_switch_reads_the_part_under_the_playhead_when_none_is_chosen() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert!(e.edl.set_kept_many(&[1], false));
        assert!(targets_kept(&e.edl, &[], 10.0));
        assert!(!targets_kept(&e.edl, &[], 30.0));
        assert!(targets_kept(&e.edl, &[], 50.0));
        // The chosen parts win over the playhead.
        assert!(!targets_kept(&e.edl, &[1], 10.0));
        assert!(targets_kept(&e.edl, &[0, 1], 30.0));
        // A choice that no longer exists counts as used.
        assert!(targets_kept(&e.edl, &[9], 30.0));
    }

    #[test]
    fn using_and_skipping_with_nothing_chosen_act_on_the_part_under_the_playhead() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert!(e.selected.is_empty());
        let chosen = e.targets(30.0);
        assert!(e.edl.set_kept_many(&chosen, false));
        assert_eq!(
            e.edl.segments().iter().map(|s| s.kept).collect::<Vec<_>>(),
            [true, false, true]
        );
        // The switch now reads "do not use" at 30 s and "use" elsewhere.
        assert!(!targets_kept(&e.edl, &e.selected, 30.0));
        assert!(targets_kept(&e.edl, &e.selected, 5.0));
        let chosen = e.targets(30.0);
        assert!(e.edl.set_kept_many(&chosen, true));
        assert!(e.edl.segments().iter().all(|s| s.kept));
    }

    #[test]
    fn i_and_o_add_ranges_instead_of_clearing() {
        let mut e = editor();
        e.exact_ok = true;
        e.reencode_all = true;
        // Two pairs on an untouched list give two kept ranges.
        e.mark_range_start(10.0);
        assert_eq!(e.mark_in, Some(10.0));
        e.keep_range_to(20.0);
        assert_eq!(e.mark_in, None);
        assert_eq!(e.edl.kept_ranges(), vec![(10.0, 20.0)]);
        e.mark_range_start(40.0);
        e.keep_range_to(50.0);
        assert_eq!(e.edl.kept_ranges(), vec![(10.0, 20.0), (40.0, 50.0)]);
        // The new range is the chosen one.
        let chosen: Vec<(f64, f64)> = e
            .selected
            .iter()
            .map(|&i| (e.edl.segments()[i].start, e.edl.segments()[i].end))
            .collect();
        assert_eq!(chosen, vec![(40.0, 50.0)]);
        // O before I swaps the ends.
        e.mark_range_start(58.0);
        e.keep_range_to(52.0);
        assert_eq!(e.edl.kept_ranges().len(), 3);
        assert_eq!(e.edl.kept_ranges()[2], (52.0, 58.0));
        // One undo step takes the last range away and nothing else.
        assert!(e.edl.undo());
        assert_eq!(e.edl.kept_ranges(), vec![(10.0, 20.0), (40.0, 50.0)]);
    }

    #[test]
    fn o_alone_keeps_from_the_start() {
        let mut e = editor();
        e.keep_range_to(25.0);
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 25.0)]);
        // The same spot twice changes nothing.
        let steps = e.edl.can_undo();
        e.keep_range_to(25.0);
        assert_eq!(e.edl.kept_ranges(), vec![(0.0, 25.0)]);
        assert!(steps);
    }

    #[test]
    fn a_range_dragged_either_way_is_the_same_range() {
        // Right to left gives the smaller time first: Play starts at the start.
        assert_eq!(ordered_range(30.0, 12.0, 60.0), (12.0, 30.0));
        assert_eq!(ordered_range(12.0, 30.0, 60.0), (12.0, 30.0));
        // The pointer may leave the strip at either end.
        assert_eq!(ordered_range(70.0, -5.0, 60.0), (0.0, 60.0));
        let mut left_to_right = editor();
        left_to_right.set_range(12.0, 30.0);
        let mut right_to_left = editor();
        right_to_left.set_range(30.0, 12.0);
        assert_eq!(left_to_right.range, Some((12.0, 30.0)));
        assert_eq!(right_to_left.range, left_to_right.range);
        // Too short to see is no range, from either side.
        right_to_left.set_range(20.0, 20.0);
        assert_eq!(right_to_left.range, None);
    }

    #[test]
    fn a_range_that_plays_pauses_and_plays_on_from_its_button() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        assert_eq!(
            e.range_released(5.0, true),
            (Some(10.0), None),
            "a new range: its start"
        );
        // Paused at its start: it plays from there, no seek.
        assert_eq!(e.range_play_press(10.0, true), (None, Some(true)));
        assert!(e.range_playing(false));
        // Pressed while it plays: it pauses where it is and stays the range's.
        assert_eq!(e.range_play_press(13.0, false), (None, Some(false)));
        assert!(e.range_play.is_some_and(|rp| rp.held) && !e.range_playing(true));
        // Pressed again: on from where it is.
        assert_eq!(e.range_play_press(13.0, true), (None, Some(true)));
        assert!(e.range_playing(false));
        // At the end (the range ended): from its start again.
        e.range_play = None;
        assert_eq!(e.range_play_press(20.0, true), (Some(10.0), Some(true)));
    }

    #[test]
    fn the_end_edge_of_a_playing_range_moves_where_it_stops_and_never_jumps_back() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.range_released(10.0, true);
        e.range_play_press(10.0, true);
        // Playing at 15 s, the end is dragged out to 25 s: no seek, it plays on to 25.
        e.set_range_edge(2, 25.0);
        assert_eq!(e.range, Some((10.0, 25.0)));
        assert_eq!(e.range_play.map(|rp| rp.range), Some((10.0, 25.0)));
        assert_eq!(e.range_released(15.0, false), (None, None));
        assert!(e.range_playing(false));
        // Paused at the old end (the range ended there), the end dragged further: Play goes on
        // from where the playhead is.
        e.range_play = None;
        e.set_range_edge(2, 30.0);
        assert_eq!(e.range_released(25.0, true), (None, None));
        assert_eq!(e.range_play_press(25.0, true), (None, Some(true)));
        // Held (paused by its button), the end moved: still no seek.
        e.range_play_press(27.0, false);
        e.set_range_edge(2, 35.0);
        assert_eq!(e.range_released(27.0, true), (None, None));
        assert!(
            e.range_play
                .is_some_and(|rp| rp.held && rp.range == (10.0, 35.0))
        );
    }

    #[test]
    fn the_start_edge_of_a_range_starts_a_playing_range_again_and_otherwise_only_moves() {
        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.range_released(10.0, true);
        // Playing: let go of the start edge at 12 s, it plays again from there.
        e.range_play_press(10.0, true);
        e.set_range_edge(1, 12.0);
        assert_eq!(e.range_released(15.0, false), (Some(12.0), Some(true)));
        assert!(e.range_playing(false));
        // Held: the start moves, nothing plays; the playhead inside stays.
        e.range_play_press(15.0, false);
        e.set_range_edge(1, 11.0);
        assert_eq!(e.range_released(15.0, true), (None, None));
        // ... and goes to the new start when it is left outside.
        e.set_range_edge(1, 16.0);
        assert_eq!(e.range_released(15.0, true), (Some(16.0), None));
        // Not playing at all: the same.
        e.range_play = None;
        e.set_range_edge(1, 14.0);
        assert_eq!(e.range_released(15.0, true), (None, None));
        // A new range dragged: its start, and the range that played is over.
        e.range_play_press(15.0, true);
        e.set_range(30.0, 40.0);
        assert_eq!(e.range_released(15.0, false), (Some(30.0), None));
        assert!(e.range_play.is_none());
    }

    #[test]
    fn the_edges_of_a_range_move_but_keep_it_at_least_a_fifth_of_a_second() {
        let r = (10.0, 20.0);
        assert_eq!(moved_edge(r, 1, 12.5, 60.0, MIN_RANGE), (12.5, 20.0));
        assert_eq!(moved_edge(r, 2, 15.0, 60.0, MIN_RANGE), (10.0, 15.0));
        // Pulled across or onto the other edge: it stops short of it.
        assert_eq!(moved_edge(r, 1, 25.0, 60.0, MIN_RANGE), (19.8, 20.0));
        assert_eq!(moved_edge(r, 2, 3.0, 60.0, MIN_RANGE), (10.0, 10.2));
        // And out of the timeline.
        assert_eq!(moved_edge(r, 1, -4.0, 60.0, MIN_RANGE), (0.0, 20.0));
        assert_eq!(moved_edge(r, 2, 99.0, 60.0, MIN_RANGE), (10.0, 60.0));
        // A video shorter than the minimum still has a range.
        assert_eq!(moved_edge((0.0, 0.1), 2, 0.0, 0.1, MIN_RANGE), (0.0, 0.1));

        let mut e = editor();
        e.set_range(10.0, 20.0);
        e.set_range_edge(1, 14.0);
        assert_eq!(e.range, Some((14.0, 20.0)));
        e.set_range_edge(2, 14.05);
        assert_eq!(e.range, Some((14.0, 14.2)));
        // Without a range there is nothing to drag.
        let mut none = editor();
        none.set_range_edge(1, 3.0);
        assert_eq!(none.range, None);
        // An edge is exactly where it was dragged (no keyframe pulls it).
        let mut k = editor();
        k.set_range(10.0, 20.0);
        k.set_range_edge(2, 19.95);
        assert_eq!(k.range, Some((10.0, 19.95)));
        k.set_range_edge(1, 10.05);
        assert_eq!(k.range, Some((10.05, 19.95)));
    }

    /// A plan of `precision` keeping `kept`: (asked for, where it lands).
    /// A kept part as asked for and where it lands.
    type Kept = ((f64, f64), (f64, f64));

    fn plan_of(precision: Precision, kept: &[Kept]) -> ExportPlan {
        ExportPlan {
            precision,
            kept: kept
                .iter()
                .map(|&(requested, effective)| vuna_videoedit::plan::KeptPlan {
                    requested,
                    effective,
                    out_start: 0.0,
                })
                .collect(),
            streams: Vec::new(),
            video_pieces: Vec::new(),
            audio_streams: Vec::new(),
            chapters: Vec::new(),
            duration: 1.0,
            estimated_bytes: 1,
            seek_to: None,
            warnings: Vec::new(),
            identity: false,
            audio_mix: None,
            masks: Vec::new(),
            overlays: Vec::new(),
        }
    }

    #[test]
    fn the_export_is_made_the_best_way_without_asking_and_cuts_stay_where_they_are() {
        let mut e = editor();
        // Nothing is known yet and nothing can be made again: a copy is all there is.
        assert_eq!(e.effective(), Precision::Fast);
        // A copy that lands where the cuts are (on keyframes, or only the sound changed): copy.
        e.plans[0] = Some(Ok(plan_of(Precision::Fast, &[((0.0, 20.0), (0.0, 20.0))])));
        e.plans_for = e.version;
        e.exact_ok = true;
        e.smart_ok = true;
        e.plans[1] = Some(Ok(plan_of(Precision::Smart, &[((0.0, 20.0), (0.0, 20.0))])));
        assert!(e.copy_is_exact());
        assert_eq!(e.effective(), Precision::Fast);
        // A cut a copy would move: only the moments around it are made again.
        e.plans[0] = Some(Ok(plan_of(Precision::Fast, &[((0.0, 20.0), (0.0, 21.5))])));
        e.plans_for = e.version;
        assert!(!e.copy_is_exact());
        assert_eq!(e.effective(), Precision::Smart);
        // A video that cannot be made again in pieces: made again whole, never moved cuts.
        e.smart_ok = false;
        assert_eq!(e.effective(), Precision::Exact);
        // Only an ffmpeg that cannot make the picture at all copies with the cuts moved.
        e.exact_ok = false;
        assert_eq!(e.effective(), Precision::Fast);
        // A mask needs making again even where the copy would be exact.
        e.exact_ok = true;
        e.smart_ok = true;
        e.plans[0] = Some(Ok(plan_of(Precision::Fast, &[((0.0, 20.0), (0.0, 20.0))])));
        e.plans_for = e.version;
        e.masks.add(2.0, 60.0, 720.0);
        assert!(!e.copy_is_exact());
        assert_eq!(e.effective(), Precision::Smart);
        // The advanced option: everything made again.
        e.reencode_all = true;
        assert_eq!(e.effective(), Precision::Exact);
    }

    #[test]
    fn the_sheet_says_in_plain_words_why_a_video_is_made_again_whole() {
        let info = |codec: &str| vuna_videoedit::StreamInfo {
            codec: codec.into(),
            ..Default::default()
        };
        assert_eq!(reencode_reason(&info("h264"), None), 0);
        assert_eq!(reencode_reason(&info("hevc"), Some("the video is hevc")), 1);
        let mut i = info("h264");
        i.field_order = Some("tt".into());
        assert_eq!(reencode_reason(&i, Some("interlaced")), 2);
        let mut i = info("h264");
        i.mirrored = true;
        assert_eq!(reencode_reason(&i, Some("mirrored")), 4);
        assert_eq!(
            reencode_reason(&info("h264"), Some("this ffmpeg has no libx264 encoder")),
            6
        );
        assert_eq!(reencode_reason(&info("h264"), Some("needs 8 bit 4:2:0")), 5);
    }

    #[test]
    fn using_and_skipping_set_the_chosen_parts_instead_of_toggling() {
        let mut e = editor();
        e.edl.split(20.0);
        e.edl.split(40.0);
        assert!(e.edl.set_kept_many(&[1], false));
        // Setting a part that is already skipped changes nothing, so the editor can offer both
        // sides of the switch.
        assert!(e.edl.set_kept_many(&[1], true));
        assert!(e.edl.segments()[1].kept);
        assert!(e.edl.set_kept_many(&[0, 2], false));
        assert_eq!(e.edl.kept_ranges(), vec![(20.0, 40.0)]);
    }

    #[test]
    fn steps_are_round() {
        assert_eq!(nice_step(0.05), 0.1);
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(11.0), 15.0);
        assert_eq!(nice_step(5000.0), 7200.0);
        assert_eq!(nice_step(9000.0), 9000.0);
    }

    /// What the Undo key does (without the window).
    fn undo_once(e: &mut Editor) {
        e.undo_step();
    }

    #[test]
    fn undo_takes_back_masks_sound_and_cuts_in_the_order_they_came() {
        use vuna_videoedit::{AudioClip, ClipKind};
        let mut e = editor();
        e.masks.add(2.0, 60.0, 1080.0);
        assert!(e.edl.edit_audio(|a| {
            a.add(AudioClip::new("t.wav", 1.0, 5.0, ClipKind::Recording));
            true
        }));
        e.changed();
        assert!(e.edl.split(10.0).is_some());
        e.changed();
        undo_once(&mut e);
        assert_eq!(e.edl.segments().len(), 1, "the cut first");
        assert_eq!(e.edl.audio().clips.len(), 1);
        undo_once(&mut e);
        assert!(e.edl.audio().clips.is_empty(), "then the take");
        assert_eq!(e.masks.list().len(), 1);
        undo_once(&mut e);
        assert!(e.masks.is_empty(), "then the mask");
    }

    #[test]
    fn an_edit_is_remembered_next_to_the_video_and_found_again() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        assert!(sidecar::read(&video).unwrap().is_none());

        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        // Written a moment later, or when the editor goes away.
        assert!(sidecar::read(&video).unwrap().is_none());
        drop(e);
        let sc = sidecar::read(&video).unwrap().expect("saved on close");
        assert_eq!(sc.state, EditState::Editing);
        assert_eq!(sc.edit_list().unwrap().kept_ranges(), vec![(0.0, 20.0)]);
        assert_eq!(std::fs::read(&video).unwrap(), b"video");

        // The next editor starts from it; an export marks it finished; the next change
        // makes it work in progress again.
        let (mut again, _) = remembering(dir.path());
        again.edl = sc.edit_list().unwrap();
        again.loaded = Some(sc);
        again.remember_export(Path::new("/out/clip cut.mp4"));
        let done = sidecar::read(&video).unwrap().unwrap();
        assert_eq!(done.state, EditState::Exported);
        assert_eq!(done.exported.as_deref(), Some("/out/clip cut.mp4"));
        again.edl.split(30.0);
        again.changed();
        assert_eq!(again.state, EditState::Editing);
        drop(again);
        assert_eq!(
            sidecar::read(&video).unwrap().unwrap().state,
            EditState::Editing
        );
    }

    #[test]
    fn an_edit_that_is_back_to_nothing_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.edl.split(20.0);
        e.changed();
        e.store.unwrap().flush();
        assert!(sidecar::read(&video).unwrap().is_some());
        assert!(e.edl.undo());
        e.changed();
        drop(e);
        assert!(sidecar::read(&video).unwrap().is_none());
    }

    #[test]
    fn an_edit_changed_while_it_exports_stays_one_being_worked_on() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.edl.split(20.0);
        e.edl.set_kept(1, false);
        e.changed();
        // Left alone while it runs: the export is the edit's.
        let (finish, _) = start_fake_export(&mut e);
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert_eq!(e.state, EditState::Exported);

        // Changed while it runs: the file made does not have the change, so the edit is not
        // marked exported (and closing it still asks).
        let (finish, _) = start_fake_export(&mut e);
        e.edl.split(40.0);
        e.changed();
        *finish.locked() = Some(Ok(result()));
        poll_until_over(&mut e);
        assert!(matches!(e.job, Job::Done(_)));
        assert_eq!(e.state, EditState::Editing);
        assert!(e.unsettled());
        drop(e);
        assert_eq!(
            sidecar::read(&video).unwrap().unwrap().state,
            EditState::Editing
        );
    }

    #[test]
    fn one_thing_is_chosen_at_a_time_so_delete_removes_what_was_chosen_last() {
        use vuna_videoedit::{AudioClip, ClipKind};
        let mut e = editor();
        let mut clip = 0;
        e.edl.edit_audio(|a| {
            clip = a.add(AudioClip::new("t.wav", 4.0, 10.0, ClipKind::Recording));
            true
        });
        // A mask is chosen, then a clip is clicked: the clip is what Delete removes.
        e.masks.add(2.0, 60.0, 1080.0);
        assert!(e.masks.selected().is_some());
        e.select_clip(Some(clip));
        assert_eq!(e.masks.selected(), None, "the mask is no longer chosen");
        assert_eq!(e.sound.selected, Some(clip));
        // Then a range is dragged: the range is what Delete removes.
        e.masks.add(30.0, 60.0, 1080.0);
        e.set_range(10.0, 20.0);
        assert_eq!(e.sound.selected, None);
        assert_eq!(e.masks.selected(), None);
        assert!(e.range.is_some());
        // A clip clicked takes the range away again.
        e.select_clip(Some(clip));
        assert_eq!(e.range, None);
    }

    #[test]
    fn starting_over_leaves_nothing_of_the_old_edit() {
        use vuna_videoedit::{AudioClip, ClipKind};
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        e.masks.add(2.0, 60.0, 1080.0);
        e.masks_changed();
        e.masks.applied = Some("@vunamasks:lavfi=graph=%1%x".into());
        let mut clip = 0;
        e.edl.edit_audio(|a| {
            clip = a.add(AudioClip::new("t.wav", 4.0, 10.0, ClipKind::Recording));
            true
        });
        e.changed();
        e.select_clip(Some(clip));
        e.sound.armed = Some(1);
        e.sound.volume = Some(sound::VolumeOf::Clip(clip));
        e.previewing = true;
        e.range = Some((1.0, 2.0));
        e.range_play = Some(RangePlay {
            range: (1.0, 2.0),
            held: false,
            since: Instant::now(),
            seen_playing: false,
            arrived: false,
        });
        e.tail.at = Some(61.0);

        e.start_over();
        assert!(
            e.masks.is_empty() && !e.masks.can_undo(),
            "no masks, no undo of them"
        );
        assert!(!e.edl.can_undo() && e.edl.audio().clips.is_empty());
        assert_eq!(e.sound.selected, None);
        assert_eq!(e.sound.armed, None);
        assert_eq!(e.sound.volume, None);
        assert!(!e.previewing && e.range.is_none() && e.range_play.is_none());
        assert_eq!(e.tail.at, None);
        assert!(!e.touched && !e.unsettled());
        // The filter still on the player is known, so the next sync takes it off.
        assert!(e.masks.applied.is_some());
        // Nothing waits to write the old edit back.
        e.store.unwrap().discard(&video).unwrap();
        drop(e);
        assert!(sidecar::read(&video).unwrap().is_none());
    }

    #[test]
    fn a_sidecar_that_cannot_be_used_is_set_aside_or_left_alone_never_written_over() {
        let mut edl = EditList::new(60.0);
        edl.split(20.0);
        let good = Sidecar::new(&edl, EditState::Editing);
        assert!(matches!(adopt_sidecar(Ok(None)), Adopt::Use(None)));
        assert!(matches!(
            adopt_sidecar(Ok(Some(good.clone()))),
            Adopt::Use(Some(_))
        ));
        // Cuts that are no edit list.
        let mut broken = good;
        broken.segments.clear();
        assert!(matches!(
            adopt_sidecar(Ok(Some(broken))),
            Adopt::SetAside(_)
        ));
        // Damaged: set aside. From a newer vuna, or unreadable now: the editor does not open.
        let invalid = serde_json::from_str::<Sidecar>("{").unwrap_err();
        assert!(matches!(
            adopt_sidecar(Err(sidecar::ReadError::Invalid(invalid))),
            Adopt::SetAside(_)
        ));
        assert!(matches!(
            adopt_sidecar(Err(sidecar::ReadError::TooNew { version: 99 })),
            Adopt::Refuse(_)
        ));
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(matches!(
            adopt_sidecar(Err(sidecar::ReadError::Unreadable(denied))),
            Adopt::Refuse(_)
        ));
    }

    #[test]
    fn an_edit_of_a_video_of_another_length_is_set_aside_once_the_index_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        let mut edl = EditList::new(90.0);
        edl.split(20.0);
        let sc = Sidecar::new(&edl, EditState::Editing);
        sidecar::write(&video, &sc).unwrap();
        e.edl = sc.edit_list().unwrap();
        e.loaded = Some(sc);
        *e.load.locked() = Load::Ready(Arc::new(MediaIndex {
            duration_secs: 60.0,
            ..MediaIndex::default()
        }));
        e.pick_up_index();
        assert!(e.set_aside.is_some(), "said");
        assert!(
            sidecar::read(&video).unwrap().is_none(),
            "not under its name"
        );
        let kept = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().contains(".bad-"));
        assert!(kept, "kept aside");
        assert_eq!(e.edl.duration(), 60.0);
        assert!(!e.edl.has_work());
        // Within a second: the same video.
        std::fs::create_dir_all(dir.path().join("b")).unwrap();
        let (mut f, _) = remembering(&dir.path().join("b"));
        let sc = Sidecar::new(&EditList::new(60.4), EditState::Editing);
        f.loaded = Some(sc);
        *f.load.locked() = Load::Ready(Arc::new(MediaIndex {
            duration_secs: 60.0,
            ..MediaIndex::default()
        }));
        f.pick_up_index();
        assert!(f.set_aside.is_none() && f.loaded.is_some());
    }

    #[test]
    fn an_edit_back_to_nothing_keeps_what_a_newer_vuna_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let (mut e, video) = remembering(dir.path());
        let mut sc = Sidecar::new(&e.edl, EditState::Editing);
        sc.extra
            .insert("chapters".into(), serde_json::json!([{"at": 3.0}]));
        sidecar::write(&video, &sc).unwrap();
        e.loaded = Some(sc);
        e.edl.split(20.0);
        e.changed();
        assert!(e.edl.undo());
        e.changed();
        drop(e);
        let kept = sidecar::read(&video).unwrap().expect("not deleted");
        assert!(kept.extra.contains_key("chapters"));
        assert_eq!(kept.edit_list().unwrap().segments().len(), 1);
    }

    #[test]
    fn the_video_editing_page_has_japanese_for_every_sentence() {
        let page = include_str!("../../ui/videoedits.slint");
        let po = include_str!("../../../../locales/ja/LC_MESSAGES/vuna-app.po");
        for msgid in page
            .split("@tr(\"")
            .skip(1)
            .filter_map(|s| s.split('"').next())
        {
            assert!(
                po.contains(&format!("msgid \"{msgid}\"\nmsgstr \"")),
                "no translation for {msgid}"
            );
        }
    }
}
