//! The sound fixes panel (`soundfx.slint`): compressor, noise reduction, plosives and clipping
//! for the original sound or a clip. The settings live in the edit list ([`AudioFx`]), so they
//! share its undo and are remembered with the cuts; this module reads the sound on a worker for
//! the places to fix (clipped samples, plosives, the quiet stretch whose level is the noise),
//! turns the panel's controls into settings, and tells the window what to show and where on the
//! strip the places are.
//!
//! A slider takes one undo step, when it is let go (the mix is made again then, not while it
//! moves: hearing it takes a render).

use super::*;
use crate::{EditMark, SoundFxState};
use vuna_videoedit::fx::{
    AudioFx, Compressor, CompressorPreset, Declip, Denoise, MAX_POPS, PopFix, Span,
};
use vuna_videoedit::scan::{AudioScan, DEFAULT_SENSITIVITY};

/// Whose sound the panel is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::edit_host::video) enum FxOf {
    Original,
    Clip(u64),
}

/// A reading of a sound on a worker.
struct ScanJob {
    target: FxOf,
    state: Arc<Mutex<ScanState>>,
    cancel: CancelFlag,
}

enum ScanState {
    /// Seconds read so far.
    Running(f64),
    Done(Option<Box<AudioScan>>),
    Failed,
}

/// The panel's state.
pub(in crate::edit_host::video) struct FxPanel {
    pub target: Option<FxOf>,
    scan: Option<(FxOf, Arc<AudioScan>)>,
    job: Option<ScanJob>,
    /// How sure the search for plosives is (0 to 1).
    sensitivity: f64,
    failed: bool,
    /// The sections that wait for the reading to put their places in.
    pub(in crate::edit_host::video) waiting: [bool; 3],
    /// Where the noise level came from: 0 not measured, 1 found by itself, 2 the user's range.
    noise_source: i32,
}

impl Default for FxPanel {
    fn default() -> Self {
        FxPanel {
            target: None,
            scan: None,
            job: None,
            sensitivity: DEFAULT_SENSITIVITY,
            failed: false,
            waiting: [false; 3],
            noise_source: 0,
        }
    }
}

impl FxPanel {
    /// Everything about a sound that is not the one now meant goes: the reading, the one under
    /// way, the sections that waited for it.
    pub(in crate::edit_host::video) fn reset(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.cancel();
        }
        self.scan = None;
        self.waiting = [false; 3];
        self.failed = false;
        self.noise_source = 0;
    }
}

impl Drop for FxPanel {
    fn drop(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.cancel();
        }
    }
}

/// The sections of the panel, as `SoundFxState.toggle` numbers them.
const CLIPPING: i32 = 0;
const PLOSIVES: i32 = 1;
const NOISE: i32 = 2;
const COMPRESSOR: i32 = 3;

/// The controls of `SoundFxState.set`.
mod field {
    pub const THRESHOLD: i32 = 0;
    pub const RATIO: i32 = 1;
    pub const ATTACK: i32 = 2;
    pub const RELEASE: i32 = 3;
    pub const MAKEUP: i32 = 4;
    pub const LIMITER: i32 = 5;
    pub const NOISE_AMOUNT: i32 = 10;
    pub const NOISE_FLOOR: i32 = 11;
    pub const NOISE_FOLLOW: i32 = 12;
    pub const POP_CUTOFF: i32 = 20;
    pub const POP_SENSITIVITY: i32 = 21;
    pub const POP_DEPTH: i32 = 22;
    pub const FADE_IN: i32 = 30;
    pub const FADE_OUT: i32 = 31;
}

impl Editor {
    /// The fixes of `target` as they are now.
    pub(in crate::edit_host::video) fn fx_get(&self, target: FxOf) -> Option<AudioFx> {
        let a = self.edl.audio();
        match target {
            FxOf::Original => Some(a.original.fx.clone()),
            FxOf::Clip(id) => a.clip(id).map(|c| c.fx.clone()),
        }
    }

    /// The fades of `target`: in, out, seconds.
    pub(in crate::edit_host::video) fn fades_of(&self, target: FxOf) -> (f64, f64) {
        let a = self.edl.audio();
        match target {
            FxOf::Original => (a.original.fade_in, a.original.fade_out),
            FxOf::Clip(id) => a.clip(id).map_or((0.0, 0.0), |c| (c.fade_in, c.fade_out)),
        }
    }

