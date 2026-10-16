//! The editor's sound: the clips under the picture (recorded takes and dropped files), the
//! original sound's mute, recording a take over the dragged range, and hearing the edited sound
//! when the result plays.
//!
//! The clips live in the edit list's [`vuna_videoedit::AudioTimeline`], so they share its undo
//! history and are remembered in the sidecar with the cuts. A drag on a clip takes one undo step
//! when it starts and changes the timeline without steps while it moves.
//!
//! Playing the result with the edited sound: mpv cannot mix files live in a way that follows the
//! editor's seeks, so the uncut mix is rendered to a WAV file by ffmpeg on a worker (in the
//! app's cache folder, again whenever the sound changes), and mpv plays it as an external audio
//! track (`audio-add ... select`) for as long as the preview runs; the video's own track comes
//! back after.

use super::mictest::{self, MicTest};
use super::record::{self, Ended, PlayerStep, Recording};
use super::{Editor, find_tools, settings_file};
use crate::app::App;
use crate::sync::MutexExt;
use crate::{AppWindow, ClipSpan, EditClip, MicDevice, VideoSoundState};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{PlayerCommand, SeekTarget, TrackKind};
use vuna_record::{DeviceChoice, InputDevice, MeterDisplay, RecordError};
use vuna_videoedit::{
    AudioClip, AudioTimeline, CancelFlag, ClipKind, ClipMode, MAX_PERCENT, Peaks, percent_to_db,
};

/// The pre-roll when none is set, seconds.
const DEFAULT_PRE_ROLL: f64 = 2.0;
/// How often the window looks at a running take (the meter, the cue, the end).
const RECORD_TICK: Duration = Duration::from_millis(30);

/// What the line under the strip says (`VideoSoundState.message`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Message {
    None = 0,
    NoMicrophone = 1,
    PermissionDenied = 2,
    Busy = 3,
    Disconnected = 4,
    SavedMicMissing = 5,
    Silent = 6,
    Failed = 7,
    NoSound = 8,
    /// A file meant to go over the picture has none.
    NoPicture = 10,
    /// The edited sound could not be made: the result plays with the video's own sound.
    MixFailed = 11,
    /// A clip's file is not where the edit says (the detail is its name).
    ClipMissing = 12,
    /// The take was kept, but writing stopped early (the detail is why).
    TakeShort = 13,
    /// The take was kept, with silence where the microphone delivered nothing (the detail is
    /// how many seconds).
    TakeGaps = 14,
    /// The take could not be saved under its name: it is kept under another (the detail).
    TakeKept = 15,
}

fn message_for(e: &RecordError) -> Message {
    match e {
        // The file could not be published: the error names where it is kept.
        RecordError::Io { context, .. } if context.starts_with("the recording is kept as") => {
            Message::TakeKept
        }
        RecordError::NoInputDevice => Message::NoMicrophone,
        RecordError::PermissionDenied => Message::PermissionDenied,
        RecordError::DeviceBusy => Message::Busy,
        RecordError::DeviceUnavailable => Message::Disconnected,
        RecordError::DeviceNotFound(_) => Message::SavedMicMissing,
        _ => Message::Failed,
    }
}

/// The editor's settings beyond the ffmpeg path, in the same file.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct SoundSettings {
    pub mic: DeviceChoice,
    pub pre_roll: f64,
    pub hear_video: bool,
    /// A take replaces the original sound where it is (else it is layered on top).
    pub take_replace: bool,
    /// The user's "Audio delay for recording", milliseconds added to the player's delay.
    pub delay_ms: f64,
    /// The take is the loudest input channel (else the mean of all of them).
    pub loudest: bool,
}

impl Default for SoundSettings {
    fn default() -> SoundSettings {
        SoundSettings {
            mic: DeviceChoice::Default,
            pre_roll: DEFAULT_PRE_ROLL,
            hear_video: true,
            take_replace: true,
            delay_ms: 0.0,
            loudest: false,
        }
    }
}

/// The settings file as JSON (an empty object when there is none).
pub(super) fn read_settings() -> serde_json::Map<String, serde_json::Value> {
    settings_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Changes one key of the settings file, keeping the others.
pub(super) fn write_setting(key: &str, value: serde_json::Value) {
    let Some(file) = settings_file() else { return };
    let mut all = read_settings();
    if value.is_null() {
        all.remove(key);
    } else {
        all.insert(key.to_string(), value);
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::Value::Object(all).to_string();
    if let Err(e) = vuna_edit::replace_file_atomic(&file, text.as_bytes()) {
        tracing::warn!("video editor settings not saved: {e}");
    }
}

pub(super) fn settings_from(all: &serde_json::Map<String, serde_json::Value>) -> SoundSettings {
    let mut s = SoundSettings::default();
    if let Some(m) = all.get("mic").and_then(|m| m.as_object()) {
        let text = |k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let (id, name) = (text("id"), text("name"));
        if !id.is_empty() || !name.is_empty() {
            s.mic = DeviceChoice::Saved { id, name };
        }
    }
    if let Some(p) = all.get("pre_roll").and_then(|v| v.as_f64())
        && p.is_finite()
    {
        s.pre_roll = p.clamp(0.0, 10.0);
    }
    if let Some(h) = all.get("hear_video").and_then(|v| v.as_bool()) {
        s.hear_video = h;
    }
    if let Some(r) = all.get("take_replace").and_then(|v| v.as_bool()) {
        s.take_replace = r;
    }
    s.loudest = all.get("input_channel").and_then(|v| v.as_str()) == Some("loudest");
    if let Some(d) = all.get("audio_delay_ms").and_then(|v| v.as_f64())
        && d.is_finite()
    {
        s.delay_ms = d
            .round()
            .clamp(record::DELAY_OFFSET_RANGE.0, record::DELAY_OFFSET_RANGE.1);
    }
    s
}

pub(super) fn settings() -> SoundSettings {
    settings_from(&read_settings())
}

/// A clip file's peaks, read once per file.
enum PeakLoad {
    Loading,
    Ready(Arc<Peaks>),
    None,
}

/// What `Editor::preview_sound` found to do about the player's sound.
#[derive(Debug, PartialEq)]
pub(super) enum PreviewSound {
    Idle,
    /// Play this mix as the sound.
    Attach(PathBuf),
    /// A newer mix replaces the one playing.
    Swap(PathBuf),
    /// The preview is over: the video's own track (this id) comes back, and the mix file that
    /// was attached.
    Detach(Option<i64>, PathBuf),
}

/// What a render left: its file, or why there is none (ffmpeg's last words).
type Rendered = Arc<Mutex<Option<Result<PathBuf, String>>>>;
/// A render in progress: its timeline, its stop flag, and where its file lands.
type Rendering = (AudioTimeline, CancelFlag, Rendered);
/// Dropped files whose length is being read: (file, where, its length or none).
type Imports = Arc<Mutex<Vec<(PathBuf, f64, Option<f64>)>>>;

/// The rendered mix for hearing the result.
#[derive(Default)]
struct Preview {
    /// The newest file and the timeline it was made from.
    ready: Option<(AudioTimeline, PathBuf)>,
    /// A render in progress: its timeline, its stop flag, and where its file lands.
    rendering: Option<Rendering>,
    /// The mix plays in the player now: the video's own track to select again after, and the
    /// file that was attached.
    attached: Option<(Option<i64>, PathBuf)>,
    /// The preview waits for its sound before it plays.
    waiting: bool,
    /// The timeline whose render failed: it is not made again (that would start ffmpeg on
    /// every sync), and the preview plays the video's own sound, until the sound changes.
    failed: Option<AudioTimeline>,
}

/// A press on a clip, while its drag lasts.
#[derive(Clone)]
struct Drag {
    id: u64,
    /// Tracks made by dragging the clip below the last one (removed again if left empty).
    made: Vec<u64>,
    /// 0 the whole clip, 1 its start edge, 2 its end edge.
    edge: i32,
    /// Where the pointer was pressed, timeline seconds.
    from: f64,
    /// The clip then: `at`, the start edge, the end edge.
    at: f64,
    start: f64,
    end: f64,
    /// An undo step was taken (on the first move).
    moved: bool,
}

/// A press on the volume slider, while it lasts: the first change takes the undo step.
#[derive(Clone, Copy, Default)]
pub(super) struct VolumeDrag {
    moved: bool,
}

/// Whose volume the popover shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VolumeOf {
    Original,
    Clip(u64),
    Track(u64),
}

/// The sound of one editor.
#[derive(Default)]
pub(super) struct Sound {
    pub selected: Option<u64>,
    drag: Option<Drag>,
    /// Whose volume the popover shows.
    pub volume: Option<VolumeOf>,
    /// The track the next take goes to (`None`: the first free one, or a new one).
    pub armed: Option<u64>,
    /// The microphone test before a take.
    pub mic: MicTest,
    /// The meter of a running take.
    rec_meter: MeterDisplay,
    pub(super) volume_drag: Option<VolumeDrag>,
    peaks: HashMap<PathBuf, Arc<Mutex<PeakLoad>>>,
    /// Dropped files whose length is being read: (file, where, its length or none).
    imports: Imports,
    importing: usize,
    preview: Preview,
    pub record: Option<Recording>,
    /// The next take replaces the original (the switch beside the microphone), else it is
    /// layered on top.
    pub take_replace: bool,
    pub message: Option<(Message, String)>,
    /// Bumped whenever something this shows changes.
    pub stamp: u64,
    /// Stops the readers of this editor when it goes.
    cancel: CancelFlag,
    /// Wakes the window while a take runs (UI thread only; none in tests).
    ticker: Option<slint::Timer>,
    /// Outlines of the clips' waveforms: (file, in, out) to (path commands, buckets).
    outlines: HashMap<(PathBuf, u64, u64), Vec<f32>>,
    /// Microphones listed for the settings, filled by a worker.
    mics: Arc<Mutex<Option<Vec<InputDevice>>>>,
    /// The clip files that are not there, and the edit version they were looked for at.
    missing: Vec<PathBuf>,
    missing_for: Option<u64>,
    /// Takes a vuna that stopped while recording left, mended when the editor opened, waiting
    /// for "Add" (as clips at the playhead).
    pub recovered: Vec<vuna_videoedit::sidecar::RecoveredTake>,
    /// Their lengths, as the line under the strip says them (empty when none wait).
    recovered_text: String,
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some((_, c, _)) = &self.preview.rendering {
            c.cancel();
        }
        if let Some((_, p)) = self.preview.ready.take() {
            super::preview_files::remove(p);
        }
        if let Some((_, p)) = self.preview.attached.take() {
            super::preview_files::remove(p);
        }
        // A take still running here was not settled (the edit is being thrown away): it is
        // cancelled with its file, never published.
        if let Some(mut r) = self.record.take() {
            let _ = r.cancel();
        }
        self.mic.stop();
    }
}

impl Sound {
    /// The editor is left (another tab in front, closed): the microphone test ends, and the
    /// window stops looking at the sound often unless a take still runs.
    pub fn leave(&mut self) {
        self.mic.stop();
        if self.record.is_none() {
            self.ticker = None;
        }
    }

    pub fn new() -> Sound {
        let mut s = Sound::default();
        s.take_replace = true;
        s
    }

    pub fn recording(&self) -> bool {
        self.record.is_some()
    }

