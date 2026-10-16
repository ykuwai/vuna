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

/// Connects callback `$reg` of `$st` to the window's `App` (borrowed as `$a` while it runs).
macro_rules! on {
    ($app:expr, $st:ident . $reg:ident, |$a:ident $(, $arg:pat_param)*| $body:expr) => {{
        let app = $app.clone();
        $st.$reg(move |$($arg),*| {
            let mut guard = app.borrow_mut();
            let $a = &mut *guard;
            $body
        })
    }};
}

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

/// The packet index, the waveform, the ffmpeg in use.
mod index;
/// The export, its sheet and the question before closing what exports.
mod job;
/// The keys and tool buttons.
mod keys;
/// What masks and videos over the picture share in the window.
mod lanes;
/// Mosaic, blur or colour over parts of the picture.
mod masks;
/// Videos placed over the picture.
mod overlays;
/// One floating panel at a time.
mod popovers;
/// Removing the preview's mix files, also those the player still holds or a crash left.
mod preview_files;
/// The dragged range.
mod range;
/// A renamed video takes its edit along.
mod renamed;
/// `video-edit.json`.
mod settings;
/// The view of the strip: zoom, scroll, frames, waveform.
mod view;
use index::*;
pub(super) use job::clean_leftovers;
use job::*;
use keys::*;
use range::*;
use view::*;
#[cfg(test)]
mod testing;

/// How many earlier edit lists a window keeps, so closing and reopening the editor (or coming
/// back to a video) finds the cuts again.
const KEPT_LISTS: usize = 8;
/// How long a preview's skip waits for its seek before trying again.
const SKIP_RETRY: Duration = Duration::from_millis(400);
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
    pushed: Last<Pushed>,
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

/// What the window last got of something: pushing again only what changed is the one pattern
/// of every part of the editor (`forget` makes the next push go through).
pub(super) struct Last<K>(Option<K>);

impl<K> Default for Last<K> {
    fn default() -> Self {
        Last(None)
    }
}

impl<K: PartialEq> Last<K> {
    /// Whether `now` differs from what the window has; it has it from now on.
    pub(super) fn changed(&mut self, now: K) -> bool {
        let changed = self.0.as_ref() != Some(&now);
        self.0 = Some(now);
        changed
    }

    pub(super) fn forget(&mut self) {
        self.0 = None;
    }
}

/// What the window shows of the editor, compared between syncs.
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
    job: i32,
    sound: u64,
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
        e.sound.take_replace = settings::Settings::load().take_replace();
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
            pushed: Last::default(),
            set_aside: None,
            out_name: None,
            sound: sound::Sound::new(),
            masks: masks::Masks::default(),
            overlays: overlays::Overlays::default(),
            tail: tail::Tail::default(),
        }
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

    /// Follows the preview of the result on every sync: the seek over a removed part, and
    /// `true` to pause at the end. It ends when the player is paused by something else.
    fn preview_tick(&mut self, position: f64, paused: bool) -> (Option<f64>, bool) {
        if !self.previewing {
            return (None, false);
        }
        let (since, seen_playing) = self.preview_since.unwrap_or((Instant::now(), true));
        if !paused && !seen_playing {
            self.preview_since = Some((since, true));
        }
        if paused {
            // Paused by the user once playing (or never started): the preview is over.
            // Waiting for its sound to be made is not a pause.
            if !self.preview_waiting() && (seen_playing || since.elapsed() > Duration::from_secs(2))
            {
                self.previewing = false;
            }
        } else if let Some(target) = self.edl.skip_target(position) {
            if target >= self.edl.timeline_end() - self.frame {
                self.previewing = false;
                return (None, true);
            }
            let fresh = self
                .preview_seek
                .is_none_or(|(t, at)| (t - target).abs() > 1e-3 || at.elapsed() > SKIP_RETRY);
            if fresh {
                self.preview_seek = Some((target, Instant::now()));
                return (Some(target), false);
            }
        } else if let Some(last) = self.edl.kept_ranges_with_tail().last()
            && position >= last.1 - self.frame * 0.5
        {
            self.previewing = false;
            return (None, true);
        }
        (None, false)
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
                    self.changed();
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
                    self.changed();
                }
                done
            }
        }
    }

    /// After the edit list changed (also by Undo and Redo): remembered, the plans and the window
    /// made again, a choice that is gone let go.
    fn changed(&mut self) {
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
}