    /// Sets one of the fades of `target` (in when `fade_in`), as one undo step.
    pub(in crate::edit_host::video) fn set_fade(
        &mut self,
        target: FxOf,
        fade_in: bool,
        secs: f64,
    ) -> bool {
        let (i, o) = self.fades_of(target);
        let (i, o) = if fade_in { (secs, o) } else { (i, secs) };
        let done = self.edl.edit_audio(|a| match target {
            FxOf::Original => a.set_original_fades(i, o),
            FxOf::Clip(id) => a.set_clip_fades(id, i, o),
        });
        if done {
            self.changed_keeping_range();
            self.sound.stamp += 1;
        }
        done
    }

    /// Changes the fixes of `target` as one undo step. `true` when something changed.
    fn fx_edit(&mut self, target: FxOf, f: impl FnOnce(&mut AudioFx)) -> bool {
        let Some(mut fx) = self.fx_get(target) else {
            return false;
        };
        f(&mut fx);
        let done = self.edl.edit_audio(|a| match target {
            FxOf::Original => a.set_original_fx(fx),
            FxOf::Clip(id) => a.set_clip_fx(id, fx),
        });
        if done {
            self.changed_keeping_range();
        }
        self.sound.stamp += 1;
        done
    }

    /// The name the panel shows on top.
    fn fx_title(&self, target: FxOf) -> String {
        match target {
            FxOf::Original => String::new(),
            FxOf::Clip(id) => {
                let a = self.edl.audio();
                a.clip(id)
                    .and_then(|c| c.file.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            }
        }
    }

    /// Starts reading the sound of `target` unless that is done or under way.
    fn fx_scan(&mut self, target: FxOf, force: bool) {
        if !force
            && self
                .sound
                .fx
                .scan
                .as_ref()
                .is_some_and(|(t, _)| *t == target)
        {
            return;
        }
        if self
            .sound
            .fx
            .job
            .as_ref()
            .is_some_and(|j| j.target == target)
        {
            return;
        }
        if let Some(j) = self.sound.fx.job.take() {
            j.cancel.cancel();
        }
        self.sound.fx.failed = false;
        let Some(index) = self.index.clone() else {
            return;
        };
        let (path, map, start) = match target {
            FxOf::Original => {
                let Some(pos) = vuna_videoedit::plan::first_audio(&index) else {
                    self.sound.fx.failed = true;
                    return;
                };
                (
                    self.path.clone(),
                    format!("0:{}", index.streams[pos].index),
                    Some(index.start_secs),
                )
            }
            FxOf::Clip(id) => {
                let dir = self.dir();
                let Some(c) = self.edl.audio().clip(id) else {
                    return;
                };
                (c.resolved(&dir), "0:a:0".to_string(), None)
            }
        };
        let Ok(tools) = find_tools() else {
            self.sound.fx.failed = true;
            return;
        };
        let state = Arc::new(Mutex::new(ScanState::Running(0.0)));
        let cancel = CancelFlag::new();
        self.sound.fx.job = Some(ScanJob {
            target,
            state: state.clone(),
            cancel: cancel.clone(),
        });
        let wake = self.wake.clone();
        let duration = index.duration_secs.max(1.0);
        crate::spawn::named("vuna-sound-scan", move || {
            let tick = |secs: f64| {
                *state.locked() = ScanState::Running((secs / duration).clamp(0.0, 1.0) * duration);
            };
            let result = tools.scan_audio(&path, &map, start, &cancel, &mut { tick });
            if cancel.is_cancelled() {
                return;
            }
            *state.locked() = match result {
                Ok(scan) => ScanState::Done(scan.map(Box::new)),
                Err(_) => ScanState::Failed,
            };
            if let Some(w) = &wake {
                crate::app::notify::tick(w);
            }
        });
        self.sound.stamp += 1;
    }

    /// Takes in a reading that finished, and gives the sections that waited for it their places.
    pub(in crate::edit_host::video) fn pick_up_fx(&mut self) {
        // The panel's sound has no reading and none under way (it was cancelled by another): again.
        if let Some(t) = self.sound.fx.target
            && self.sound.fx.job.is_none()
            && !self.sound.fx.failed
            && !self.sound.fx.scan.as_ref().is_some_and(|(s, _)| *s == t)
        {
            self.fx_scan(t, false);
        }
        let Some(job) = &self.sound.fx.job else {
            return;
        };
        let target = job.target;
        let finished = {
            let mut st = job.state.locked();
            match &*st {
                ScanState::Running(_) => None,
                _ => Some(std::mem::replace(&mut *st, ScanState::Running(0.0))),
            }
        };
        let Some(done) = finished else { return };
        self.sound.fx.job = None;
        match done {
            ScanState::Done(Some(scan)) => {
                self.sound.fx.scan = Some((target, Arc::new(*scan)));
                self.sound.fx.failed = false;
                self.fx_fill(target, true);
            }
            _ => {
                self.sound.fx.failed = true;
                self.sound.fx.waiting = [false; 3];
            }
        }
        self.sound.stamp += 1;
    }

    /// Puts the places found into the sections that are on and have none yet (`only_waiting`) or
    /// into all that are on.
    fn fx_fill(&mut self, target: FxOf, only_waiting: bool) {
        let Some((_, scan)) = self.sound.fx.scan.clone().filter(|(t, _)| *t == target) else {
            return;
        };
        let sens = self.sound.fx.sensitivity;
        let waiting = self.sound.fx.waiting;
        let mut source = self.sound.fx.noise_source;
        let mut flags = waiting;
        self.fx_edit(target, |fx| {
            if let Some(d) = &mut fx.declip
                && (!only_waiting || waiting[0])
            {
                d.spans = scan.clipped.clone();
            }
            if let Some(p) = &mut fx.pops
                && (!only_waiting || waiting[1])
            {
                p.spans = scan.pops(sens).iter().map(|p| p.span).collect();
            }
            if let Some(n) = &mut fx.denoise
                && (!only_waiting || waiting[2])
                && let Some(est) = scan.noise
            {
                if est.reliable {
                    n.floor_db = (est.floor_db - 1.0).clamp(-80.0, -20.0);
                    n.sample = Some(est.sample);
                    source = 1;
                } else {
                    // No pause in the sound to measure: left as it is, and said so.
                    source = 3;
                }
            }
        });
        flags.fill(false);
        self.sound.fx.waiting = flags;
        self.sound.fx.noise_source = source;
    }

    /// Opens the panel for `target` (the sound of the volume popover).
    pub(in crate::edit_host::video) fn fx_open(&mut self, target: FxOf) {
        if self.fx_get(target).is_none() {
            return;
        }
        if self.sound.fx.target != Some(target) {
            self.sound.fx.reset();
        }
        self.sound.fx.target = Some(target);
        self.sound.fx.noise_source = self
            .fx_get(target)
            .and_then(|f| f.denoise)
            .map_or(0, |d| if d.sample.is_some() { 1 } else { 0 });
        // Reading the sound here lets the sections show what they found as soon as they are on.
        self.fx_scan(target, false);
        self.sound.stamp += 1;
    }

    pub(in crate::edit_host::video) fn fx_close(&mut self) {
        self.sound.fx.target = None;
        self.sound.stamp += 1;
    }

    /// A section on or off.
    fn fx_toggle(&mut self, target: FxOf, section: i32, on: bool) {
        let scanned = self
            .sound
            .fx
            .scan
            .as_ref()
            .is_some_and(|(t, _)| *t == target);
        let sens = self.sound.fx.sensitivity;
        let scan = self.sound.fx.scan.clone().map(|(_, s)| s);
        let mut source = self.sound.fx.noise_source;
        self.fx_edit(target, |fx| match section {
            CLIPPING => {
                fx.declip = on.then(|| Declip {
                    spans: scan.as_ref().map(|s| s.clipped.clone()).unwrap_or_default(),
                });
            }
            PLOSIVES => {
                fx.pops = on.then(|| PopFix {
                    spans: scan
                        .as_ref()
                        .map(|s| s.pops(sens).iter().map(|p| p.span).collect())
                        .unwrap_or_default(),
                    ..PopFix::default()
                });
            }
            NOISE => {
                fx.denoise = on.then(|| {
                    let mut d = Denoise::default();
                    if let Some(est) = scan.as_ref().and_then(|s| s.noise) {
                        if est.reliable {
                            d.floor_db = (est.floor_db - 1.0).clamp(-80.0, -20.0);
                            d.sample = Some(est.sample);
                            source = 1;
                        } else {
                            source = 3;
                        }
                    }
                    d
                });
            }
            COMPRESSOR => {
                fx.compressor = on.then(Compressor::default);
            }
            _ => {}
        });
        if !on && section == NOISE {
            source = 0;
        }
        self.sound.fx.noise_source = source;
        // A section turned on before the sound was read waits for the reading.
        if on && !scanned && section != COMPRESSOR {
            if let Some(slot) = self.sound.fx.waiting.get_mut(section as usize) {
                *slot = true;
            }
            self.fx_scan(target, false);
        }
    }

    /// A control of the panel (see [`field`]); applied when `done`.
    fn fx_set(&mut self, target: FxOf, which: i32, value: f64, done: bool) {
        if !done {
            return;
        }
        if which == field::FADE_IN || which == field::FADE_OUT {
            self.set_fade(target, which == field::FADE_IN, value);
            return;
        }
        if which == field::POP_SENSITIVITY {
            self.sound.fx.sensitivity = value.clamp(0.0, 1.0);
            // Fewer or more plosives are marked: the places are searched again in the reading
            // that is kept.
            self.fx_refilter(target);
            return;
        }
        self.fx_edit(target, |fx| match which {
            field::THRESHOLD => {
                if let Some(c) = &mut fx.compressor {
                    c.threshold_db = value;
                }
            }
            field::RATIO => {
                if let Some(c) = &mut fx.compressor {
                    c.ratio = value;
                }
            }
            field::ATTACK => {
                if let Some(c) = &mut fx.compressor {
                    c.attack_ms = value;
                }
            }
            field::RELEASE => {
                if let Some(c) = &mut fx.compressor {
                    c.release_ms = value;
                }
            }
            field::MAKEUP => {
                if let Some(c) = &mut fx.compressor {
                    c.makeup_db = value;
                }
            }
            field::LIMITER => {
                if let Some(c) = &mut fx.compressor {
                    c.limiter = value >= 0.5;
                }
            }
            field::NOISE_AMOUNT => {
                if let Some(n) = &mut fx.denoise {
                    n.amount_db = value;
                }
            }
            field::NOISE_FLOOR => {
                if let Some(n) = &mut fx.denoise {
                    n.floor_db = value;
                }
            }
            field::NOISE_FOLLOW => {
                if let Some(n) = &mut fx.denoise {
                    n.follow = value >= 0.5;
                }
            }
            field::POP_CUTOFF => {
                if let Some(p) = &mut fx.pops {
                    p.cutoff_hz = value;
                }
            }
            field::POP_DEPTH => {
                if let Some(p) = &mut fx.pops {
                    p.depth_db = value;
                }
            }
            _ => {}
        });
    }

    /// The plosives of the reading searched again with the chosen sensitivity.
    fn fx_refilter(&mut self, target: FxOf) {
        let Some((_, scan)) = self.sound.fx.scan.clone().filter(|(t, _)| *t == target) else {
            self.sound.stamp += 1;
            return;
        };
        let sens = self.sound.fx.sensitivity;
        let spans: Vec<Span> = scan.pops(sens).iter().map(|p| p.span).collect();
        self.fx_edit(target, |fx| {
            if let Some(p) = &mut fx.pops {
                p.spans = spans;
            }
        });
        self.sound.stamp += 1;
    }

    /// A ready-made compressor setting.
    fn fx_preset(&mut self, target: FxOf, index: i32) {
        let Some(p) = usize::try_from(index)
            .ok()
            .and_then(|i| CompressorPreset::ALL.get(i).copied())
        else {
            return;
        };
        self.fx_edit(target, |fx| {
            fx.compressor = Some(p.compressor());
        });
    }

    /// The noise level measured on the quietest stretch (by itself) or on the dragged range.
    fn fx_noise(&mut self, target: FxOf, range: Option<(f64, f64)>) {
        let Some((_, scan)) = self.sound.fx.scan.clone().filter(|(t, _)| *t == target) else {
            // Not read yet: it is, and the level comes with it.
            if let Some(slot) = self.sound.fx.waiting.get_mut(2) {
                *slot = true;
            }
            self.fx_scan(target, false);
            return;
        };
        let est = match range {
            Some((a, b)) => {
                // The range is on the timeline; a clip's reading is in its file's own time.
                let (a, b) = match target {
                    FxOf::Original => (a, b),
                    FxOf::Clip(id) => {
                        let Some(c) = self.edl.audio().clip(id) else {
                            return;
                        };
                        (
                            (a - c.at + c.source_in).max(c.source_in),
                            (b - c.at + c.source_in).min(c.source_out),
                        )
                    }
                };
                scan.noise_on(Span::new(a.min(b), a.max(b)))
            }
            None => scan.noise,
        };
        let Some(est) = est else {
            self.sound.stamp += 1;
            return;
        };
        if !est.reliable {
            self.sound.fx.noise_source = 3;
            self.sound.stamp += 1;
            return;
        }
        self.sound.fx.noise_source = if range.is_some() { 2 } else { 1 };
        self.fx_edit(target, |fx| {
            let n = fx.denoise.get_or_insert_with(Denoise::default);
            n.floor_db = (est.floor_db - 1.0).clamp(-80.0, -20.0);
            n.sample = Some(est.sample);
        });
    }

    /// Where the places are on the timeline, for the strip: (row, start, end, kind).
    fn fx_marks(&self) -> Vec<EditMark> {
        let Some(target) = self.sound.fx.target else {
            return Vec::new();
        };
        let Some(fx) = self.fx_get(target) else {
            return Vec::new();
        };
        let a = self.edl.audio();
        // From the layer's own time to the timeline, and the row.
        let (row, to_timeline): (i32, Box<dyn Fn(f64) -> f64>) = match target {
            FxOf::Original => (-1, Box::new(|t| t)),
            FxOf::Clip(id) => {
                let Some(c) = a.clip(id) else {
                    return Vec::new();
                };
                let row = a.track_index(c.track).map_or(0, |r| r as i32);
                let (at, from, to) = (c.at, c.source_in, c.source_out);
                (row, Box::new(move |t| at + t.clamp(from, to) - from))
            }
        };
        let mut marks = Vec::new();
        let (lo, hi) = match target {
            FxOf::Original => (0.0, f64::MAX),
            FxOf::Clip(id) => a
                .clip(id)
                .map_or((0.0, 0.0), |c| (c.source_in, c.source_out)),
        };
        let mut add = |spans: &[Span], kind: i32| {
            for s in spans.iter().filter(|s| s.end > lo && s.start < hi) {
                marks.push(EditMark {
                    row,
                    start: to_timeline(s.start) as f32,
                    end: to_timeline(s.end) as f32,
                    kind,
                });
            }
        };
        if let Some(d) = &fx.declip {
            add(&d.spans, 0);
        }
        if let Some(p) = &fx.pops {
            add(&p.spans, 1);
        }
        if let Some(n) = &fx.denoise
            && let Some(s) = n.sample
        {
            add(&[s], 2);
        }
        marks
    }
}

/// Hands the window the panel's state and the marks.
pub(in crate::edit_host::video) fn push(e: &mut Editor, ui: &AppWindow) {
    let st = ui.global::<SoundFxState>();
    let sound = ui.global::<VideoSoundState>();
    let Some(target) = e.sound.fx.target else {
        if st.get_open() {
            st.set_open(false);
            sound.set_fx_marks(ModelRc::default());
        }
        return;
    };
    // The sound the panel is for went (a clip deleted, undone away).
    let Some(fx) = e.fx_get(target) else {
        e.sound.fx.target = None;
        st.set_open(false);
        sound.set_fx_marks(ModelRc::default());
        return;
    };
    let scanned = e.sound.fx.scan.as_ref().is_some_and(|(t, _)| *t == target);
    st.set_open(true);
    st.set_kind(i32::from(matches!(target, FxOf::Clip(_))));
    let title = e.fx_title(target);
    st.set_title(if title.is_empty() {
        SharedString::default()
    } else {
        title.into()
    });
    st.set_scanned(scanned);
    let (scanning, progress) = match &e.sound.fx.job {
        Some(j) => match &*j.state.locked() {
            ScanState::Running(secs) => {
                let total = e.index.as_ref().map_or(1.0, |i| i.duration_secs.max(1.0));
                (true, (*secs / total).clamp(0.0, 1.0) as f32)
            }
            _ => (true, 1.0),
        },
        None => (false, 0.0),
    };
    st.set_scanning(scanning);
    st.set_scan_progress(progress);
    st.set_scan_failed(e.sound.fx.failed);
    st.set_has_range(e.parts.range.is_some());
    let c = fx.compressor;
    st.set_comp_on(c.is_some());
    let cv = c.unwrap_or_default();
    st.set_comp_threshold(cv.threshold_db as f32);
    st.set_comp_ratio(cv.ratio as f32);
    st.set_comp_attack(cv.attack_ms as f32);
    st.set_comp_release(cv.release_ms as f32);
    st.set_comp_makeup(cv.makeup_db as f32);
    st.set_comp_limiter(cv.limiter);
    st.set_comp_preset(
        c.and_then(|c| CompressorPreset::of(&c))
            .and_then(|p| CompressorPreset::ALL.iter().position(|q| *q == p))
            .map_or(-1, |i| i as i32),
    );
    let n = fx.denoise;
    let (fade_in, fade_out) = e.fades_of(target);
    st.set_fade_in(fade_in as f32);
    st.set_fade_out(fade_out as f32);
    st.set_noise_on(n.is_some());
    let nv = n.unwrap_or_default();
    st.set_noise_amount(nv.amount_db as f32);
    st.set_noise_floor(nv.floor_db as f32);
    st.set_noise_follow(nv.follow);
    st.set_noise_source(if n.is_some() {
        e.sound.fx.noise_source
    } else {
        0
    });
    st.set_pops_on(fx.pops.is_some());
    let pv = fx.pops.clone().unwrap_or_default();
    st.set_pops_count(pv.spans.len().min(MAX_POPS) as i32);
    st.set_pops_sensitivity(e.sound.fx.sensitivity as f32);
    st.set_pops_cutoff(pv.cutoff_hz as f32);
    st.set_pops_depth(pv.depth_db as f32);
    st.set_clip_on(fx.declip.is_some());
    st.set_clip_count(fx.declip.as_ref().map_or(0, |d| d.spans.len()) as i32);
    sound.set_fx_marks(ModelRc::new(VecModel::from(e.fx_marks())));
}

impl Editor {
    /// The assistant's `edit_sound_fix`: sections turned on, set and off as the arguments say (each
    /// is an undo step). Places that need the sound read are found by themselves.
    pub(in crate::edit_host::video) fn mcp_fix(
        &mut self,
        target: FxOf,
        a: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        use serde_json::Value;
        let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
        let flag = |v: &Value, k: &str| v.get(k).and_then(Value::as_bool);
        if self.fx_get(target).is_none() {
            return Err(
                "there is no such sound; use `original` or a clip id from edit_status".into(),
            );
        }
        // What was read, or is being read, for another sound is let go of first.
        let known = self
            .sound
            .fx
            .scan
            .as_ref()
            .is_some_and(|(t, _)| *t == target)
            || self
                .sound
                .fx
                .job
                .as_ref()
                .is_some_and(|j| j.target == target);
        if !known {
            self.sound.fx.reset();
        }
        // Off first.
        for name in a
            .get("off")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let section = match name {
                "clipping" => CLIPPING,
                "plosives" => PLOSIVES,
                "noise" => NOISE,
                "compressor" => COMPRESSOR,
                other => {
                    return Err(format!(
                        "`{other}` is not a fix; use compressor, noise, plosives or clipping"
                    ));
                }
            };
            self.fx_toggle(target, section, false);
        }
        let on = |fx: Option<AudioFx>, section: i32| -> bool {
            fx.is_some_and(|f| match section {
                CLIPPING => f.declip.is_some(),
                PLOSIVES => f.pops.is_some(),
                NOISE => f.denoise.is_some(),
                _ => f.compressor.is_some(),
            })
        };
        let mut waiting_for_the_sound = false;
        if let Some(c) = a.get("compressor").filter(|v| v.is_object()) {
            if let Some(name) = c.get("preset").and_then(Value::as_str) {
                let index = match name {
                    "gentle" => 0,
                    "voice" => 1,
                    "lecture" => 2,
                    "strong" => 3,
                    "peaks_only" => 4,
                    other => {
                        return Err(format!(
                            "`{other}` is not a preset; use gentle, voice, lecture, strong or peaks_only"
                        ));
                    }
                };
                self.fx_preset(target, index);
            } else if !on(self.fx_get(target), COMPRESSOR) {
                self.fx_toggle(target, COMPRESSOR, true);
            }
            for (key, which) in [
                ("threshold_db", field::THRESHOLD),
                ("ratio", field::RATIO),
                ("attack_ms", field::ATTACK),
                ("release_ms", field::RELEASE),
                ("makeup_db", field::MAKEUP),
            ] {
                if let Some(v) = num(c, key) {
                    self.fx_set(target, which, v, true);
                }
            }
            if let Some(l) = flag(c, "limiter") {
                self.fx_set(target, field::LIMITER, if l { 1.0 } else { 0.0 }, true);
            }
        }
        if let Some(n) = a.get("noise").filter(|v| v.is_object()) {
            if !on(self.fx_get(target), NOISE) {
                self.fx_toggle(target, NOISE, true);
            }
            if let Some(v) = num(n, "amount_db") {
                self.fx_set(target, field::NOISE_AMOUNT, v, true);
            }
            if let Some(v) = num(n, "floor_db") {
                // Given by hand: the sound's reading is not to put its own in.
                self.sound.fx.waiting[2] = false;
                self.sound.fx.noise_source = 0;
                self.fx_set(target, field::NOISE_FLOOR, v, true);
            } else {
                waiting_for_the_sound = true;
            }
            if let Some(f) = flag(n, "follow") {
                self.fx_set(target, field::NOISE_FOLLOW, if f { 1.0 } else { 0.0 }, true);
            }
        }
        if let Some(p) = a.get("plosives").filter(|v| v.is_object()) {
            if !on(self.fx_get(target), PLOSIVES) {
                self.fx_toggle(target, PLOSIVES, true);
            }
            if let Some(v) = num(p, "cutoff_hz") {
                self.fx_set(target, field::POP_CUTOFF, v, true);
            }
            if let Some(v) = num(p, "depth_db") {
                self.fx_set(target, field::POP_DEPTH, v, true);
            }
            if let Some(v) = num(p, "sensitivity") {
                self.fx_set(target, field::POP_SENSITIVITY, v, true);
            }
            waiting_for_the_sound = true;
        }
        if flag(a, "clipping") == Some(true) {
            if !on(self.fx_get(target), CLIPPING) {
                self.fx_toggle(target, CLIPPING, true);
            }
            waiting_for_the_sound = true;
        }
        let fixes = self
            .fx_get(target)
            .and_then(|f| serde_json::to_value(f).ok())
            .unwrap_or(Value::Null);
        let mut out = serde_json::json!({ "ok": true, "fixes": fixes });
        if waiting_for_the_sound {
            out["note"] = "the sound is being read for the places to fix; call edit_status in a moment to see them".into();
        }
        Ok(out)
    }
}