    /// The edit was thrown away: nothing stays chosen, armed or dragged, no popover is open and
    /// nothing is said about the old edit.
    pub fn forget_edit(&mut self) {
        self.selected = None;
        self.volume = None;
        self.volume_drag = None;
        self.drag = None;
        self.armed = None;
        self.message = None;
        self.preview.failed = None;
        self.missing_for = None;
        // Recovered takes are deleted with the edit's other takes.
        self.recovered.clear();
        self.recovered_text.clear();
        self.stamp += 1;
    }

    pub(super) fn say(&mut self, m: Message, detail: String) {
        self.message = (m != Message::None).then_some((m, detail));
        self.stamp += 1;
    }
}

/// Where on the timeline a file dropped at `pointer_x` (window points) goes: under the pointer
/// when it is over the strip (`left`, `strip_px` wide, showing `view`), else at the playhead.
/// Never NaN (a strip not laid out yet has no width), always within `[0, duration]`.
pub(super) fn drop_time(
    pointer_x: Option<f64>,
    left: f64,
    strip_px: f64,
    view: (f64, f64),
    position: f64,
    duration: f64,
) -> f64 {
    let (a, b) = view;
    let t = match pointer_x {
        Some(x) if strip_px > 0.0 && x >= left && x <= left + strip_px => {
            a + (x - left) / strip_px * (b - a)
        }
        _ => position,
    };
    let t = if t.is_finite() { t } else { 0.0 };
    t.clamp(0.0, duration.max(0.0))
}

/// The folder the video is in (relative take paths are taken against it).
fn video_dir(e: &Editor) -> PathBuf {
    e.path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The edit's sound with absolute file paths, for the planner, when it changes anything, or when
/// the timeline runs on past the end of the video (an overlay does): the sound is then made
/// again to run on too, so the preview plays through that tail.
pub(super) fn plan_audio(e: &Editor) -> Option<AudioTimeline> {
    let a = e.edl.audio();
    (a.changes_sound() || e.edl.tail() > 0.0).then(|| a.sound_only().resolved(&video_dir(e)))
}

/// Where the preview's mix files go: the app's cache, never next to the video.
pub(super) fn preview_dir() -> PathBuf {
    super::profile()
        .map(|p| p.cache.join("video-edit-preview"))
        .unwrap_or_else(|| std::env::temp_dir().join("vuna-video-edit-preview"))
}

impl Editor {
    /// Starts reading the peaks of every clip file not read yet.
    fn want_peaks(&mut self) {
        let dir = video_dir(self);
        let wake = self.wake.clone();
        for c in &self.edl.audio().clips {
            let file = c.resolved(&dir);
            if self.sound.peaks.contains_key(&file) {
                continue;
            }
            let slot = Arc::new(Mutex::new(PeakLoad::Loading));
            self.sound.peaks.insert(file.clone(), slot.clone());
            let Some(wake) = wake.clone() else {
                continue;
            };
            let (cancel, secs) = (self.sound.cancel.clone(), c.file_secs.max(c.source_out));
            crate::spawn::named("vuna-edit-clip-wave", move || {
                let peaks = find_tools()
                    .ok()
                    .and_then(|t| t.waveform(&file, secs, &cancel).ok().flatten());
                *slot.locked() = match peaks {
                    Some(p) => PeakLoad::Ready(Arc::new(p)),
                    None => PeakLoad::None,
                };
                crate::app::notify::tick(&wake);
            });
        }
    }

    /// Takes in what the workers made: dropped files, peaks, rendered mixes.
    pub(super) fn pick_up_sound(&mut self) {
        // A clip or a volume being dragged keeps its rows: dropped files go in after.
        let dragging = self.sound.drag.is_some() || self.sound.volume_drag.is_some();
        let arrived: Vec<(PathBuf, f64, Option<f64>)> = if dragging {
            Vec::new()
        } else {
            std::mem::take(&mut *self.sound.imports.locked())
        };
        for (file, at, secs) in arrived {
            self.sound.importing = self.sound.importing.saturating_sub(1);
            match secs {
                Some(secs) => {
                    let mut clip = AudioClip::new(file, secs, at, ClipKind::Imported);
                    // A dropped file (music, a sound) goes on top; the switch of the selected
                    // clip makes it replace.
                    clip.mode = ClipMode::Mix;
                    // On the first track free where it lands, or a new one.
                    let mut id = 0;
                    self.edl.edit_audio(|a| {
                        id = a.place(clip, None);
                        true
                    });
                    self.sound.selected = Some(id);
                    self.sound.say(Message::None, String::new());
                    self.changed();
                }
                None => self.sound.say(
                    Message::NoSound,
                    file.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                ),
            }
        }
        // A render that finished.
        let finished = self
            .sound
            .preview
            .rendering
            .as_ref()
            .and_then(|(_, _, slot)| slot.locked().take());
        if let Some(result) = finished {
            let (timeline, _, _) = self.sound.preview.rendering.take().expect("rendering");
            self.rendered(timeline, result);
        }
        self.want_peaks();
    }

    /// What a render left: the newest mix (the one before goes, unless it is the one playing),
    /// or a failure that is remembered for this sound and said under the strip.
    pub(super) fn rendered(&mut self, timeline: AudioTimeline, result: Result<PathBuf, String>) {
        match result {
            Ok(path) => {
                self.sound.preview.failed = None;
                if let Some((_, old)) = self.sound.preview.ready.replace((timeline, path))
                    && self
                        .sound
                        .preview
                        .attached
                        .as_ref()
                        .is_none_or(|(_, playing)| *playing != old)
                {
                    super::preview_files::remove(old);
                }
            }
            Err(why) => {
                self.sound.preview.failed = Some(timeline);
                // The preview does not wait for a sound that will not come.
                self.sound.preview.waiting = false;
                self.sound.say(Message::MixFailed, why);
            }
        }
        self.sound.stamp += 1;
    }

    /// The clip files that are not there (looked at again when the edit changes, never on
    /// every sync).
    pub(super) fn missing_clips(&mut self) -> &[PathBuf] {
        if self.sound.missing_for != Some(self.version) {
            let dir = video_dir(self);
            let mut missing: Vec<PathBuf> = Vec::new();
            for c in &self.edl.audio().clips {
                let file = c.resolved(&dir);
                if !missing.contains(&file) && !file.is_file() {
                    missing.push(file);
                }
            }
            self.sound.missing = missing;
            self.sound.missing_for = Some(self.version);
        }
        &self.sound.missing
    }

    /// The sound is asked for again (the result is played): a render that failed, or a clip
    /// file that was missing, is tried once more.
    pub(super) fn sound_retry(&mut self) {
        self.sound.preview.failed = None;
        self.sound.missing_for = None;
    }

    /// Looks for the clip files again now (before an export or a render that would need them).
    /// The first missing one, by name, when one is.
    pub(super) fn first_missing_clip(&mut self) -> Option<String> {
        self.sound.missing_for = None;
        self.missing_clips().first().map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string())
        })
    }

    /// Starts rendering the mix of the current sound when it changes the sound and no file of
    /// it exists or is being made. Not while a clip is dragged or a take runs, not again for a
    /// sound whose render failed, and not when a clip's file is missing (that is said instead).
    pub(super) fn want_preview_mix(&mut self) {
        if self.sound.drag.is_some()
            || self.sound.volume_drag.is_some()
            || self.sound.record.is_some()
        {
            return;
        }
        let Some(index) = self.index.clone() else {
            return;
        };
        let Some(timeline) = plan_audio(self) else {
            return;
        };
        if self.sound.preview.failed.as_ref() == Some(&timeline) {
            return;
        }
        if let Some(name) = self
            .missing_clips()
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
        {
            self.sound.preview.failed = Some(timeline);
            self.sound.preview.waiting = false;
            self.sound.say(Message::ClipMissing, name);
            return;
        }
        if self
            .sound
            .preview
            .ready
            .as_ref()
            .is_some_and(|(t, _)| *t == timeline)
            || self
                .sound
                .preview
                .rendering
                .as_ref()
                .is_some_and(|(t, _, _)| *t == timeline)
        {
            return;
        }
        if let Some((_, c, _)) = self.sound.preview.rendering.take() {
            c.cancel();
        }
        let Ok(tools) = find_tools() else { return };
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out = preview_dir().join(format!("mix-{}-{n}.wav", std::process::id()));
        let slot: Rendered = Arc::default();
        let cancel = CancelFlag::new();
        self.sound.preview.rendering = Some((timeline.clone(), cancel.clone(), slot.clone()));
        let (source, wake) = (self.path.clone(), self.wake.clone());
        let end = self.edl.timeline_end();
        crate::spawn::named("vuna-edit-mix", move || {
            let _ = std::fs::create_dir_all(out.parent().unwrap_or(Path::new(".")));
            let mix = vuna_videoedit::plan::preview_mix_to(&index, &timeline, end);
            let made = match tools.render_mix(&source, &mix, &out, &cancel, &mut |_| {}) {
                // Made, but no longer wanted (the sound changed, the editor went): nobody
                // reads this slot any more, so the file goes now.
                Ok(()) if cancel.is_cancelled() => {
                    super::preview_files::remove(out);
                    return;
                }
                Ok(()) => Ok(out),
                Err(e) => {
                    if !cancel.is_cancelled() {
                        tracing::warn!("the edited sound was not rendered: {e}");
                    }
                    let _ = std::fs::remove_file(&out);
                    if cancel.is_cancelled() {
                        return;
                    }
                    Err(super::error_detail(&e))
                }
            };
            *slot.locked() = Some(made);
            if let Some(w) = wake {
                crate::app::notify::tick(&w);
            }
        });
    }

    /// The rendered mix of the current sound, when it is ready.
    fn mix_file(&self) -> Option<PathBuf> {
        let timeline = plan_audio(self)?;
        self.sound
            .preview
            .ready
            .as_ref()
            .filter(|(t, _)| *t == timeline)
            .map(|(_, p)| p.clone())
    }

    /// When the result is about to play: whether it must wait for its sound (which then starts
    /// being made). The preview plays once the sound is there.
    pub(super) fn preview_hold(&mut self) -> bool {
        if plan_audio(self).is_none() || self.mix_file().is_some() {
            return false;
        }
        self.want_preview_mix();
        // Also when the render cannot start this moment: the sync starts it, and the result
        // does not play the original meanwhile. A sound that cannot be made is not waited for.
        let wait = self.render_coming();
        if wait {
            self.sound.preview.waiting = true;
            self.sound.stamp += 1;
        }
        wait
    }

    /// The preview waits for its sound.
    pub(super) fn preview_waiting(&self) -> bool {
        self.sound.preview.waiting
    }

    pub(super) fn select_clip(&mut self, id: Option<u64>) {
        if self.sound.selected != id {
            self.sound.selected = id;
            self.sound.stamp += 1;
        }
        if id.is_some() {
            // One thing is chosen at a time (Delete removes it): not a mask, an overlay, a
            // part or a range besides.
            self.masks.deselect();
            self.overlays.deselect();
            self.selected.clear();
            self.anchor = None;
            self.range = None;
            self.pushed = None;
        }
    }

    /// The editor is going or its preview stops: the player gets its own sound back. Returns
    /// the track to select again when the mix was playing. A mix that was playing and is no
    /// longer the newest goes (once the player has let it go).
    pub(super) fn take_preview_track(&mut self) -> Option<Option<i64>> {
        self.sound.preview.waiting = false;
        let (aid, file) = self.sound.preview.attached.take()?;
        if self
            .sound
            .preview
            .ready
            .as_ref()
            .is_none_or(|(_, p)| *p != file)
        {
            super::preview_files::remove(file);
        }
        Some(aid)
    }

    /// Ends a clip drag or a volume drag where it is (its release did not come: the editor was
    /// left, the pointer was taken away), as the release would.
    pub(super) fn end_drags(&mut self) {
        if self.sound.drag.is_some() {
            self.release_clip();
            self.sound.stamp += 1;
        }
        if let Some(d) = self.sound.volume_drag.take() {
            if d.moved {
                if self.edl.drop_checkpoint_if_unchanged() {
                    self.version += 1;
                } else {
                    self.changed();
                }
            }
            self.sound.stamp += 1;
        }
    }

    /// A clip or a volume is being dragged.
    pub(super) fn dragging(&self) -> bool {
        self.sound.drag.is_some() || self.sound.volume_drag.is_some()
    }

    /// Whether the edited sound can be made at all (the video is read and ffmpeg is there).
    fn can_render(&self) -> bool {
        self.index.is_some() && find_tools().is_ok()
    }

    /// Whether the mix of the current sound is being made or will be: not when its render
    /// failed (or a clip's file is missing), so the preview never waits forever.
    fn render_coming(&self) -> bool {
        let failed = self.sound.preview.failed.is_some()
            && self.sound.preview.failed.as_ref() == plan_audio(self).as_ref();
        !failed && (self.sound.preview.rendering.is_some() || self.can_render())
    }

    /// What the player's sound should be doing while the result plays, from the editor's state
    /// alone (no clip need be chosen): the mix of the current sound is attached when it is made,
    /// swapped when the sound changed and a newer mix came in, waited for while it is made.
    /// Starts the render when none runs.
    pub(super) fn preview_sound(&mut self) -> PreviewSound {
        // The result plays, or only the dragged range (to hear a take over it): the edited
        // sound. Shift+Space alone plays the video's own.
        let wanted = self.previewing || self.range_play.is_some();
        if !(wanted && plan_audio(self).is_some()) {
            return match self.sound.preview.attached.take() {
                Some((aid, file)) => {
                    self.sound.preview.waiting = false;
                    self.sound.stamp += 1;
                    PreviewSound::Detach(aid, file)
                }
                None => {
                    self.sound.preview.waiting = false;
                    self.want_preview_mix();
                    PreviewSound::Idle
                }
            };
        }
        let mix = self.mix_file();
        match (self.sound.preview.attached.clone(), mix) {
            (None, Some(file)) => PreviewSound::Attach(file),
            (Some((_, current)), Some(file)) if current != file => PreviewSound::Swap(file),
            (Some(_), Some(_)) => PreviewSound::Idle,
            // The sound changed while the old mix plays: it goes on until the new one is made.
            (Some(_), None) => {
                self.want_preview_mix();
                PreviewSound::Idle
            }
            (None, None) => {
                self.want_preview_mix();
                // A render that cannot start yet (a clip is being dragged) is waited for too;
                // only a sound that cannot be made at all plays the original. A range that
                // plays does not wait: the sound comes in once it is made.
                let wait = self.previewing && self.render_coming();
                if self.sound.preview.waiting != wait {
                    self.sound.preview.waiting = wait;
                    self.sound.stamp += 1;
                }
                PreviewSound::Idle
            }
        }
    }

    /// Takes a vuna that stopped while recording left: mended now, offered under the strip.
    pub(super) fn offer_recovered(&mut self) {
        let found = match vuna_videoedit::sidecar::recover_takes(&self.path) {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!("takes of {} not recovered: {e}", self.path.display());
                return;
            }
        };
        if found.is_empty() {
            return;
        }
        let lengths: Vec<String> = found
            .iter()
            .map(|t| vuna_core::Clock(t.secs).to_string())
            .collect();
        tracing::info!(
            "recovered {} take(s) of {}",
            found.len(),
            self.path.display()
        );
        self.sound.recovered = found;
        self.sound.recovered_text = lengths.join(", ");
        self.sound.stamp += 1;
    }

    /// "Add" on the line about recovered takes: each becomes a clip at `at` (one undo step),
    /// on a track of its own where it overlaps.
    pub(super) fn add_recovered(&mut self, at: f64) {
        let takes = std::mem::take(&mut self.sound.recovered);
        if takes.is_empty() {
            return;
        }
        let dir = video_dir(self);
        let at = if at.is_finite() {
            at.clamp(0.0, self.edl.duration())
        } else {
            0.0
        };
        let mut last = None;
        self.edl.edit_audio(|a| {
            for t in &takes {
                let file = t
                    .path
                    .strip_prefix(&dir)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| t.path.clone());
                last = Some(a.place(AudioClip::new(file, t.secs, at, ClipKind::Recording), None));
            }
            true
        });
        self.changed();
        self.sound.selected = last;
        self.sound.recovered_text.clear();
        self.sound.stamp += 1;
    }

    /// Delete with a clip chosen: the clip goes (one undo step). `false` when none is chosen.
    pub(super) fn delete_selected_clip(&mut self) -> bool {
        let Some(id) = self.sound.selected.take() else {
            return false;
        };
        if self.edl.edit_audio(|a| a.remove(id)) {
            self.changed();
        }
        self.sound.stamp += 1;
        true
    }
}

