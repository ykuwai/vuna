//! The editor's sound: the clips under the picture (recorded takes and dropped files), the
//! original sound's mute, recording a take over the dragged range, and hearing the edited sound
//! when the result plays.
//!
//! The clips live in the edit list's [`vuna_videoedit::AudioTimeline`], so they share its undo
//! history and are remembered in the sidecar with the cuts. A drag on a clip takes one undo step
//! when it starts and changes the timeline without steps while it moves.
//!
//! This module keeps the sound's state and hands it to the window; the clips' drags, the
//! preview's mix, the take and the volume popover are its children.

/// Dragging, trimming and deleting the clips; files dropped on the band.
mod clips;
/// The sound fixes panel: compressor, noise, plosives, clipping.
mod fx;
/// The mix the preview plays.
mod preview;
/// Recording a take, and the microphone's settings.
mod take;
/// The volume popover.
mod volume;
pub(super) use clips::*;
pub(super) use fx::{FxOf, FxPanel};
pub(super) use preview::*;
pub(super) use take::*;
pub(super) use volume::*;

use super::mictest::{self, MicTest};
use super::record::{self, Ended, PlayerStep, Recording};
use super::settings::Settings;
use super::{Editor, find_tools};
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
    AudioClip, AudioTimeline, CancelFlag, ClipKind, ClipMode, GainRegion, Lane, MAX_PERCENT, Peaks,
    percent_to_db,
};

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

/// A clip file's peaks, read once per file.
enum PeakLoad {
    Loading,
    Ready(Arc<Peaks>),
    None,
}

/// Dropped files whose length is being read: (file, where, its length or none).
type Imports = Arc<Mutex<Vec<(PathBuf, f64, Option<f64>)>>>;