/// What the editor says in the window's note line (the words are `Strings`').
pub(super) enum Note {
    /// An export runs for another video: no other editor opens meanwhile.
    ExportBusyOpen,
    /// The same, for an edit of the Video editing page.
    ExportBusyEdit,
    /// Another window has this video's editor open.
    OpenElsewhere,
    /// A video opened from the page did not start playing in time for its editor.
    WaitGaveUp,
    ExportDone,
    ExportFailed,
    /// A saved edit that cannot be read (why).
    Unreadable(String),
    /// A saved edit that could not be used was kept under this name.
    SetAside(String),
    /// The player refused the masks' filter: the preview shows none.
    MasksNotShown,
    Archived,
    Unarchived,
}

impl App {
    /// Says `note` in the window (a problem as an error).
    pub(super) fn say(&mut self, note: Note) {
        let ui = self.ui();
        let s = ui.global::<crate::Strings>();
        let (text, error) = match note {
            Note::ExportBusyOpen => (s.get_export_busy_open(), false),
            Note::ExportBusyEdit => (s.get_export_busy_edit(), false),
            Note::OpenElsewhere => (s.get_edit_open_elsewhere(), false),
            Note::WaitGaveUp => (s.get_edit_wait_gave_up(), false),
            Note::ExportDone => (s.get_export_done(), false),
            Note::ExportFailed => (s.get_export_failed(), true),
            Note::Unreadable(why) => (s.invoke_edit_unreadable(why.into()), true),
            Note::SetAside(name) => (s.invoke_edit_set_aside(name.into()), true),
            Note::MasksNotShown => (s.get_masks_not_shown(), true),
            Note::Archived => (s.get_edit_archived(), false),
            Note::Unarchived => (s.get_edit_unarchived(), false),
        };
        if error {
            self.note_error(text);
        } else {
            self.note(text);
        }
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
            self.say(Note::ExportBusyOpen);
            return;
        }
        // One editor per video: two windows would write over each other's edit.
        if self.edited_elsewhere(&path) {
            self.say(Note::OpenElsewhere);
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
                self.say(Note::Unreadable(why));
                return;
            }
            Adopt::SetAside(why) => {
                tracing::warn!("edit of {} set aside: {why}", path.display());
                match sidecar::quarantine(&path) {
                    Ok(kept) => {
                        let name = kept
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        self.say(Note::SetAside(name));
                    }
                    Err(e) => {
                        // Not set aside: not opened either, so nothing writes over it.
                        tracing::warn!("edit of {} not set aside: {e}", path.display());
                        self.say(Note::Unreadable(why));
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
                match &e.job {
                    Job::Done(_) => self.say(Note::ExportDone),
                    Job::Failed(_) => self.say(Note::ExportFailed),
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
            self.say(Note::SetAside(name));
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
        let (mut seek, mut pause) = e.preview_tick(position, paused);
        // Playing only the dragged range: it pauses at the range's end.
        if e.range_play_tick(position, paused) {
            pause = true;
            seek = seek.or(e.range.map(|r| r.1));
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
        job: e.job.state(),
        sound: sound::generation(e),
    };
    // The toggle's side follows the playhead while no part is chosen, so it is set on every sync.
    st.set_selected_kept(targets_kept(&e.edl, &e.selected, position));
    let same = !e.pushed.changed(now) && !force;
    // Frames arrive on their own: the strip's are looked at on every sync while the editor
    // shows (cheap, `ChapterThumbs` keeps the images it made).
    push_frames(e, ui);
    push_wave(e, ui);
    sound::push(e, ui, !same);
    if same {
        return;
    }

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
    let planned = e
        .plan(e.effective())
        .map_or(e.edl.kept_duration(), |p| p.duration);
    st.set_result_length(Clock(planned).to_string().into());
    st.set_cut_points(cut_points_text(&e.edl.cut_points()).into());
    st.set_full_length(Clock(total).to_string().into());

    push_sheet(e, &st, detail);
}

/// Connects the editor's callbacks of a window.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoEditState>();
    on!(app, ui.on_toggle_edit, |a| a.video_edit_toggle());
    on!(app, st.on_close, |a| a.video_edit_close());
    on!(app, st.on_split, |a| a.video_edit_key(EditKey::Split));
    on!(app, st.on_toggle_selected, |a| a
        .video_edit_key(EditKey::Remove));
    on!(app, st.on_prev_frame, |a| a
        .video_edit_key(EditKey::FramePrev));
    on!(app, st.on_next_frame, |a| a
        .video_edit_key(EditKey::FrameNext));
    on!(app, st.on_undo, |a| a.video_edit_key(EditKey::Undo));
    on!(app, st.on_redo, |a| a.video_edit_key(EditKey::Redo));
    on!(app, st.on_preview, |a| a.video_edit_key(EditKey::Preview));
    on!(app, st.on_open_sheet, |a| a.video_edit_sheet(true));
    on!(app, st.on_close_sheet, |a| a.video_edit_sheet(false));
    on!(app, st.on_export, |a| a.video_edit_export());
    on!(app, st.on_cancel, |a| a.video_edit_cancel());
    on!(app, st.on_stop_confirm_yes, |a| a.video_edit_confirm_yes());
    on!(app, st.on_stop_confirm_no, |a| a.video_edit_confirm_no());
    on!(app, st.on_browse_ffmpeg, |a| a.video_edit_browse_tool());
    on!(app, st.on_reveal, |a| {
        if let Some(p) = a.video_edit_result() {
            a.reveal(&p);
        }
    });
    on!(app, st.on_open_result, |a| {
        if let Some(p) = a.video_edit_result() {
            a.open_in_new_tab(&p);
        }
    });
    sound::wire(ui, app);
    tracks::wire(ui, app);
    masks::wire(ui, app);
    overlays::wire(ui, app);
    tail::wire(ui, app);
    page::wire(ui, app);
    close_ask::wire(ui, app);
    on!(app, st.on_zoom, |a, factor, anchor| {
        a.video_edit_zoom(f64::from(factor), f64::from(anchor))
    });
    on!(app, st.on_zoom_to, |a, level| a
        .video_edit_zoom_to(f64::from(level)));
    on!(app, st.on_scroll, |a, fraction| a
        .video_edit_scroll(f64::from(fraction)));
    on!(app, st.on_pick, |a, t, mode| a
        .video_edit_pick(f64::from(t), mode));
    on!(app, st.on_range, |a, from, to| {
        a.video_edit_range(f64::from(from), f64::from(to))
    });
    on!(app, st.on_range_edge, |a, edge, t| a
        .video_edit_range_edge(edge, f64::from(t)));
    on!(app, st.on_range_done, |a| a.video_edit_range_done());
    on!(app, st.on_play_range, |a| a.video_edit_play_range());
    on!(app, st.on_view_to, |a, t| a
        .video_edit_view_to(f64::from(t)));
    on!(app, st.on_scrub, |a, t| a.video_edit_scrub(f64::from(t)));
    on!(app, st.on_strip_resized, |a, w, h| a
        .video_edit_strip(f64::from(w), f64::from(h)));
    // The band's layout, remembered (0: the default again).
    st.on_split_saved(|px| settings::Settings::change(|s| s.set_strip_split(f64::from(px))));
    st.on_head_saved(|px| settings::Settings::change(|s| s.set_head_w(f64::from(px))));
    on!(app, st.on_set_reencode_all, |a, on| a
        .video_edit_reencode_all(on));
    on!(app, st.on_set_strip_location, |a, on| a
        .video_edit_strip_location(on));
    on!(app, st.on_set_ffmpeg_path, |a, text| {
        a.video_edit_set_tool_path(text.as_str())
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
    use super::testing::{editor, remembering};
    use super::*;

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
        let _ = e.range_play_press(1.5, true);
        assert!(e.range_play.is_some());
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
}