/// Dragging clips: in time, by their edges, and onto other tracks.
impl Editor {
    /// A press on clip `id` (`edge`: 0 the clip, 1 its start, 2 its end) at `t`.
    pub(super) fn press_clip(&mut self, id: u64, edge: i32, t: f64) {
        {
            let e = self;
            let Some(c) = e.edl.audio().clip(id) else {
                return;
            };
            e.sound.drag = Some(Drag {
                id: c.id,
                made: Vec::new(),
                edge,
                from: t,
                at: c.at,
                start: c.at,
                end: c.end(),
                moved: false,
            });
            e.select_clip(Some(c.id));
            // A press elsewhere puts the volume popover away.
            e.sound.volume = None;
        }
    }

    /// The pointer moved by `t` seconds from the press, over the lane `row` (0 the first clip
    /// track; -1 when the clip is not moved to another track, past the last one a new track).
    pub(super) fn drag_clip(&mut self, t: f64, row: i32) {
        {
            let e = self;
            let Some(mut d) = e.sound.drag.clone() else {
                return;
            };
            let by = t - d.from;
            let current = e.edl.audio().clip(d.id).map(|c| c.track);
            let wanted = if d.edge == 0 && row >= 0 {
                let rows = &e.edl.audio().tracks;
                match rows.get(row as usize) {
                    Some(tr) => Some(tr.id),
                    // Below the last track: a new one (made once per drag).
                    None => Some(0),
                }
            } else {
                None
            };
            let to_track = wanted.filter(|w| Some(*w) != current);
            if !d.moved {
                if by.abs() < 1e-6 && to_track.is_none() {
                    return;
                }
                e.edl.checkpoint_audio();
                d.moved = true;
            }
            let a = e.edl.audio_mut_untracked();
            let mut changed = match d.edge {
                1 => a.trim_start(d.id, d.start + by),
                2 => a.trim_end(d.id, d.end + by),
                _ => a.move_clip(d.id, d.at + by),
            };
            if let Some(mut track) = to_track {
                if track == 0 {
                    // Below the last track: one made during this drag, or a new one.
                    let kind = match a.clip(d.id).map(|c| c.kind) {
                        Some(ClipKind::Recording) => vuna_videoedit::TrackKind::Voice,
                        _ => vuna_videoedit::TrackKind::Audio,
                    };
                    track = match d.made.last() {
                        Some(&m) if Some(m) != current => m,
                        Some(_) => 0,
                        None => {
                            let id = a.add_track(kind, usize::MAX);
                            d.made.push(id);
                            id
                        }
                    };
                }
                if track != 0 {
                    changed |= a.set_clip_track(d.id, track);
                }
            }
            e.sound.drag = Some(d);
            if changed {
                e.version += 1;
                e.sound.stamp += 1;
            }
        }
    }

    /// The press ends: one undo step for the whole drag (none when it ended where it began).
    pub(super) fn release_clip(&mut self) {
        {
            let e = self;
            if let Some(d) = e.sound.drag.take()
                && d.moved
            {
                // Tracks this drag made and left empty go again.
                let a = e.edl.audio_mut_untracked();
                for id in &d.made {
                    if !a.clips.iter().any(|c| c.track == *id) {
                        a.remove_track(*id);
                    }
                }
                // One undo step for the drag (noted in the editor's order of steps), or none
                // when it ended where it began.
                if e.edl.drop_checkpoint_if_unchanged() {
                    e.version += 1;
                } else {
                    // The clip moved is the one heard where it now overlaps another of its
                    // track.
                    e.edl.audio_mut_untracked().raise_clip(d.id);
                    e.changed();
                }
            }
        }
    }
}

/// A volume as the slider gives it: whole percents from 0 to 200 (100 is the sound as it is),
/// as decibels. 100 gives exactly 0 dB, and 0 the lowest gain (silent).
pub(super) fn slider_db(percent: f64) -> f64 {
    if !percent.is_finite() {
        return 0.0;
    }
    percent_to_db(percent.round().clamp(0.0, MAX_PERCENT))
}

/// The volume of a clip, a track or the original sound, dB.
fn volume_of(e: &Editor, target: VolumeOf) -> f64 {
    let a = e.edl.audio();
    match target {
        VolumeOf::Original => a.original.gain_db,
        VolumeOf::Clip(id) => a.clip(id).map_or(0.0, |c| c.gain_db),
        VolumeOf::Track(id) => a.track(id).map_or(0.0, |t| t.gain_db),
    }
}

/// Sets the volume of `target` without an undo step.
/// Whether the popover's sound is muted (its own switch, not a solo elsewhere).
fn muted_of(e: &Editor, target: VolumeOf) -> bool {
    let a = e.edl.audio();
    match target {
        VolumeOf::Original => a.original.muted,
        VolumeOf::Clip(id) => a.clip(id).is_some_and(|c| c.muted),
        VolumeOf::Track(id) => a.track(id).is_some_and(|t| t.muted),
    }
}

/// Mutes the popover's sound, or turns it on again: one undo step.
fn toggle_mute(a: &mut AudioTimeline, target: VolumeOf) -> bool {
    match target {
        VolumeOf::Original => {
            let m = a.original.muted;
            a.set_original_muted(!m)
        }
        VolumeOf::Clip(id) => {
            let m = a.clip(id).is_some_and(|c| c.muted);
            a.set_muted(id, !m)
        }
        VolumeOf::Track(id) => {
            let m = a.track(id).is_some_and(|t| t.muted);
            a.set_track_muted(id, !m)
        }
    }
}

fn set_volume(a: &mut AudioTimeline, target: VolumeOf, db: f64) -> bool {
    match target {
        VolumeOf::Original => a.set_original_gain(db),
        VolumeOf::Clip(id) => a.set_gain(id, db),
        VolumeOf::Track(id) => a.set_track_gain(id, db),
    }
}

fn spans(v: &[(f64, f64)]) -> ModelRc<ClipSpan> {
    let rows: Vec<ClipSpan> = v
        .iter()
        .map(|&(a, b)| ClipSpan {
            start: a as f32,
            end: b as f32,
        })
        .collect();
    ModelRc::new(VecModel::from(rows))
}