impl App {
    /// The popover's tune button: the panel for the sound the popover shows.
    pub(in crate::edit_host::video) fn fx_open_for_volume(&mut self) {
        self.with_sound(|e| {
            let target = match e.sound.volume {
                Some(VolumeOf::Original) => FxOf::Original,
                Some(VolumeOf::Clip(id)) => FxOf::Clip(id),
                _ => return,
            };
            e.sound.volume = None;
            e.fx_open(target);
        });
    }

    pub(in crate::edit_host::video) fn fx_closed(&mut self) {
        self.with_sound(|e| e.fx_close());
    }

    pub(in crate::edit_host::video) fn fx_toggled(&mut self, section: i32, on: bool) {
        self.with_sound(|e| {
            if let Some(t) = e.sound.fx.target {
                e.fx_toggle(t, section, on);
            }
        });
    }

    pub(in crate::edit_host::video) fn fx_changed(&mut self, which: i32, value: f64, done: bool) {
        self.with_sound(|e| {
            if let Some(t) = e.sound.fx.target {
                e.fx_set(t, which, value, done);
            }
        });
    }

    pub(in crate::edit_host::video) fn fx_preset_chosen(&mut self, index: i32) {
        self.with_sound(|e| {
            if let Some(t) = e.sound.fx.target {
                e.fx_preset(t, index);
            }
        });
    }