/// The sound of one editor.
#[derive(Default)]
pub(super) struct Sound {
    pub selected: Option<u64>,
    drag: Option<Drag>,
    /// Whose volume the popover shows.
    pub volume: Option<VolumeOf>,
    /// The sound fixes panel.
    pub(super) fx: FxPanel,
    /// The track the next take goes to (`None`: the first free one, or a new one).
    pub armed: Option<u64>,
    /// The track made when a take began that had no track to go to: the take is placed on it,
    /// and it goes again if the take leaves nothing.
    pub(super) take_track: Option<u64>,
    /// The microphone test before a take.
    pub mic: MicTest,
    /// The meter of a running take.
    rec_meter: MeterDisplay,
    /// The running take's sound as it comes in, drawn growing on its track.
    live: LiveWave,
    /// The chosen gain region, and one made for the popover of a range that is not changed
    /// yet (it goes again if it is left so, see `settle_new_region`).
    pub region: Option<u64>,
    pub(super) new_region: Option<u64>,
    /// The sound lane the user last pressed on (its header, its row of the strip, a clip or a
    /// region on it, its arm button): `Some(None)` the Original. "Volume of this part" goes there
    /// (see `Editor::range_lane`).
    pub(super) last_lane: Option<Lane>,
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
        // The volume slider is not brought back at its old place when the tab is in front again.
        if self.volume.take().is_some() {
            self.stamp += 1;
        }
        // Nor the sound fixes panel.
        if self.fx.target.take().is_some() {
            self.stamp += 1;
        }
        self.fx.reset();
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
        self.fx.target = None;
        self.fx.reset();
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

/// The edit's sound with absolute file paths, for the planner, when it changes anything, or when
/// the timeline runs on past the end of the video (an overlay does): the sound is then made
/// again to run on too, so the preview plays through that tail.
pub(super) fn plan_audio(e: &Editor) -> Option<AudioTimeline> {
    let a = e.edl.audio();
    (a.changes_sound() || e.edl.tail() > 0.0).then(|| {
        let mut t = a.sound_only().resolved(&e.dir());
        t.run_to = if e.edl.tail() > 0.0 {
            e.edl.timeline_end()
        } else {
            0.0
        };
        t
    })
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
        let dir = self.dir();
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
    let dir = e.dir();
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
            // On the video's own scale: the same height means the same loudness. (A recording
            // made loud and the video's quiet sound would otherwise both fill their lanes.)
            let mut bars = outline.unwrap_or_default();
            if let (Some(video), Some(PeakLoad::Ready(own))) = (
                e.strip.wave.peaks.as_deref(),
                e.sound.peaks.get(&file).map(|p| match &*p.locked() {
                    PeakLoad::Ready(p) => PeakLoad::Ready(p.clone()),
                    PeakLoad::Loading => PeakLoad::Loading,
                    PeakLoad::None => PeakLoad::None,
                }),
            ) {
                let k = own.bar_factor(video);
                bars.iter_mut().for_each(|v| *v *= k);
            }
            // Scaled where a region of its track turns it down or up (none in a silent one).
            under_regions(
                &mut bars,
                (c.at, c.end()),
                audio.regions(Some(c.track)),
                f32::INFINITY,
            );
            // The bars are as loud as the clip is heard: its own volume and its track's.
            let track_db = audio.track(c.track).map_or(0.0, |t| t.gain_db);
            let missing = missing.contains(&file);
            EditClip {
                id: c.id as i32,
                start: c.at as f32,
                end: c.end() as f32,
                muted: c.muted,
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

/// How the regions of a lane change its sound at `t`: the factor of the amplitude (1 outside
/// them), `None` in a silent one.
pub(super) fn region_factor(regions: &[GainRegion], t: f64) -> Option<f32> {
    match regions.iter().find(|r| t >= r.start && t < r.end) {
        Some(r) if r.silent() => None,
        Some(r) => Some(10f32.powf(r.gain_db as f32 / 20.0)),
        None => Some(1.0),
    }
}

/// `bars` spread evenly over `span` (seconds of the lane) as the lane's `regions` make them
/// sound: each scaled by the region at its middle and kept at most `top`, -1 (no bar drawn) in
/// a silent region.
pub(super) fn under_regions(bars: &mut [f32], span: (f64, f64), regions: &[GainRegion], top: f32) {
    if regions.is_empty() || bars.is_empty() {
        return;
    }
    let step = (span.1 - span.0) / bars.len() as f64;
    for (i, v) in bars.iter_mut().enumerate() {
        let t = span.0 + (i as f64 + 0.5) * step;
        *v = region_factor(regions, t).map_or(-1.0, |f| (*v * f).min(top));
    }
}

/// What the waveform's drawing depends on in a lane's regions.
pub(super) fn regions_key(regions: &[GainRegion]) -> u64 {
    regions.iter().fold(regions.len() as u64, |k, r| {
        [
            r.start.to_bits(),
            r.end.to_bits(),
            r.gain_db.to_bits(),
            u64::from(r.muted),
        ]
        .iter()
        .fold(k, |k, v| k.wrapping_mul(1_000_003).wrapping_add(*v))
    })
}

/// A number the window can say: what changed in the sound since the last push.
pub(super) fn generation(e: &Editor) -> u64 {
    let ready = e
        .sound
        .peaks
        .values()
        .filter(|p| matches!(*p.locked(), PeakLoad::Ready(_)))
        .count() as u64;
    // The clips' bars are drawn on the video's scale: they change when its peaks come in.
    let video = u64::from(e.strip.wave.peaks.is_some());
    e.sound
        .stamp
        .wrapping_mul(31)
        .wrapping_add(ready)
        .wrapping_add(video << 40)
}

/// How often the growing take gets a new bar (and the window a new picture of it).
const LIVE_STEP: Duration = Duration::from_millis(50);
/// The most bars the growing take is drawn with: older ones are joined two by two.
const LIVE_BARS: usize = 400;

/// The level of a take while it records: one reading per [`LIVE_STEP`] (the loudest of the
/// meter's readings in it), drawn as at most [`LIVE_BARS`] bars (neighbours joined, the loudest
/// kept).
#[derive(Default)]
pub(super) struct LiveWave {
    steps: Vec<f32>,
    /// The loudest reading since the last step, and when the last step ended.
    peak: f32,
    last: Option<Instant>,
    /// The track row the take goes to.
    row: i32,
}

impl LiveWave {
    /// A reading of the meter at `now`: `true` when a step was added (time to draw).
    pub(super) fn push(&mut self, level: f32, now: Instant) -> bool {
        self.peak = self.peak.max(level);
        let Some(last) = self.last else {
            self.last = Some(now);
            return false;
        };
        if now.duration_since(last) < LIVE_STEP {
            return false;
        }
        self.last = Some(now);
        self.steps
            .push(std::mem::take(&mut self.peak).clamp(0.0, 1.0));
        true
    }

    /// How many steps a bar holds: a power of two, so the bars already drawn are joined in pairs
    /// when there are too many and never regrouped at each new step (that shook the whole take).
    fn per(&self) -> usize {
        self.steps
            .len()
            .div_ceil(LIVE_BARS)
            .max(1)
            .next_power_of_two()
    }

    /// The time the bars cover, seconds: a whole number of bars, so each keeps its width and
    /// place while the take grows.
    pub(super) fn covered_secs(&self) -> f64 {
        let per = self.per();
        (self.steps.len().div_ceil(per) * per) as f64 * LIVE_STEP.as_secs_f64()
    }

    /// The bars to draw.
    pub(super) fn bars(&self) -> Vec<f32> {
        let per = self.per();
        self.steps
            .chunks(per)
            .map(|c| c.iter().fold(0f32, |m, v| m.max(*v)))
            .collect()
    }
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
            st.set_rec_run_up(r.pre_roll as f32);
            // How long the take runs, from the start of its range.
            let elapsed = r.timeline_at(now).map_or(0.0, |t| (t - r.range.0).max(0.0));
            let text = vuna_core::Clock(elapsed).to_string();
            if st.get_rec_elapsed() != text.as_str() {
                st.set_rec_elapsed(text.into());
            }
            let level = r.level();
            e.sound.rec_meter.update(level, now);
            // The take grows on its track from the start of its range.
            let recording = r.stage(now) == 2;
            if recording && e.sound.live.last.is_none() {
                let a = e.edl.audio();
                let end = if r.range.1.is_finite() {
                    r.range.1
                } else {
                    r.range.0 + 1.0
                };
                let mut id = e
                    .sound
                    .armed
                    .filter(|&id| a.track(id).is_some())
                    .or_else(|| a.free_track(r.range.0, end));
                // Nothing to go to: the take's track is made now, so it grows on a track of its
                // own from the start instead of on the row for a new one.
                if id.is_none() {
                    let made = e
                        .edl
                        .untracked()
                        .audio
                        .add_track(vuna_videoedit::TrackKind::Voice, usize::MAX);
                    e.sound.take_track = Some(made);
                    e.version += 1;
                    e.sound.stamp += 1;
                    id = Some(made);
                }
                let a = e.edl.audio();
                e.sound.live.row = id
                    .and_then(|id| a.track_index(id))
                    .unwrap_or(a.tracks.len()) as i32;
            }
            if recording && e.sound.live.push(e.sound.rec_meter.bar(), now) {
                // Over exactly the bars drawn, so none of them moves as the take grows.
                let end = r.range.0 + e.sound.live.covered_secs();
                st.set_live_on(true);
                st.set_live_row(e.sound.live.row);
                st.set_live_start(r.range.0 as f32);
                st.set_live_end(end as f32);
                st.set_live_bars(ModelRc::new(VecModel::from(e.sound.live.bars())));
            }
            st.set_rec_level(e.sound.rec_meter.bar());
            st.set_rec_hold(e.sound.rec_meter.hold());
            st.set_rec_clip(e.sound.rec_meter.clipping(now));
            st.set_rec_hear(r.hear_video);
        }
        None => {
            // The take became a clip (or nothing): the growing one goes.
            if st.get_live_on() {
                st.set_live_on(false);
                st.set_live_bars(ModelRc::default());
            }
            e.sound.live = LiveWave::default();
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
    // (The panel of the sound fixes shows the progress of its reading on every sync.)
    if models || e.sound.fx.target.is_some() {
        fx::push(e, ui);
    }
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
        Some(VolumeOf::Region(id)) => a.region(id).is_none(),
        _ => false,
    };
    if e.sound.region.is_some_and(|id| a.region(id).is_none()) {
        e.sound.region = None;
    }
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
        Some(VolumeOf::Region(id)) => {
            st.set_volume_target(-4);
            st.set_volume_track(id as i32);
        }
        None => st.set_volume_target(-2),
    }
    if let Some(t) = e.sound.volume {
        st.set_volume_db(volume_of(e, t) as f32);
        st.set_volume_muted(muted_of(e, t));
    }
    let a = e.edl.audio();
    // The parts of the lanes turned down or up: row -1 the Original, else the track's.
    let chosen_region = e.sound.region;
    let regions: Vec<crate::EditRegion> = std::iter::once((None, -1))
        .chain(
            a.tracks
                .iter()
                .enumerate()
                .map(|(i, t)| (Some(t.id), i as i32)),
        )
        .flat_map(|(lane, row)| {
            a.regions(lane).iter().map(move |r| crate::EditRegion {
                id: r.id as i32,
                row,
                start: r.start as f32,
                end: r.end as f32,
                db: r.gain_db as f32,
                muted: r.silent(),
                selected: chosen_region == Some(r.id),
            })
        })
        .collect();
    st.set_regions(ModelRc::new(VecModel::from(regions)));
    // Where "Volume of this part" puts its region: the row of that track, -1 the Original.
    let range_row = e
        .range_lane()
        .and_then(|id| a.track_index(id))
        .map_or(-1, |r| r as i32);
    st.set_range_lane(range_row);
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
        let tracks = self.state().tracks.clone();
        let weak = self.ui.clone();
        // Mix files the player held a moment ago may go now.
        super::preview_files::retry();
        let Some(e) = self.front_editor_mut() else {
            return;
        };
        // The edited sound that plays may have been taken off the player under the editor.
        let reselect = e.keep_mix(&tracks);
        let was_waiting = e.sound.preview.waiting;
        e.pick_up_sound();
        e.pick_up_fx();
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
                e.sound.preview.attached_timeline = e.mix_timeline_of(&file);
                e.sound.preview.live = None;
                e.sound.preview.attached = Some((restore_aid, file.clone()));
                e.sound.preview.attached_at = Some(Instant::now());
                attach = Some(Some(file));
                if e.sound.preview.waiting {
                    e.sound.preview.waiting = false;
                    e.preview.since = Some((Instant::now(), false));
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
                e.sound.preview.attached_timeline = e.mix_timeline_of(&file);
                e.sound.preview.live = None;
                e.sound.preview.attached = Some((original, file.clone()));
                e.sound.preview.attached_at = Some(Instant::now());
                attach = Some(Some(file));
            }
            PreviewSound::Idle
                if was_waiting
                    && !e.sound.preview.waiting
                    && e.preview.on
                    && e.sound.preview.attached.is_none() =>
            {
                // The sound it waited for cannot be made: the result plays with the video's
                // own sound rather than not at all.
                e.preview.since = Some((Instant::now(), false));
                play = previewing_paused;
            }
            PreviewSound::Idle => {}
            PreviewSound::Detach(original, file) => {
                e.sound.preview.live = None;
                e.sound.preview.attached_timeline = None;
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
        if let Some(id) = reselect {
            self.apply(PlayerCommand::SetAudio(vuna_core::TrackSelection::Id(id)));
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
        // A part of the sound turned by the volume slider is heard at once, before the mix
        // that holds it is made.
        if let Some(e) = self.front_editor_mut() {
            let want = preview::live_filter(e.sound.preview.live);
            if want != e.sound.preview.live_sent {
                e.sound.preview.live_sent = want.clone();
                self.tab().set_audio_filter(&want);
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

    fn with_sound(&mut self, f: impl FnOnce(&mut Editor)) {
        if let Some(e) = self.front_editor_mut() {
            f(e);
            e.pushed.forget();
        }
        self.video_edit_sync();
    }

    /// As `with_sound`, for what changes the clips: nothing while a take records (the timeline
    /// is the take's then), as `with_tracks` does for the tracks.
    fn with_clips(&mut self, f: impl FnOnce(&mut Editor)) {
        if self.front_editor().is_some_and(|e| e.sound.recording()) {
            return;
        }
        self.with_sound(f);
    }
}

/// Connects the sound's callbacks of a window.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<VideoSoundState>();
    push_settings(ui);
    on!(app, st.on_clip_press, |a, id, edge, t| a.clip_press(
        id,
        edge,
        f64::from(t)
    ));
    on!(app, st.on_clip_drag, |a, t, row| a
        .clip_drag(f64::from(t), row));
    on!(app, st.on_clip_release, |a| a.clip_release());
    on!(app, st.on_clip_set_replace, |a, on| a.clip_set_replace(on));
    on!(app, st.on_clip_delete, |a| a.with_clips(|e| {
        e.delete_selected_clip();
    }));
    on!(app, st.on_show_volume, |a, kind, id| {
        a.open_volume_of(match kind {
            0 => VolumeOf::Original,
            1 => VolumeOf::Clip(id.max(0) as u64),
            3 => VolumeOf::Region(id.max(0) as u64),
            _ => VolumeOf::Track(id.max(0) as u64),
        })
    });
    on!(app, st.on_range_volume, |a| a.range_volume());
    on!(app, st.on_head_press, |a, lane| a.head_press(lane));
    on!(app, st.on_lane_touched, |a, lane| a.lane_touched(lane));
    on!(app, st.on_region_press, |a, id| a
        .region_press(id.max(0) as u64));
    on!(app, st.on_region_span, |a, id, s, e| a.region_span_to(
        id.max(0) as u64,
        f64::from(s),
        f64::from(e)
    ));
    on!(app, st.on_close_volume, |a| a.close_volume());
    on!(app, st.on_volume_begin, |a| a.volume_begin());
    on!(app, st.on_volume_set, |a, percent| a
        .volume_set(f64::from(percent)));
    on!(app, st.on_volume_end, |a| a.volume_end());
    on!(app, st.on_volume_reset, |a| a.volume_reset());
    on!(app, st.on_volume_mute, |a| a.volume_mute());
    on!(app, st.on_fx_open, |a| a.fx_open_for_volume());
    let fx = ui.global::<crate::SoundFxState>();
    on!(app, fx.on_close, |a| a.fx_closed());
    on!(app, fx.on_toggle, |a, section, on| a
        .fx_toggled(section, on));
    on!(app, fx.on_set, |a, which, v, done| a.fx_changed(
        which,
        f64::from(v),
        done
    ));
    on!(app, fx.on_preset, |a, i| a.fx_preset_chosen(i));
    on!(app, fx.on_rescan, |a| a.fx_rescan());
    on!(app, fx.on_noise_auto, |a| a.fx_noise_auto());
    on!(app, fx.on_noise_from_range, |a| a.fx_noise_range());
    on!(app, st.on_record, |a| a.video_edit_record());
    on!(app, st.on_add_sound, |a| a.video_edit_add_sound());
    on!(app, st.on_stop_recording, |a| {
        a.video_edit_stop_recording();
    });
    on!(app, st.on_set_take_replace, |a, on| a.set_take_replace(on));
    on!(app, st.on_set_hear_video, |a, on| a.set_hear_video(on));
    on!(app, st.on_set_delay_ms, |a, ms| a.set_delay_ms(ms));
    on!(app, st.on_set_loudest, |a, on| a.set_loudest(on));
    on!(app, st.on_add_recovered, |a| a.video_edit_add_recovered());
    on!(app, st.on_open_settings, |a| {
        a.show_mics();
        a.list_mics();
        // The meter starts with the sheet when the microphone may be used without asking.
        if vuna_record::microphone_permission() != vuna_record::MicPermission::NotDetermined {
            a.mic_test(true);
        }
        // The other panels close.
        a.video_edit_sync();
    });
    on!(app, st.on_panel_opened, |a| a.video_edit_sync());
    on!(app, st.on_mics_ready, |a| a.show_mics());
    on!(app, st.on_mic_test, |a, on| a.mic_test(on));
    on!(app, st.on_choose_mic, |a, row| a.choose_mic(row));
    on!(app, st.on_dismiss_message, |a| {
        a.with_sound(|e| e.sound.say(Message::None, String::new()));
    });
}

#[cfg(test)]
mod preview_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Back in front later, the tab's editor shows no volume slider it had open before.
    #[test]
    fn leaving_puts_the_volume_slider_away() {
        let mut s = Sound::new();
        s.volume = Some(VolumeOf::Original);
        let stamp = s.stamp;
        s.leave();
        assert!(s.volume.is_none());
        assert_ne!(s.stamp, stamp, "the window is told");
    }

    fn editor_with_a_take() -> Editor {
        let mut e = super::super::testing::editor();
        e.edl.edit_audio(|a| {
            a.add(AudioClip::new("take.wav", 5.0, 10.0, ClipKind::Recording));
            true
        });
        // No clip is chosen: the sound of the result does not depend on it.
        e.sound.selected = None;
        e.preview.on = true;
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
        e.preview.on = false;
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
        e.preview.on = false;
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
        e.edl.checkpoint();
        e.edl.untracked().audio.set_original_gain(-3.0);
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
        // The one that is easy to get wrong: a saved microphone that is not there.
        assert_eq!(
            message_for(&RecordError::DeviceNotFound("x".into())),
            Message::SavedMicMissing
        );
    }

    /// An editor with two takes on two tracks (the first at 10..15 s on the first track, the
    /// second at 20..23 s on it too: free there) and a third track with one at 11..13 s.
    fn editor_with_tracks() -> (Editor, Vec<u64>, Vec<u64>) {
        let mut e = editor_with_a_take();
        e.preview.on = false;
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
    fn every_kind_of_change_is_undone_and_redone_in_order_with_the_masks_between() {
        let (mut e, ids, tracks) = editor_with_tracks();
        let start = e.edl.audio().clone();
        // 1. a cut, 2. a mask, 3. a clip dragged onto the other track, 4. a track added,
        // 5. a track's volume, 6. a mask again, 7. a track renamed, 8. a drag that changed
        // nothing (no step).
        assert!(e.edl.remove_range(30.0, 40.0).is_some());
        e.changed();
        e.add_mask(2.0);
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
        e.add_mask(5.0);
        assert!(e.edl.edit_audio(|a| a.rename_track(tracks[1], "Music")));
        let row = e.edl.audio().track_index(track_of(&e, ids[0])).unwrap() as i32;
        e.press_clip(ids[0], 0, 0.0);
        e.drag_clip(0.0, row);
        e.release_clip();
        let end = (e.edl.audio().clone(), e.edl.masks().to_vec());

        let gain = |e: &Editor| e.edl.audio().track(tracks[0]).unwrap().gain_db;
        // Undo, newest first.
        assert!(e.undo_step());
        assert_eq!(
            e.edl.audio().track(tracks[1]).unwrap().name,
            "",
            "the rename"
        );
        assert!(e.undo_step());
        assert_eq!(e.edl.masks().len(), 1, "the second mask");
        assert!(e.undo_step());
        assert_eq!(gain(&e), 0.0, "the volume");
        assert!(e.undo_step());
        assert_eq!(e.edl.audio().tracks.len(), 2, "the added track");
        assert!(e.undo_step());
        assert_eq!(track_of(&e, ids[1]), tracks[0], "the drag to another track");
        assert!(e.undo_step());
        assert!(e.edl.masks().is_empty(), "the first mask");
        assert!(e.edl.is_modified(), "the cut is still there");
        assert!(e.undo_step());
        assert!(!e.edl.is_modified(), "the cut");
        assert_eq!(*e.edl.audio(), start);
        // Redo, oldest first, back to where it was.
        for _ in 0..7 {
            assert!(e.redo_step());
        }
        assert!(!e.redo_step(), "nothing more to redo");
        assert_eq!((e.edl.audio().clone(), e.edl.masks().to_vec()), end);
        // A new change after an undo ends the redo.
        assert!(e.undo_step());
        assert!(e.edl.edit_audio(|a| a.set_track_gain(tracks[0], 3.0)));
        e.changed();
        assert!(!e.redo_step());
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

#[cfg(test)]
mod live_tests {
    use super::*;

    #[test]
    fn the_growing_take_gets_a_bar_per_step_and_stays_small() {
        let mut w = LiveWave::default();
        let t0 = Instant::now();
        assert!(!w.push(0.2, t0), "the first reading only starts the clock");
        // Readings between steps count for the next bar (its loudest).
        assert!(!w.push(0.9, t0 + Duration::from_millis(20)));
        assert!(w.push(0.1, t0 + LIVE_STEP));
        assert_eq!(w.bars(), vec![0.9]);
        // Ten minutes at 20 bars a second: never more than LIVE_BARS, the loud one kept.
        let mut t = t0 + LIVE_STEP;
        for i in 0..12_000 {
            t += LIVE_STEP;
            w.push(if i == 5000 { 1.0 } else { 0.3 }, t);
        }
        assert!(
            w.bars().len() <= LIVE_BARS && w.bars().len() > LIVE_BARS / 2,
            "{}",
            w.bars().len()
        );
        assert!(w.bars().contains(&1.0));
        // Bars are joined in pairs, never regrouped: the first bar covers a power of two steps.
        assert!(((w.covered_secs() / LIVE_STEP.as_secs_f64()).round() as usize).is_multiple_of(32));
        assert!(w.bars().iter().all(|b| (0.0..=1.0).contains(b)));
    }
}