/// Hands the window the clips. The same clips (as when a volume changes) are updated where they
/// are, so the tools over the chosen one (and the pointer on them) are not made again.
fn set_clip_rows(st: &VideoSoundState, rows: Vec<EditClip>) {
    use slint::Model;
    let model = st.get_clips();
    if let Some(vec) = model.as_any().downcast_ref::<VecModel<EditClip>>()
        && vec.row_count() == rows.len()
        && vec.iter().zip(&rows).all(|(old, new)| old.id == new.id)
    {
        for (i, row) in rows.into_iter().enumerate() {
            vec.set_row_data(i, row);
        }
        return;
    }
    st.set_clips(ModelRc::new(VecModel::from(rows)));
}

/// The clips for the strip.
fn clip_rows(e: &mut Editor) -> Vec<EditClip> {
    let dir = video_dir(e);
    let missing = e.missing_clips().to_vec();
    let audio = e.edl.audio().clone();
    let clips = &audio.clips;
    // Outlines of trims no clip has any more go (a trim drag makes one at every step).
    let wanted: std::collections::HashSet<(PathBuf, u64, u64)> = clips
        .iter()
        .map(|c| {
            (
                c.resolved(&dir),
                c.source_in.to_bits(),
                c.source_out.to_bits(),
            )
        })
        .collect();
    e.sound.outlines.retain(|k, _| wanted.contains(k));
    clips
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let file = c.resolved(&dir);
            let key = (file.clone(), c.source_in.to_bits(), c.source_out.to_bits());
            let outline = match e.sound.outlines.get(&key) {
                Some(o) => Some(o.clone()),
                None => {
                    let made = e.sound.peaks.get(&file).and_then(|p| match &*p.locked() {
                        PeakLoad::Ready(peaks) => {
                            let slice = peaks.slice(c.source_in, c.source_out);
                            let n = slice.levels.len().clamp(1, 240);
                            Some(slice.bars(0.0, c.source_out - c.source_in, n))
                        }
                        _ => None,
                    });
                    if let Some(o) = &made {
                        e.sound.outlines.insert(key, o.clone());
                    }
                    made
                }
            };
            let bars = outline.unwrap_or_default();
            // The bars are as loud as the clip is heard: its own volume and its track's.
            let track_db = audio.track(c.track).map_or(0.0, |t| t.gain_db);
            let missing = missing.contains(&file);
            EditClip {
                id: c.id as i32,
                start: c.at as f32,
                end: c.end() as f32,
                muted: c.muted,
                replace: c.mode == ClipMode::Replace,
                selected: e.sound.selected == Some(c.id),
                recording: c.kind == ClipKind::Recording,
                bars: ModelRc::new(VecModel::from(bars)),
                gain: 10f32.powf((c.gain_db + track_db) as f32 / 20.0),
                row: audio.track_index(c.track).map_or(0, |r| r as i32),
                heard: audio.clip_heard(i),
                covered: spans(&audio.covered(i)),
                missing,
            }
        })
        .collect()
}

/// A number the window can say: what changed in the sound since the last push.
pub(super) fn generation(e: &Editor) -> u64 {
    let ready = e
        .sound
        .peaks
        .values()
        .filter(|p| matches!(*p.locked(), PeakLoad::Ready(_)))
        .count() as u64;
    e.sound.stamp.wrapping_mul(31).wrapping_add(ready)
}

/// Hands the window the sound's state. The meter and the count are set on every sync while a
/// take runs; the models only when `models` (something changed).
pub(super) fn push(e: &mut Editor, ui: &AppWindow, models: bool) {
    let st = ui.global::<VideoSoundState>();
    let now = Instant::now();
    match &e.sound.record {
        Some(r) => {
            st.set_rec_stage(match r.stage(now) {
                0 => 1,
                1 => 2,
                _ => 3,
            });
            st.set_rec_count(r.beats_left(now) as i32);
            // How long the take runs, from the start of its range.
            let elapsed = r.timeline_at(now).map_or(0.0, |t| (t - r.range.0).max(0.0));
            let text = vuna_core::Clock(elapsed).to_string();
            if st.get_rec_elapsed() != text.as_str() {
                st.set_rec_elapsed(text.into());
            }
            e.sound.rec_meter.update(r.level(), now);
            st.set_rec_level(e.sound.rec_meter.bar());
            st.set_rec_hold(e.sound.rec_meter.hold());
            st.set_rec_clip(e.sound.rec_meter.clipping(now));
            st.set_rec_hear(r.hear_video);
        }
        None => {
            if st.get_rec_stage() != 0 {
                st.set_rec_stage(0);
                st.set_rec_level(0.0);
                st.set_rec_hold(0.0);
                st.set_rec_clip(false);
            }
            e.sound.rec_meter.reset();
        }
    }
    mictest_push(&e.sound.mic, &st, now);
    st.set_preparing(e.sound.preview.waiting);
    if !models {
        return;
    }
    let rows = clip_rows(e);
    set_clip_rows(&st, rows);
    let a = e.edl.audio();
    st.set_original_muted(a.original.muted);
    st.set_sound_changed(a.changes_sound());
    st.set_has_original(e.index.as_ref().is_none_or(|i| {
        i.streams
            .iter()
            .any(|s| s.kind == Some(vuna_videoedit::StreamKind::Audio))
    }));
    let chosen = e.sound.selected.and_then(|id| a.clip(id));
    st.set_selected_clip(chosen.map_or(-1, |c| c.id as i32));
    st.set_clip_replace(chosen.is_some_and(|c| c.mode == ClipMode::Replace));
    st.set_clip_muted(chosen.is_some_and(|c| c.muted));
    st.set_clip_db(chosen.map_or(0.0, |c| c.gain_db as f32));
    st.set_original_db(a.original.gain_db as f32);
    // A popover for a clip or track that is gone (removed, undone away) closes.
    let gone = match e.sound.volume {
        Some(VolumeOf::Clip(id)) => a.clip(id).is_none(),
        Some(VolumeOf::Track(id)) => a.track(id).is_none(),
        _ => false,
    };
    if gone {
        e.sound.volume = None;
        e.sound.volume_drag = None;
    }
    if e.sound.armed.is_some_and(|id| a.track(id).is_none()) {
        e.sound.armed = None;
    }
    st.set_volume_track(-1);
    match e.sound.volume {
        Some(VolumeOf::Original) => st.set_volume_target(-1),
        Some(VolumeOf::Clip(id)) => st.set_volume_target(id as i32),
        Some(VolumeOf::Track(id)) => {
            st.set_volume_target(-3);
            st.set_volume_track(id as i32);
        }
        None => st.set_volume_target(-2),
    }
    if let Some(t) = e.sound.volume {
        st.set_volume_db(volume_of(e, t) as f32);
        st.set_volume_muted(muted_of(e, t));
    }
    let a = e.edl.audio();
    super::tracks::push(a, e.sound.armed, ui);
    st.set_take_replace(e.sound.take_replace);
    st.set_recovered(e.sound.recovered_text.clone().into());
    let (m, detail) = e
        .sound
        .message
        .clone()
        .unwrap_or((Message::None, String::new()));
    st.set_message(m as i32);
    st.set_message_detail(detail.into());
}

/// The microphone test's meter and words.
fn mictest_push(m: &MicTest, st: &VideoSoundState, now: Instant) {
    st.set_mic_stage(m.stage());
    st.set_mic_level(m.bar());
    st.set_mic_hold(m.hold());
    st.set_mic_clip(m.clipping(now));
    st.set_mic_hint(m.hint(now) as i32);
    st.set_mic_device(m.device.clone().into());
    st.set_mic_failed(m.failed.as_ref().map_or(0, |e| message_for(e) as i32));
}

/// `PlayerStep`s as player commands (`Mute` needs the state, so it is applied by the caller).
fn command_of(step: &PlayerStep) -> Option<PlayerCommand> {
    match step {
        PlayerStep::Pause => Some(PlayerCommand::Pause),
        PlayerStep::Play => Some(PlayerCommand::Play),
        PlayerStep::Seek(t) => Some(PlayerCommand::Seek(SeekTarget::Absolute(*t))),
        PlayerStep::Mute(m) => Some(PlayerCommand::SetMute(*m)),
    }
}

impl App {
    /// The sound's part of every sync: the workers' news, the take, the preview's own track.
    pub(super) fn video_sound_sync(&mut self) {
        let previewing_paused = self.state().paused;
        let restore_aid = self
            .state()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio && t.selected && !t.external)
            .map(|t| t.id);
        let weak = self.ui.clone();
        // Mix files the player held a moment ago may go now.
        super::preview_files::retry();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let was_waiting = e.sound.preview.waiting;
        e.pick_up_sound();
        // The microphone test.
        if e.sound
            .mic
            .pump(Instant::now(), mictest::system_opener, waker(&weak))
        {
            e.sound.stamp += 1;
        }
        if e.sound.mic.is_on() {
            ensure_ticker(&mut e.sound, &weak);
        }
        // The take.
        let mut steps = Vec::new();
        let mut ended = None;
        if let Some(r) = e.sound.record.as_mut() {
            let (s, end) = r.pump(Instant::now());
            steps = s;
            ended = end;
        }
        let mut rewind = None;
        if let Some(end) = ended {
            rewind = finish_take(e, end);
        }
        // The edited sound while the result plays.
        let mut attach: Option<Option<PathBuf>> = None;
        let mut restore = restore_aid;
        let mut play = false;
        let mut stale: Option<PathBuf> = None;
        match e.preview_sound() {
            PreviewSound::Attach(file) => {
                e.sound.preview.attached = Some((restore_aid, file.clone()));
                attach = Some(Some(file));
                if e.sound.preview.waiting {
                    e.sound.preview.waiting = false;
                    e.preview_since = Some((Instant::now(), false));
                    play = previewing_paused;
                    e.sound.stamp += 1;
                }
            }
            PreviewSound::Swap(file) => {
                // The old mix is taken out and the new one put in; the video's own track stays
                // the one to come back to.
                let original = e.sound.preview.attached.take().and_then(|(aid, old)| {
                    stale = Some(old);
                    aid
                });
                restore = original;
                e.sound.preview.attached = Some((original, file.clone()));
                attach = Some(Some(file));
            }
            PreviewSound::Idle
                if was_waiting
                    && !e.sound.preview.waiting
                    && e.previewing
                    && e.sound.preview.attached.is_none() =>
            {
                // The sound it waited for cannot be made: the result plays with the video's
                // own sound rather than not at all.
                e.preview_since = Some((Instant::now(), false));
                play = previewing_paused;
            }
            PreviewSound::Idle => {}
            PreviewSound::Detach(original, file) => {
                attach = Some(None);
                restore = original;
                // A mix that was already replaced by a newer one is of no use any more.
                if e.sound
                    .preview
                    .ready
                    .as_ref()
                    .is_none_or(|(_, p)| *p != file)
                {
                    stale = Some(file);
                }
            }
        }
        let recording = e.sound.recording();
        if !recording && !e.sound.mic.is_on() {
            e.sound.ticker = None;
        }
        for step in &steps {
            if let Some(cmd) = command_of(step) {
                self.apply(cmd);
            }
        }
        if let Some(t) = rewind {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        if let Some(file) = attach {
            if stale.is_some() {
                // A mix is playing already: out first, so the new one is the only extra track.
                self.tab().play_external_audio(None, restore);
            }
            let sent = self.tab().play_external_audio(file.as_deref(), restore);
            if !sent
                && file.is_some()
                && let Some(e) = self.front_editor_mut()
            {
                // The player could not take it now (waking up): attached on a later sync.
                e.sound.preview.attached = None;
            }
        }
        if let Some(old) = stale {
            // Removed once the player has let it go (at once where that is allowed).
            super::preview_files::remove(old);
        }
        if play {
            self.apply(PlayerCommand::Play);
        }
    }