    pub(in crate::edit_host::video) fn fx_rescan(&mut self) {
        self.with_sound(|e| {
            if let Some(t) = e.sound.fx.target {
                e.sound.fx.scan = None;
                // Sections that are on take the places of the new reading.
                e.sound.fx.waiting = [true; 3];
                e.fx_scan(t, true);
            }
        });
    }

    pub(in crate::edit_host::video) fn fx_noise_auto(&mut self) {
        self.with_sound(|e| {
            if let Some(t) = e.sound.fx.target {
                e.fx_noise(t, None);
            }
        });
    }

    pub(in crate::edit_host::video) fn fx_noise_range(&mut self) {
        self.with_sound(|e| {
            if let Some(t) = e.sound.fx.target
                && let Some(r) = e.parts.range
            {
                e.fx_noise(t, Some(r));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::testing::editor;
    use super::*;

    #[test]
    fn a_section_turned_on_changes_the_edit_by_one_undo_step_and_off_takes_it_back() {
        let mut e = editor();
        assert!(e.edl.audio().original.fx.is_empty());
        let steps = e.edl.undo_steps();
        e.fx_toggle(FxOf::Original, COMPRESSOR, true);
        assert!(e.edl.audio().original.fx.compressor.is_some());
        assert_eq!(e.edl.undo_steps(), steps + 1);
        assert!(e.edl.audio().changes_sound());
        e.fx_set(FxOf::Original, field::RATIO, 5.0, true);
        assert_eq!(e.edl.audio().original.fx.compressor.unwrap().ratio, 5.0);
        // A value still being dragged changes nothing.
        e.fx_set(FxOf::Original, field::RATIO, 9.0, false);
        assert_eq!(e.edl.audio().original.fx.compressor.unwrap().ratio, 5.0);
        e.fx_toggle(FxOf::Original, COMPRESSOR, false);
        assert!(e.edl.audio().original.fx.is_empty());
        assert!(e.undo_step());
        assert!(e.edl.audio().original.fx.compressor.is_some());
    }

    #[test]
    fn a_preset_is_the_compressor_it_names_and_is_found_again() {
        let mut e = editor();
        e.fx_preset(FxOf::Original, 2);
        let c = e.edl.audio().original.fx.compressor.unwrap();
        assert_eq!(CompressorPreset::of(&c), Some(CompressorPreset::Lecture));
        e.fx_preset(FxOf::Original, 99);
        assert_eq!(
            e.edl.audio().original.fx.compressor.unwrap(),
            CompressorPreset::Lecture.compressor()
        );
    }

    #[test]
    fn the_marks_are_the_places_of_the_sections_that_are_on_on_the_timeline() {
        let mut e = editor();
        e.fx_open(FxOf::Original);
        e.fx_edit(FxOf::Original, |fx| {
            fx.pops = Some(PopFix {
                spans: vec![Span::new(2.0, 2.1)],
                ..PopFix::default()
            });
            fx.denoise = Some(Denoise {
                sample: Some(Span::new(0.0, 1.0)),
                ..Denoise::default()
            });
        });
        let marks = e.fx_marks();
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|m| m.row == -1));
        assert!(
            marks
                .iter()
                .any(|m| m.kind == 1 && (m.start - 2.0).abs() < 1e-4)
        );
        assert!(marks.iter().any(|m| m.kind == 2));
        e.fx_close();
        assert!(e.fx_marks().is_empty());
    }

    #[test]
    fn the_panel_of_a_clip_that_is_gone_has_nothing_to_show() {
        let mut e = editor();
        e.sound.fx.target = Some(FxOf::Clip(77));
        assert!(e.fx_get(FxOf::Clip(77)).is_none());
        assert!(e.fx_marks().is_empty());
    }
}