    /// "Add" on the line about recovered takes: at the playhead.
    fn video_edit_add_recovered(&mut self) {
        let position = self.state().position;
        self.with_sound(|e| e.add_recovered(position));
    }

    /// The microphone button: records the dragged range.
    pub(super) fn video_edit_record(&mut self) {
        let position = self.state().position;
        let paused = self.state().paused;
        let muted = self.state().muted;
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if e.sound.record.is_some() || e.exporting() || e.index.is_none() {
            return;
        }
        // The microphone test lets the microphone go before the take opens it.
        e.sound.mic.stop();
        // A range that was playing is over: the take has the player (and its own sound).
        e.range_play = None;
        // No range dragged: from the playhead until Stop, also past the end of the video (the
        // editor's tail, `tail.rs`).
        let range = e
            .range
            .unwrap_or((position.min(e.edl.duration()), f64::INFINITY));
        if range.1 - range.0 < 0.2 {
            return;
        }
        let settings = settings();
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let mode = if e.sound.take_replace {
            ClipMode::Replace
        } else {
            ClipMode::Mix
        };
        let wake: Arc<dyn Fn() + Send + Sync> = {
            let w = weak.clone();
            Arc::new(move || crate::app::notify::tick(&w))
        };
        let permission = vuna_record::microphone_permission();
        let begun = Recording::begin(
            range,
            mode,
            record::take_path(&e.path, &stamp),
            settings.pre_roll,
            settings.mic.clone(),
            permission,
            record::system_starter(),
            wake.clone(),
        );
        e.previewing = false;
        match begun {
            Err(err) => {
                e.sound.say(message_for(&err), err.to_string());
            }
            Ok(mut r) => {
                r.hear_video = settings.hear_video;
                // Pressed again during the count-in: the player goes back to this.
                r.restore = Some((position, !paused));
                r.was_muted = muted;
                // HOOK (measured latency): pass the player's measured output latency here
                // once it is exposed; the system's estimate stands in until then.
                r.player_delay = record::player_delay(None, settings.delay_ms);
                r.delay_offset_ms = settings.delay_ms;
                r.downmix = if settings.loudest {
                    vuna_record::Downmix::Loudest
                } else {
                    vuna_record::Downmix::Average
                };
                if let Some(answer) = r.answer() {
                    let wake = wake.clone();
                    vuna_record::request_microphone_access(move |granted| {
                        *answer.locked() = Some(granted);
                        wake();
                    });
                }
                e.sound.record = Some(r);
                e.sound.say(Message::None, String::new());
                // The window looks at the take often while it runs.
                ensure_ticker(&mut e.sound, &weak);
            }
        }
        if !paused {
            self.apply(PlayerCommand::Pause);
        }
        self.video_edit_sync();
    }

    /// Esc or the stop button during a take. `false` when no take runs.
    pub(super) fn video_edit_stop_recording(&mut self) -> bool {
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        let Some(r) = e.sound.record.as_mut() else {
            return false;
        };
        let (steps, ended) = r.stop();
        let rewind = finish_take(e, ended);
        for step in &steps {
            if let Some(cmd) = command_of(step) {
                self.apply(cmd);
            }
        }
        if let Some(t) = rewind {
            self.apply(PlayerCommand::Seek(SeekTarget::Absolute(t)));
        }
        self.video_edit_sync();
        true
    }

    /// A file dropped while the editor shows: a sound file becomes a clip where it was dropped
    /// on the strip (or at the playhead). `false` when the editor is not in front, so the drop
    /// goes its usual way.
    pub fn video_edit_drop_sound(&mut self, path: &Path) -> bool {
        if self.front_editor().is_none() {
            return false;
        }
        let ui = self.ui();
        let st = ui.global::<VideoSoundState>();
        let scale = f64::from(ui.window().scale_factor());
        use slint::winit_030::WinitWindowAccessor;
        let pointer_x = ui
            .window()
            .with_winit_window(|w: &slint::winit_030::winit::window::Window| {
                crate::pointer::in_window(w)
            })
            .flatten()
            .map(|(x, _)| x / scale);
        let left = f64::from(st.get_strip_left());
        let position = self.state().position;
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return false;
        };
        let at = drop_time(
            pointer_x,
            left,
            e.strip_px,
            e.view,
            position,
            e.edl.duration(),
        );
        let (slot, cancel, file) = (
            e.sound.imports.clone(),
            e.sound.cancel.clone(),
            path.to_path_buf(),
        );
        e.sound.importing += 1;
        crate::spawn::named("vuna-edit-import", move || {
            let secs = find_tools().ok().and_then(|t| t.audio_secs(&file, &cancel));
            slot.locked().push((file, at, secs));
            crate::app::notify::tick(&weak);
        });
        true
    }

    /// The "add a sound file" button: a file dialog, then the file goes in like a dropped one,
    /// at the playhead.
    pub(super) fn video_edit_add_sound(&mut self) {
        let position = self.state().position;
        let (dialog, parent) = crate::dialog::parented(&self.ui(), rfd::AsyncFileDialog::new());
        let future = dialog.set_title("Sound").pick_file();
        crate::dialog::raise_when_shown(parent);
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let at = position.clamp(0.0, e.edl.duration());
        let (slot, cancel) = (e.sound.imports.clone(), e.sound.cancel.clone());
        crate::spawn::named("vuna-edit-add-sound", move || {
            if let Some(file) = pollster::block_on(future) {
                let file = file.path().to_path_buf();
                let secs = find_tools().ok().and_then(|t| t.audio_secs(&file, &cancel));
                slot.locked().push((file, at, secs));
                crate::app::notify::tick(&weak);
            }
        });
    }

    fn with_sound(&mut self, f: impl FnOnce(&mut Editor)) {
        if let Some(e) = self.front_editor_mut() {
            f(e);
            e.pushed = None;
        }
        self.video_edit_sync();
    }

    fn clip_press(&mut self, id: i32, edge: i32, t: f64) {
        self.with_sound(|e| e.press_clip(id as u64, edge, t));
    }

    fn clip_drag(&mut self, t: f64, row: i32) {
        self.with_sound(|e| e.drag_clip(t, row));
    }

    fn clip_release(&mut self) {
        self.with_sound(|e| e.release_clip());
    }

    fn clip_mute(&mut self, id: i32) {
        self.with_sound(|e| {
            let id = id as u64;
            let muted = e.edl.audio().clip(id).is_some_and(|c| c.muted);
            if e.edl.edit_audio(|a| a.set_muted(id, !muted)) {
                e.changed();
            }
            e.sound.stamp += 1;
        });
    }

    fn clip_set_replace(&mut self, replace: bool) {
        self.with_sound(|e| {
            let Some(id) = e.sound.selected else { return };
            let mode = if replace {
                ClipMode::Replace
            } else {
                ClipMode::Mix
            };
            if e.edl.edit_audio(|a| a.set_mode(id, mode)) {
                e.changed();
            }
            e.sound.stamp += 1;
        });
    }

    /// The volume slider of a clip, a track or the original sound (the pointer on its button,
    /// or a right click on a clip). Asking again for the one showing changes nothing; closing
    /// is `close_volume`'s.
    pub(super) fn open_volume_of(&mut self, target: VolumeOf) {
        self.with_sound(|e| {
            if e.sound.recording() {
                return;
            }
            if e.sound.volume == Some(target) {
                return;
            }
            match target {
                VolumeOf::Clip(id) => {
                    if e.edl.audio().clip(id).is_none() {
                        return;
                    }
                    e.select_clip(Some(id));
                }
                VolumeOf::Track(id) if e.edl.audio().track(id).is_none() => return,
                _ => {}
            }
            e.sound.volume = Some(target);
            e.sound.volume_drag = None;
            e.sound.stamp += 1;
        });
    }

    fn close_volume(&mut self) {
        self.with_sound(|e| {
            e.sound.volume = None;
            e.sound.volume_drag = None;
            e.sound.stamp += 1;
        });
    }

    fn volume_begin(&mut self) {
        self.with_sound(|e| {
            if e.sound.volume.is_some() {
                e.sound.volume_drag = Some(VolumeDrag::default());
            }
        });
    }

    /// The slider moved to `percent`: one undo step for the whole drag, taken on its first
    /// change.
    fn volume_set(&mut self, percent: f64) {
        self.with_sound(|e| {
            let Some(target) = e.sound.volume else { return };
            let db = slider_db(percent);
            let current = volume_of(e, target);
            if (current - db).abs() < 1e-9 {
                return;
            }
            let mut drag = e.sound.volume_drag.unwrap_or_default();
            if !drag.moved {
                e.edl.checkpoint_audio();
                drag.moved = true;
            }
            e.sound.volume_drag = Some(drag);
            let changed = set_volume(e.edl.audio_mut_untracked(), target, db);
            if changed {
                e.version += 1;
                e.sound.stamp += 1;
            }
        });
    }

    fn volume_end(&mut self) {
        self.with_sound(|e| {
            e.end_drags();
            e.sound.stamp += 1;
        });
    }

    fn volume_reset(&mut self) {
        self.with_sound(|e| {
            let Some(target) = e.sound.volume else { return };
            e.sound.volume_drag = None;
            let done = e.edl.edit_audio(|a| set_volume(a, target, 0.0));
            if done {
                e.changed();
            }
            e.sound.stamp += 1;
        });
    }

    /// The mute switch at the bottom of the volume popover: the popover's own sound.
    fn volume_mute(&mut self) {
        self.with_sound(|e| {
            let Some(target) = e.sound.volume else { return };
            e.sound.volume_drag = None;
            if e.edl.edit_audio(|a| toggle_mute(a, target)) {
                e.changed();
            }
            e.sound.stamp += 1;
        });
    }

    fn original_mute(&mut self) {
        self.with_sound(|e| {
            let muted = e.edl.audio().original.muted;
            if e.edl.edit_audio(|a| a.set_original_muted(!muted)) {
                e.changed();
            }
            e.sound.stamp += 1;
        });
    }

    fn set_take_replace(&mut self, on: bool) {
        // Kept for the next takes, of this video and of the others.
        write_setting("take_replace", serde_json::Value::Bool(on));
        self.with_sound(|e| {
            e.sound.take_replace = on;
            e.sound.stamp += 1;
        });
    }

    fn set_hear_video(&mut self, on: bool) {
        write_setting("hear_video", serde_json::Value::Bool(on));
        let muted_before = self.state().muted;
        let mut mute: Option<bool> = None;
        if let Some(e) = self.front_editor_mut()
            && let Some(r) = e.sound.record.as_mut()
        {
            // While the take runs the video's sound follows at once (and comes back however
            // the take ends).
            mute = r.set_hear_video(on, muted_before);
        }
        if let Some(m) = mute {
            self.apply(PlayerCommand::SetMute(m));
        }
        push_settings(&self.ui());
        self.video_edit_sync();
    }

    /// "Input channel": the mean of the microphone's channels, or the loudest one.
    fn set_loudest(&mut self, on: bool) {
        write_setting(
            "input_channel",
            if on {
                serde_json::json!("loudest")
            } else {
                serde_json::Value::Null
            },
        );
        push_settings(&self.ui());
    }

    fn set_pre_roll(&mut self, secs: f64) {
        write_setting("pre_roll", serde_json::json!(secs.clamp(0.0, 10.0)));
        push_settings(&self.ui());
    }

    /// "Audio delay for recording": kept for every video, used by the next takes.
    fn set_delay_ms(&mut self, ms: i32) {
        let ms = f64::from(ms).clamp(record::DELAY_OFFSET_RANGE.0, record::DELAY_OFFSET_RANGE.1);
        write_setting(
            "audio_delay_ms",
            if ms == 0.0 {
                serde_json::Value::Null
            } else {
                serde_json::json!(ms)
            },
        );
        push_settings(&self.ui());
    }

    /// The settings popup opened: the microphones are listed on a worker.
    fn list_mics(&mut self) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let slot = e.sound.mics.clone();
        crate::spawn::named("vuna-record-devices", move || {
            let devices = vuna_record::Recorder::system()
                .input_devices()
                .unwrap_or_default();
            *slot.locked() = Some(devices);
            let w = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    ui.global::<VideoSoundState>().invoke_mics_ready();
                }
            });
        });
    }

    fn show_mics(&mut self) {
        let ui = self.ui();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        let devices = e.sound.mics.locked().clone().unwrap_or_default();
        let chosen = settings().mic;
        let rows: Vec<MicDevice> = devices
            .iter()
            .map(|d| MicDevice {
                name: d.name.clone().into(),
                chosen: match &chosen {
                    DeviceChoice::Default => false,
                    DeviceChoice::Saved { id, name } => d.id == *id || d.name == *name,
                },
            })
            .collect();
        ui.global::<VideoSoundState>()
            .set_mics(ModelRc::new(VecModel::from(rows)));
    }

    /// The microphone test on or off (the meter beside the microphone and in its settings).
    pub(super) fn mic_test(&mut self, on: bool) {
        let weak = self.ui.clone();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        if !on {
            e.sound.mic.stop();
            e.sound.mic.failed = None;
        } else if !e.sound.recording() {
            let wake = waker(&weak);
            e.sound.mic.start(
                settings().mic,
                vuna_record::microphone_permission(),
                mictest::system_opener(),
                wake.clone(),
            );
            if let Some(answer) = e.sound.mic.answer() {
                vuna_record::request_microphone_access(move |granted| {
                    *answer.locked() = Some(granted);
                    wake();
                });
            }
            ensure_ticker(&mut e.sound, &weak);
        }
        e.sound.stamp += 1;
        self.video_edit_sync();
    }

    fn choose_mic(&mut self, row: i32) {
        let device = self.front_editor().and_then(|e| {
            let list = e.sound.mics.locked().clone()?;
            usize::try_from(row).ok().and_then(|i| list.get(i).cloned())
        });
        match device {
            Some(d) => write_setting("mic", serde_json::json!({ "id": d.id, "name": d.name })),
            None => write_setting("mic", serde_json::Value::Null),
        }
        push_settings(&self.ui());
        self.show_mics();
        // The test follows the microphone chosen.
        if self.front_editor().is_some_and(|e| e.sound.mic.is_on()) {
            self.mic_test(true);
        }
    }
}

/// Wakes the window from other threads.
fn waker(weak: &slint::Weak<AppWindow>) -> Arc<dyn Fn() + Send + Sync> {
    let w = weak.clone();
    Arc::new(move || crate::app::notify::tick(&w))
}

/// The window looks at the sound often (a take runs, the microphone is tested).
fn ensure_ticker(s: &mut Sound, weak: &slint::Weak<AppWindow>) {
    if s.ticker.is_some() {
        return;
    }
    let timer = slint::Timer::default();
    let w = weak.clone();
    timer.start(slint::TimerMode::Repeated, RECORD_TICK, move || {
        if let Some(ui) = w.upgrade() {
            ui.invoke_sync_tick();
        }
    });
    s.ticker = Some(timer);
}

/// What a finished take leaves: a clip, or a word under the strip.
///
/// Returns where the player goes back to once a take became a clip: its start, so the next
/// Space plays the take (the take stops after its range, where the original plays on).
pub(super) fn finish_take(e: &mut Editor, ended: Ended) -> Option<f64> {
    let mut rewind = None;
    e.sound.record = None;
    e.sound.ticker = None;
    match ended {
        Ended::Clip {
            clip,
            warning,
            gaps,
        } => {
            // On the armed track, else the first track free over it, else a new one.
            let (mut id, armed) = (0, e.sound.armed);
            e.edl.edit_audio(|a| {
                id = a.place(clip, armed);
                true
            });
            e.changed();
            e.sound.selected = Some(id);
            rewind = e
                .edl
                .audio()
                .clip(id)
                .map(|c| c.at.clamp(0.0, e.edl.duration()));
            match warning {
                Some(record::TakeWarning::Device(w)) => e.sound.say(message_for(&w), w.to_string()),
                Some(record::TakeWarning::Short(w)) => {
                    e.sound.say(Message::TakeShort, w.to_string())
                }
                None if gaps >= 0.05 => e.sound.say(Message::TakeGaps, format!("{gaps:.1}")),
                None => e.sound.say(Message::None, String::new()),
            }
        }
        Ended::Nothing => e.sound.say(Message::None, String::new()),
        Ended::Silent => e.sound.say(Message::Silent, String::new()),
        Ended::Failed(err) => {
            let detail = match &err {
                // Where the take is kept, not the whole sentence.
                RecordError::Io { context, .. } if message_for(&err) == Message::TakeKept => {
                    context
                        .strip_prefix("the recording is kept as")
                        .unwrap_or(context)
                        .trim()
                        .to_string()
                }
                _ => err.to_string(),
            };
            e.sound.say(message_for(&err), detail)
        }
    }
    e.pushed = None;
    rewind
}

/// The settings the window shows: the pre-roll, the microphone's name, the video's sound.
fn push_settings(ui: &AppWindow) {
    let s = settings();
    let st = ui.global::<VideoSoundState>();
    st.set_pre_roll(s.pre_roll as f32);
    st.set_delay_ms(s.delay_ms as i32);
    st.set_loudest(s.loudest);
    st.set_hear_video(s.hear_video);
    // The strip's divider between the picture and the sound.
    let split = read_settings()
        .get("strip_split")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    ui.global::<crate::VideoEditState>()
        .set_picture_pref(split as f32);
    // The track headers' column.
    let head = read_settings()
        .get("head_w")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    ui.global::<crate::VideoEditState>()
        .set_head_pref(head as f32);
    st.set_mic_name(match &s.mic {
        DeviceChoice::Default => SharedString::default(),
        DeviceChoice::Saved { name, .. } => name.clone().into(),
    });
    st.set_platform(if cfg!(target_os = "macos") {
        0
    } else if cfg!(windows) {
        1
    } else {
        2
    });
}

/// Connects the sound's callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoSoundState>();
    push_settings(ui);
    let a = app.clone();
    st.on_clip_press(move |id, edge, t| a.borrow_mut().clip_press(id, edge, f64::from(t)));
    let a = app.clone();
    st.on_clip_drag(move |t, row| a.borrow_mut().clip_drag(f64::from(t), row));
    let a = app.clone();
    st.on_clip_release(move || a.borrow_mut().clip_release());
    let a = app.clone();
    st.on_clip_mute(move |id| a.borrow_mut().clip_mute(id));
    let a = app.clone();
    st.on_clip_set_replace(move |on| a.borrow_mut().clip_set_replace(on));
    let a = app.clone();
    st.on_clip_delete(move || {
        let mut app = a.borrow_mut();
        if let Some(e) = app.front_editor_mut() {
            e.delete_selected_clip();
        }
        app.video_edit_sync();
    });
    let a = app.clone();
    st.on_show_volume(move |kind, id| {
        a.borrow_mut().open_volume_of(match kind {
            0 => VolumeOf::Original,
            1 => VolumeOf::Clip(id.max(0) as u64),
            _ => VolumeOf::Track(id.max(0) as u64),
        })
    });
    let a = app.clone();
    st.on_close_volume(move || a.borrow_mut().close_volume());
    let a = app.clone();
    st.on_volume_begin(move || a.borrow_mut().volume_begin());
    let a = app.clone();
    st.on_volume_set(move |db| a.borrow_mut().volume_set(f64::from(db)));
    let a = app.clone();
    st.on_volume_end(move || a.borrow_mut().volume_end());
    let a = app.clone();
    st.on_volume_reset(move || a.borrow_mut().volume_reset());
    let a = app.clone();
    st.on_original_mute(move || a.borrow_mut().original_mute());
    let a = app.clone();
    st.on_volume_mute(move || a.borrow_mut().volume_mute());
    let a = app.clone();
    st.on_record(move || a.borrow_mut().video_edit_record());
    let a = app.clone();
    st.on_add_sound(move || a.borrow_mut().video_edit_add_sound());
    let a = app.clone();
    st.on_stop_recording(move || {
        a.borrow_mut().video_edit_stop_recording();
    });
    let a = app.clone();
    st.on_set_take_replace(move |on| a.borrow_mut().set_take_replace(on));
    let a = app.clone();
    st.on_set_hear_video(move |on| a.borrow_mut().set_hear_video(on));
    let a = app.clone();
    st.on_set_pre_roll(move |secs| a.borrow_mut().set_pre_roll(f64::from(secs)));
    let a = app.clone();
    st.on_set_delay_ms(move |ms| a.borrow_mut().set_delay_ms(ms));
    let a = app.clone();
    st.on_set_loudest(move |on| a.borrow_mut().set_loudest(on));
    let a = app.clone();
    st.on_add_recovered(move || a.borrow_mut().video_edit_add_recovered());
    let a = app.clone();
    st.on_open_settings(move || {
        let mut app = a.borrow_mut();
        app.show_mics();
        app.list_mics();
        // The meter starts with the sheet when the microphone may be used without asking.
        if vuna_record::microphone_permission() != vuna_record::MicPermission::NotDetermined {
            app.mic_test(true);
        }
        // The other panels close.
        app.video_edit_sync();
    });
    let a = app.clone();
    st.on_panel_opened(move || a.borrow_mut().video_edit_sync());
    let a = app.clone();
    st.on_mics_ready(move || a.borrow_mut().show_mics());
    let a = app.clone();
    st.on_mic_test(move |on| a.borrow_mut().mic_test(on));
    let a = app.clone();
    st.on_choose_mic(move |row| a.borrow_mut().choose_mic(row));
    let a = app.clone();
    st.on_dismiss_message(move || {
        a.borrow_mut()
            .with_sound(|e| e.sound.say(Message::None, String::new()));
    });
}

#[cfg(test)]
mod preview_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_what_they_do_not_know_and_read_back() {
        let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r#"{"ffmpeg": "/opt/ffmpeg", "mic": {"id": "coreaudio:7", "name": "USB Mic"},
                "pre_roll": 3.5, "hear_video": false}"#,
        )
        .unwrap();
        let s = settings_from(&all);
        assert_eq!(
            s.mic,
            DeviceChoice::Saved {
                id: "coreaudio:7".into(),
                name: "USB Mic".into()
            }
        );
        assert_eq!(s.pre_roll, 3.5);
        assert!(!s.hear_video);
        // Nothing set: the default microphone, two seconds, the video's sound on.
        assert_eq!(settings_from(&Default::default()), SoundSettings::default());
        let odd: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(r#"{"pre_roll": 99, "mic": {"id": ""}}"#).unwrap();
        let s = settings_from(&odd);
        assert_eq!(s.pre_roll, 10.0);
        assert_eq!(s.mic, DeviceChoice::Default);
        // The delay for recording: whole milliseconds within its range, none when unset.
        assert_eq!(s.delay_ms, 0.0);
        let delay: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(r#"{"audio_delay_ms": 120.4}"#).unwrap();
        assert_eq!(settings_from(&delay).delay_ms, 120.0);
        let far: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(r#"{"audio_delay_ms": -9000}"#).unwrap();
        assert_eq!(settings_from(&far).delay_ms, record::DELAY_OFFSET_RANGE.0);
    }

    #[test]
    fn replace_or_layer_is_a_setting_like_the_others() {
        // Unset: a take replaces the original, as before the setting existed.
        assert!(settings_from(&Default::default()).take_replace);
        let all: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r#"{"take_replace": false, "hear_video": false, "pre_roll": 0, "tail": "black"}"#,
        )
        .unwrap();
        let s = settings_from(&all);
        assert!(!s.take_replace && !s.hear_video);
        assert_eq!(s.pre_roll, 0.0);
        // Not a yes or no: the default.
        let odd: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(r#"{"take_replace": "no"}"#).unwrap();
        assert!(settings_from(&odd).take_replace);
    }

    fn editor_with_a_take() -> Editor {
        let mut e = super::super::testing::editor();
        e.edl.edit_audio(|a| {
            a.add(AudioClip::new("take.wav", 5.0, 10.0, ClipKind::Recording));
            true
        });
        // No clip is chosen: the sound of the result does not depend on it.
        e.sound.selected = None;
        e.previewing = true;
        e
    }

    #[test]
    fn the_edited_sound_is_attached_to_the_preview_whether_or_not_a_clip_is_chosen() {
        let mut e = editor_with_a_take();
        let timeline = plan_audio(&e).expect("the take changes the sound");
        // Nothing made yet and nothing can be (no ffmpeg or index in a test): the original.
        assert_eq!(e.preview_sound(), PreviewSound::Idle);
        assert!(!e.preview_waiting());
        // The mix of this sound is there: it is attached.
        let mix = PathBuf::from("/cache/mix-1.wav");
        e.sound.preview.ready = Some((timeline.clone(), mix.clone()));
        assert_eq!(e.preview_sound(), PreviewSound::Attach(mix.clone()));
        e.sound.preview.attached = Some((Some(1), mix.clone()));
        assert_eq!(e.preview_sound(), PreviewSound::Idle);
        // The sound is changed while it plays: the old mix plays on until the new one is in,
        // then it is swapped.
        e.edl.edit_audio(|a| a.set_gain(1, 6.0));
        assert_eq!(e.preview_sound(), PreviewSound::Idle);
        let newer = PathBuf::from("/cache/mix-2.wav");
        e.sound.preview.ready = Some((plan_audio(&e).unwrap(), newer.clone()));
        assert_eq!(e.preview_sound(), PreviewSound::Swap(newer.clone()));
        // The preview ends: the video's own track comes back.
        e.sound.preview.attached = Some((Some(1), newer.clone()));
        e.previewing = false;
        assert_eq!(e.preview_sound(), PreviewSound::Detach(Some(1), newer));
        assert!(e.sound.preview.attached.is_none());
    }

    #[test]
    fn a_preview_started_while_the_sound_is_made_waits_for_it() {
        let mut e = editor_with_a_take();
        let timeline = plan_audio(&e).unwrap();
        e.sound.preview.rendering = Some((timeline, CancelFlag::new(), Arc::default()));
        assert_eq!(e.preview_sound(), PreviewSound::Idle);
        assert!(e.preview_waiting());
        // Stopping the preview gives the wait up.
        e.previewing = false;
        e.preview_sound();
        assert!(!e.preview_waiting());
    }

    #[test]
    fn a_sound_that_could_not_be_made_is_not_made_again_nor_waited_for() {
        let mut e = editor_with_a_take();
        e.index = Some(Arc::new(vuna_videoedit::MediaIndex::default()));
        let timeline = plan_audio(&e).unwrap();
        // The take's file counts as there (this test is about a render that fails).
        e.sound.missing_for = Some(e.version);
        // It was being made while the result waited.
        e.sound.preview.rendering = Some((timeline.clone(), CancelFlag::new(), Arc::default()));
        assert_eq!(e.preview_sound(), PreviewSound::Idle);
        assert!(e.preview_waiting());
        let (_, _, slot) = e.sound.preview.rendering.as_ref().unwrap();
        *slot.locked() = Some(Err("amix: option not found".into()));
        e.pick_up_sound();
        assert!(e.sound.preview.rendering.is_none());
        assert!(
            !e.preview_waiting(),
            "the preview plays the video's own sound"
        );
        assert_eq!(
            e.sound.message.as_ref().map(|m| m.0),
            Some(Message::MixFailed)
        );
        // Not started again on the next syncs (it would fail again, for ever).
        for _ in 0..3 {
            assert_eq!(e.preview_sound(), PreviewSound::Idle);
            assert!(e.sound.preview.rendering.is_none());
            assert!(!e.preview_waiting());
        }
        assert!(
            !e.preview_hold(),
            "a new preview does not wait for it either"
        );
        // Asked again (the result played again): tried once more.
        e.sound_retry();
        assert!(e.sound.preview.failed.is_none());
    }

    #[test]
    fn a_missing_clip_file_is_said_and_marked_and_nothing_is_rendered() {
        let mut e = editor_with_a_take();
        e.index = Some(Arc::new(vuna_videoedit::MediaIndex::default()));
        assert_eq!(e.first_missing_clip().as_deref(), Some("take.wav"));
        e.want_preview_mix();
        assert!(e.sound.preview.rendering.is_none(), "ffmpeg is not asked");
        assert_eq!(
            e.sound.message.clone(),
            Some((Message::ClipMissing, "take.wav".to_string()))
        );
        assert!(!e.render_coming());
        let rows = clip_rows(&mut e);
        assert!(rows[0].missing);
        // A file that is there is not missing.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("here.wav"), b"RIFF").unwrap();
        let mut f = super::super::testing::editor_on(dir.path().join("v.mp4"), 60.0);
        f.edl.edit_audio(|a| {
            a.add(AudioClip::new("here.wav", 5.0, 10.0, ClipKind::Imported));
            true
        });
        assert_eq!(f.first_missing_clip(), None);
        assert!(!clip_rows(&mut f)[0].missing);
    }

    #[test]
    fn a_newer_mix_removes_the_one_before_unless_it_plays() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = editor_with_a_take();
        let timeline = plan_audio(&e).unwrap();
        let file = |n: &str| {
            let p = dir.path().join(n);
            std::fs::write(&p, b"RIFF").unwrap();
            p
        };
        let (a, b, c) = (
            file("mix-1-1.wav"),
            file("mix-1-2.wav"),
            file("mix-1-3.wav"),
        );
        e.rendered(timeline.clone(), Ok(a.clone()));
        e.rendered(timeline.clone(), Ok(b.clone()));
        assert!(!a.exists(), "replaced and not playing: removed");
        e.sound.preview.attached = Some((None, b.clone()));
        e.rendered(timeline, Ok(c.clone()));
        assert!(b.exists(), "the one playing stays until it is taken out");
        assert!(c.exists());
    }

    #[test]
    fn recovered_takes_are_added_as_clips_at_the_playhead() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        let mut e = super::super::testing::editor_on(video.clone(), 60.0);
        let take = vuna_videoedit::sidecar::takes_dir(&video).join("take-1.wav");
        e.sound.recovered = vec![vuna_videoedit::sidecar::RecoveredTake {
            path: take,
            secs: 4.0,
        }];
        e.sound.recovered_text = "0:04".into();
        // Something else said meanwhile, and dismissed: the offer stays (its own line).
        e.sound.say(Message::NoSound, "x.txt".into());
        e.sound.say(Message::None, String::new());
        assert!(!e.sound.recovered.is_empty() && !e.sound.recovered_text.is_empty());
        e.add_recovered(12.0);
        let clips = &e.edl.audio().clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].at, 12.0);
        assert_eq!(
            clips[0].file,
            PathBuf::from(".clip.mp4.vuna-edit/takes/take-1.wav"),
            "kept relative to the video"
        );
        assert!(e.sound.recovered.is_empty());
        assert!(e.sound.recovered_text.is_empty(), "the offer goes");
        assert!(e.edl.can_undo());
        // Nothing left to add: nothing happens.
        e.add_recovered(0.0);
        assert_eq!(e.edl.audio().clips.len(), 1);
    }

    #[test]
    fn a_take_that_was_kept_short_or_with_gaps_says_so() {
        let mut e = editor_with_a_take();
        let clip = || AudioClip::new("t2.wav", 2.0, 30.0, ClipKind::Recording);
        finish_take(
            &mut e,
            Ended::Clip {
                clip: clip(),
                warning: Some(record::TakeWarning::Short(RecordError::Backend(
                    "disk full".into(),
                ))),
                gaps: 0.0,
            },
        );
        assert_eq!(
            e.sound.message.as_ref().map(|m| m.0),
            Some(Message::TakeShort)
        );
        finish_take(
            &mut e,
            Ended::Clip {
                clip: clip(),
                warning: None,
                gaps: 0.25,
            },
        );
        assert_eq!(
            e.sound.message.clone(),
            Some((Message::TakeGaps, "0.2".to_string()))
        );
        finish_take(
            &mut e,
            Ended::Clip {
                clip: clip(),
                warning: Some(record::TakeWarning::Device(RecordError::DeviceUnavailable)),
                gaps: 0.0,
            },
        );
        assert_eq!(
            e.sound.message.as_ref().map(|m| m.0),
            Some(Message::Disconnected)
        );
        // Not published: where it is kept is said.
        let kept = RecordError::Io {
            context: "the recording is kept as /v/.take-1.wav.vuna-tmp-9-1".into(),
            source: Arc::new(std::io::Error::other("exists")),
        };
        finish_take(&mut e, Ended::Failed(kept));
        assert_eq!(
            e.sound.message.clone(),
            Some((Message::TakeKept, "/v/.take-1.wav.vuna-tmp-9-1".to_string()))
        );
        assert_eq!(e.edl.audio().clips.len(), 4);
    }

    #[test]
    fn a_file_dropped_on_a_strip_with_no_width_goes_to_the_playhead() {
        assert_eq!(
            drop_time(Some(10.0), 10.0, 0.0, (0.0, 60.0), 7.0, 60.0),
            7.0
        );
        assert_eq!(
            drop_time(Some(110.0), 10.0, 200.0, (0.0, 60.0), 7.0, 60.0),
            30.0
        );
        assert_eq!(
            drop_time(None, 10.0, 200.0, (0.0, 60.0), f64::NAN, 60.0),
            0.0
        );
        assert_eq!(
            drop_time(Some(500.0), 10.0, 200.0, (0.0, 60.0), 99.0, 60.0),
            60.0
        );
    }

    #[test]
    fn clip_bars_are_as_loud_as_the_clip_is_heard_and_old_outlines_go() {
        let mut e = editor_with_a_take();
        let (clip, track) = {
            let c = &e.edl.audio().clips[0];
            (c.id, c.track)
        };
        e.edl
            .edit_audio(|a| a.set_gain(clip, -6.0) | a.set_track_gain(track, 6.0));
        let rows = clip_rows(&mut e);
        assert!((rows[0].gain - 1.0).abs() < 1e-3, "{}", rows[0].gain);
        // An outline of a trim no clip has any more goes.
        e.sound
            .outlines
            .insert((PathBuf::from("/old.wav"), 0, 1), vec![0.5]);
        clip_rows(&mut e);
        assert!(e.sound.outlines.is_empty());
    }

    #[test]
    fn leaving_the_editor_ends_a_drag_in_one_undo_step() {
        let (mut e, ids, _) = editor_with_tracks();
        let steps = e.edl.undo_steps();
        e.press_clip(ids[1], 0, 0.0);
        e.drag_clip(1.5, -1);
        assert!(e.dragging());
        // The editor is left before the release comes.
        e.end_drags();
        assert!(!e.dragging());
        assert_eq!(e.edl.undo_steps(), steps + 1);
        assert!((e.edl.audio().clip(ids[1]).unwrap().at - 21.5).abs() < 1e-9);
        // A volume drag the same way.
        e.sound.volume = Some(VolumeOf::Original);
        e.sound.volume_drag = Some(VolumeDrag { moved: true });
        e.edl.checkpoint_audio();
        e.edl.audio_mut_untracked().set_original_gain(-3.0);
        e.end_drags();
        assert!(e.sound.volume_drag.is_none());
        assert_eq!(e.edl.undo_steps(), steps + 2);
    }

    #[test]
    fn slider_volumes_are_whole_percents_with_100_as_the_sound_as_it_is() {
        assert_eq!(slider_db(100.0), 0.0);
        assert_eq!(slider_db(99.6), 0.0, "whole percents");
        assert!((slider_db(200.0) - 6.0206).abs() < 1e-3);
        assert!((slider_db(50.0) + 6.0206).abs() < 1e-3);
        // Silent is the lowest gain, and the slider cannot go past either end.
        assert_eq!(slider_db(0.0), vuna_videoedit::audio::GAIN_RANGE.0);
        assert_eq!(slider_db(-20.0), slider_db(0.0));
        assert_eq!(slider_db(500.0), slider_db(200.0));
        assert_eq!(slider_db(f64::NAN), 0.0);
    }

    #[test]
    fn errors_have_their_own_words() {
        assert_eq!(
            message_for(&RecordError::NoInputDevice),
            Message::NoMicrophone
        );
        assert_eq!(
            message_for(&RecordError::PermissionDenied),
            Message::PermissionDenied
        );
        assert_eq!(message_for(&RecordError::DeviceBusy), Message::Busy);
        assert_eq!(
            message_for(&RecordError::DeviceNotFound("x".into())),
            Message::SavedMicMissing
        );
        assert_eq!(
            message_for(&RecordError::Backend("?".into())),
            Message::Failed
        );
    }

    /// An editor with two takes on two tracks (the first at 10..15 s on the first track, the
    /// second at 20..23 s on it too: free there) and a third track with one at 11..13 s.
    fn editor_with_tracks() -> (Editor, Vec<u64>, Vec<u64>) {
        let mut e = editor_with_a_take();
        e.previewing = false;
        let mut ids = vec![e.edl.audio().clips[0].id];
        e.edl.edit_audio(|a| {
            ids.push(a.place(
                AudioClip::new("b.wav", 3.0, 20.0, ClipKind::Recording),
                None,
            ));
            ids.push(a.place(
                AudioClip::new("c.wav", 2.0, 11.0, ClipKind::Recording),
                None,
            ));
            true
        });
        let tracks: Vec<u64> = e.edl.audio().tracks.iter().map(|t| t.id).collect();
        assert_eq!(tracks.len(), 2);
        (e, ids, tracks)
    }

    fn track_of(e: &Editor, clip: u64) -> u64 {
        e.edl.audio().clip(clip).unwrap().track
    }

    #[test]
    fn a_clip_dragged_onto_another_lane_moves_there_in_one_undo_step() {
        let (mut e, ids, tracks) = editor_with_tracks();
        let steps = e.edl.undo_steps();
        // The 20 s take, dragged down a lane and a second to the right.
        e.press_clip(ids[1], 0, 0.0);
        e.drag_clip(0.5, 1);
        e.drag_clip(1.0, 1);
        e.release_clip();
        assert_eq!(track_of(&e, ids[1]), tracks[1]);
        assert!((e.edl.audio().clip(ids[1]).unwrap().at - 21.0).abs() < 1e-9);
        assert_eq!(e.edl.undo_steps(), steps + 1);
        assert!(e.edl.undo());
        assert_eq!(track_of(&e, ids[1]), tracks[0]);
        assert_eq!(e.edl.audio().clip(ids[1]).unwrap().at, 20.0);
    }

    #[test]
    fn every_kind_of_change_is_undone_and_redone_in_order_with_the_masks_between() {
        let (mut e, ids, tracks) = editor_with_tracks();
        let start = e.edl.audio().clone();
        // 1. a cut, 2. a mask, 3. a clip dragged onto the other track, 4. a track added,
        // 5. a track's volume, 6. a mask again, 7. a track renamed by a path that does not tell
        // the editor (only the sync notes it), 8. a drag that changed nothing (no step).
        assert!(e.edl.remove_range(30.0, 40.0).is_some());
        e.changed();
        e.masks.add(2.0, 60.0, 1080.0);
        e.masks_changed();
        e.press_clip(ids[1], 0, 0.0);
        e.drag_clip(0.0, 1);
        e.release_clip();
        assert_eq!(track_of(&e, ids[1]), tracks[1]);
        assert!(e.edl.edit_audio(|a| {
            a.add_track(vuna_videoedit::TrackKind::Audio, 0);
            true
        }));
        e.changed();
        assert!(e.edl.edit_audio(|a| a.set_track_gain(tracks[0], -6.0)));
        e.changed();
        e.masks.add(5.0, 60.0, 1080.0);
        e.masks_changed();
        assert!(e.edl.edit_audio(|a| a.rename_track(tracks[1], "Music")));
        e.note_edl_steps();
        let row = e.edl.audio().track_index(track_of(&e, ids[0])).unwrap() as i32;
        e.press_clip(ids[0], 0, 0.0);
        e.drag_clip(0.0, row);
        e.release_clip();
        e.note_edl_steps();
        let end = (e.edl.audio().clone(), e.masks.list().to_vec());

        let gain = |e: &Editor| e.edl.audio().track(tracks[0]).unwrap().gain_db;
        // Undo, newest first.
        assert!(e.undo_step());
        assert_eq!(
            e.edl.audio().track(tracks[1]).unwrap().name,
            "",
            "the rename"
        );
        assert!(e.undo_step());
        assert_eq!(e.masks.list().len(), 1, "the second mask");
        assert!(e.undo_step());
        assert_eq!(gain(&e), 0.0, "the volume");
        assert!(e.undo_step());
        assert_eq!(e.edl.audio().tracks.len(), 2, "the added track");
        assert!(e.undo_step());
        assert_eq!(track_of(&e, ids[1]), tracks[0], "the drag to another track");
        assert!(e.undo_step());
        assert!(e.masks.is_empty(), "the first mask");
        assert!(e.edl.is_modified(), "the cut is still there");
        assert!(e.undo_step());
        assert!(!e.edl.is_modified(), "the cut");
        assert_eq!(*e.edl.audio(), start);
        // Redo, oldest first, back to where it was.
        for _ in 0..7 {
            assert!(e.redo_step());
        }
        assert!(!e.redo_step(), "nothing more to redo");
        assert_eq!((e.edl.audio().clone(), e.masks.list().to_vec()), end);
        // A new change after an undo ends the redo of both lists.
        assert!(e.undo_step());
        assert!(e.edl.edit_audio(|a| a.set_track_gain(tracks[0], 3.0)));
        e.changed();
        assert!(!e.masks.can_redo_any() && !e.redo_step());
    }

    #[test]
    fn the_volume_popovers_mute_is_its_own_sounds_and_one_undo_step() {
        let (mut e, ids, tracks) = editor_with_tracks();
        for target in [
            VolumeOf::Original,
            VolumeOf::Clip(ids[0]),
            VolumeOf::Track(tracks[1]),
        ] {
            assert!(!muted_of(&e, target));
            let steps = e.edl.undo_steps();
            assert!(e.edl.edit_audio(|a| toggle_mute(a, target)));
            assert!(muted_of(&e, target), "{target:?}");
            assert_eq!(e.edl.undo_steps(), steps + 1);
            // Only that one: the others stay as they were.
            let others = [
                VolumeOf::Original,
                VolumeOf::Clip(ids[0]),
                VolumeOf::Track(tracks[1]),
            ]
            .into_iter()
            .filter(|t| *t != target && !muted_of(&e, *t))
            .count();
            assert_eq!(others, 2);
            assert!(e.edl.undo());
            assert!(!muted_of(&e, target));
        }
    }

    #[test]
    fn a_drag_below_the_last_lane_makes_a_track_and_one_left_empty_goes_again() {
        let (mut e, ids, tracks) = editor_with_tracks();
        let steps = e.edl.undo_steps();
        e.press_clip(ids[2], 0, 0.0);
        e.drag_clip(0.0, 5);
        assert_eq!(e.edl.audio().tracks.len(), 3, "a new track below the last");
        let made = e.edl.audio().tracks[2].id;
        assert_eq!(track_of(&e, ids[2]), made);
        // Further down: still that track, not one more.
        e.drag_clip(0.0, 7);
        assert_eq!(e.edl.audio().tracks.len(), 3);
        // Back up to where it was, and let go: nothing happened.
        e.drag_clip(0.0, 1);
        e.release_clip();
        assert_eq!(track_of(&e, ids[2]), tracks[1]);
        assert_eq!(
            e.edl.audio().tracks.len(),
            2,
            "the empty track made by the drag went"
        );
        assert_eq!(
            e.edl.undo_steps(),
            steps,
            "no undo step for a drag that changed nothing"
        );
        // Left on the new track, it stays there in one step.
        e.press_clip(ids[2], 0, 0.0);
        e.drag_clip(0.0, 2);
        e.release_clip();
        assert_eq!(e.edl.audio().tracks.len(), 3);
        assert_eq!(e.edl.undo_steps(), steps + 1);
        assert!(e.edl.undo());
        assert_eq!(e.edl.audio().tracks.len(), 2);
    }

    #[test]
    fn a_clip_dropped_over_another_of_its_new_track_is_the_one_heard() {
        let (mut e, ids, _) = editor_with_tracks();
        // The 11..13 s take dragged onto the first lane, over the 10..15 s one.
        e.press_clip(ids[2], 0, 0.0);
        e.drag_clip(0.0, 0);
        e.release_clip();
        let a = e.edl.audio();
        assert_eq!(a.clips.last().unwrap().id, ids[2], "raised");
        let first = a.position(ids[0]).unwrap();
        assert_eq!(a.covered(first), vec![(11.0, 13.0)]);
        // Moved and put back exactly: no step.
        let steps = e.edl.undo_steps();
        e.press_clip(ids[1], 0, 0.0);
        e.drag_clip(2.0, -1);
        e.drag_clip(0.0, -1);
        e.release_clip();
        assert_eq!(e.edl.undo_steps(), steps);
    }
}
