//! The edit list of one source: the timeline split into contiguous segments, each kept or
//! removed. Removing a segment only flips a flag here; the file is never touched.

use crate::audio::AudioTimeline;
use crate::mask::{self, Mask};
use crate::overlay::{self, OverlayClip};
use crate::tail::{self, TailMode};
use serde::{Deserialize, Serialize};

/// Split points closer than this to an existing boundary or to either end are ignored, in
/// seconds (well under one frame at 120 fps would be too fine to see; this is a few ms).
pub const MIN_SEGMENT: f64 = 0.005;

/// How many steps undo remembers.
pub const UNDO_DEPTH: usize = 200;

/// An end of the video, trimmed by dragging it ([`EditList::trim_to`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimEdge {
    Start,
    End,
}

/// The hold as stored: a finite number of seconds from 0 to [`MAX_HOLD`], none when it is
/// shorter than a millisecond.
pub(crate) fn clean_hold(secs: f64) -> f64 {
    if secs.is_finite() && secs >= 0.001 {
        secs.min(MAX_HOLD)
    } else {
        0.0
    }
}

/// Where the run of removed parts at the end starts (`duration` when the end is kept).
fn trim_end_of(segments: &[Segment], duration: f64) -> f64 {
    segments
        .iter()
        .rev()
        .take_while(|s| !s.kept)
        .last()
        .map_or(duration, |s| s.start)
}

/// `segments` (covering `[0, duration)`) with the run of removed segments at the end moved to
/// start at `t`: inward more is removed, outward what that run held comes back as the kept part
/// before it went on. Parts removed elsewhere stay as they are, also when the drag crosses them
/// and comes back. A `t` within [`MIN_SEGMENT`] of a boundary (or an end) is taken as that one.
fn trimmed_end(segments: &[Segment], duration: f64, t: f64) -> Vec<Segment> {
    let mut t = t.clamp(0.0, duration);
    if let Some(b) = segments
        .iter()
        .map(|s| s.start)
        .chain([duration])
        .find(|b| (b - t).abs() < MIN_SEGMENT)
    {
        t = b;
    }
    // Where the removed run at the end starts now (`duration` when the end is kept).
    let run = segments
        .iter()
        .rev()
        .take_while(|s| !s.kept)
        .last()
        .map_or(duration, |s| s.start);
    let mut out: Vec<Segment> = Vec::new();
    if t <= run {
        for s in segments.iter().filter(|s| s.start < t) {
            out.push(Segment {
                end: s.end.min(t),
                ..*s
            });
        }
    } else {
        out.extend(segments.iter().filter(|s| s.start < run).copied());
        match out.last_mut() {
            Some(last) => last.end = t,
            None => out.push(Segment::kept(0.0, t)),
        }
    }
    if t < duration {
        match out.last_mut() {
            Some(last) if !last.kept => last.end = duration,
            _ => out.push(Segment {
                start: t,
                end: duration,
                kept: false,
            }),
        }
    }
    out
}

/// `segments` seen from the other end (`[a, b)` becomes `[duration - b, duration - a)`).
fn mirrored(segments: &[Segment], duration: f64) -> Vec<Segment> {
    segments
        .iter()
        .rev()
        .map(|s| Segment {
            start: duration - s.end,
            end: duration - s.start,
            kept: s.kept,
        })
        .collect()
}

/// `[start, end)` in media seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub kept: bool,
}

impl Segment {
    fn kept(start: f64, end: f64) -> Segment {
        Segment {
            start,
            end,
            kept: true,
        }
    }
}

/// What lies on the source's timeline besides the cuts: the sound, the videos over the picture
/// and the masks. Changed through [`EditList::edit`], so one history covers them with the cuts
/// (an overlay moved with its sound is one step).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layers {
    pub audio: AudioTimeline,
    pub overlays: Vec<OverlayClip>,
    /// In drawing order ([`mask::sort`]), kept so after every change.
    pub masks: Vec<Mask>,
    /// How long the last picture is held after the end of the video at least, seconds (0: not
    /// held). A tail the sound or an overlay asks for may be longer ([`EditList::tail`]).
    pub hold: f64,
    /// What is made at every join of kept parts (`None`: a plain cut).
    pub transition: Option<crate::transition::Transition>,
    /// Parts played faster or slower ([`crate::speed`]): sorted, not overlapping.
    pub speeds: Vec<crate::speed::SpeedRange>,
}

/// The longest the last picture can be held: an hour.
pub const MAX_HOLD: f64 = 3600.0;

/// What one undo step brings back.
#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    segments: Vec<Segment>,
    layers: Layers,
}

/// Segments cover `[0, duration)` without gaps, in order, and the [`Layers`] of the edit (sound,
/// videos over the picture, masks) lie on the same source timeline. Every change can be undone,
/// from one history.
///
/// A clip that is heard, or an overlay that is shown, past the end of the video gives the
/// timeline a *tail* ([`EditList::tail`]): `[duration, timeline_end)`, always kept, after the
/// segments. Its picture is [`EditList::tail_mode`] (not part of the undo history: it is a
/// setting).
#[derive(Clone, Debug, PartialEq)]
pub struct EditList {
    duration: f64,
    segments: Vec<Segment>,
    layers: Layers,
    tail_mode: TailMode,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// What the last [`EditList::checkpoint`] put aside, while nothing else has happened since.
    held: Option<Held>,
}

/// The redo steps a checkpoint set aside (and the oldest undo step it pushed out), given back
/// when the checkpoint is dropped as unchanged: a click or a drag that ends where it started
/// after Undo does not throw Redo away.
#[derive(Clone, Debug, PartialEq)]
struct Held {
    redo: Vec<Snapshot>,
    evicted: Option<Snapshot>,
}

impl EditList {
    /// One kept segment over the whole file.
    pub fn new(duration: f64) -> EditList {
        EditList::holding(duration, vec![Segment::kept(0.0, duration)])
    }

    fn holding(duration: f64, segments: Vec<Segment>) -> EditList {
        EditList {
            duration,
            segments,
            layers: Layers::default(),
            tail_mode: TailMode::Hold,
            undo: Vec::new(),
            redo: Vec::new(),
            held: None,
        }
    }

    /// An edit list holding `segments` (no undo history), or `None` when they are not a valid
    /// cover of `[0, duration)`: empty, not finite, not in order, with a gap or an overlap, or
    /// not reaching both ends. For lists read back from a file.
    pub fn from_segments(duration: f64, segments: Vec<Segment>) -> Option<EditList> {
        const EPS: f64 = 1e-6;
        let (first, last) = (segments.first()?, segments.last()?);
        let sane = duration.is_finite()
            && duration > 0.0
            && first.start.abs() < EPS
            && (last.end - duration).abs() < EPS
            && segments
                .iter()
                .all(|s| s.start.is_finite() && s.end.is_finite() && s.end > s.start)
            && segments
                .windows(2)
                .all(|w| (w[0].end - w[1].start).abs() < EPS);
        sane.then(|| EditList::holding(duration, segments))
    }

    /// This list with `audio` as its sound (no undo step; for lists read back from a file).
    /// Clips from before tracks are put on a first track ([`AudioTimeline::normalize`]).
    pub fn with_audio(mut self, mut audio: AudioTimeline) -> EditList {
        audio.normalize();
        self.layers.audio = audio;
        self
    }

    /// This list with `overlays` over its picture (no undo step; for lists read back from a
    /// file). Links to sound clips that are gone are forgotten.
    pub fn with_overlays(mut self, mut overlays: Vec<OverlayClip>) -> EditList {
        overlays.retain(OverlayClip::is_valid);
        overlay::drop_dead_links(&mut overlays, &self.layers.audio);
        self.layers.overlays = overlays;
        self
    }

    /// This list with `masks` (no undo step; for lists read back from a file, [`mask::read`]).
    pub fn with_masks(mut self, mut masks: Vec<Mask>) -> EditList {
        masks.retain(Mask::is_valid);
        mask::sort(&mut masks);
        self.layers.masks = masks;
        self
    }

    pub fn audio(&self) -> &AudioTimeline {
        &self.layers.audio
    }

    /// The videos over the picture.
    pub fn overlays(&self) -> &[OverlayClip] {
        &self.layers.overlays
    }

    /// The masks, in drawing order.
    pub fn masks(&self) -> &[Mask] {
        &self.layers.masks
    }

    /// Changes the layers as one undo step (shared with the cuts). `edit` says whether it changed
    /// something; `false` when nothing did (no undo step).
    pub fn edit(&mut self, edit: impl FnOnce(&mut Layers) -> bool) -> bool {
        self.one_step(|e| edit(&mut e.layers))
    }

    /// [`EditList::edit`] of the sound alone.
    pub fn edit_audio(&mut self, edit: impl FnOnce(&mut AudioTimeline) -> bool) -> bool {
        self.edit(|l| edit(&mut l.audio))
    }

    /// The layers without an undo step, for a drag in progress: call [`EditList::checkpoint`]
    /// once when it starts.
    pub fn untracked(&mut self) -> &mut Layers {
        &mut self.layers
    }

    /// This list with `mode` as the picture after the end of the video.
    pub fn with_tail_mode(mut self, mode: TailMode) -> EditList {
        self.tail_mode = mode;
        self
    }

    /// What the picture shows after the end of the video while a clip runs on.
    pub fn tail_mode(&self) -> TailMode {
        self.tail_mode
    }

    /// Sets [`EditList::tail_mode`] (no undo step). `false` when it was that already.
    pub fn set_tail_mode(&mut self, mode: TailMode) -> bool {
        crate::change(&mut self.tail_mode, mode)
    }

    /// How long a clip that is heard, or an overlay, runs on past the end of the video, seconds
    /// (0: none).
    pub fn tail(&self) -> f64 {
        tail::tail_secs(
            &self.layers.audio,
            &self.layers.overlays,
            self.duration,
            self.layers.hold,
        )
    }

    /// How long the last picture is held after the end of the video at least (0: not held).
    pub fn hold(&self) -> f64 {
        self.layers.hold
    }

    /// This list with the last picture held `secs` (no undo step; for lists read back from a
    /// file).
    pub fn with_hold(mut self, secs: f64) -> EditList {
        self.layers.hold = clean_hold(secs);
        self
    }

    /// Holds the last picture for `secs` after the end of the video (0 takes the hold away), as
    /// one undo step. `false` when it was that already.
    pub fn set_hold(&mut self, secs: f64) -> bool {
        let secs = clean_hold(secs);
        self.edit(|l| crate::change(&mut l.hold, secs))
    }

    /// What is made at the joins of kept parts, if anything.
    pub fn transition(&self) -> Option<crate::transition::Transition> {
        self.layers.transition
    }

    /// This list with `t` at its joins (no undo step; for lists read back from a file).
    pub fn with_transition(mut self, t: Option<crate::transition::Transition>) -> EditList {
        self.layers.transition = t;
        self
    }

    /// Sets what is made at the joins (`None`: plain cuts), as one undo step. `false` when it
    /// was that already.
    pub fn set_transition(&mut self, t: Option<crate::transition::Transition>) -> bool {
        self.edit(|l| crate::change(&mut l.transition, t))
    }

    /// The end of the timeline: the video's, or the end of the tail.
    pub fn timeline_end(&self) -> f64 {
        self.duration + self.tail()
    }

    /// The length of the result: the kept parts plus the tail.
    pub fn output_duration(&self) -> f64 {
        self.part_lengths().iter().sum::<f64>() + self.tail() - self.join_overlap()
    }

    /// How long each kept part is in the result, seconds: its length, as fast or slow as the
    /// speed parts make it.
    pub fn part_lengths(&self) -> Vec<f64> {
        let kept = self.kept_ranges();
        if self.layers.speeds.is_empty() {
            return kept.iter().map(|r| r.1 - r.0).collect();
        }
        kept.iter()
            .map(|&r| {
                crate::speed::split(&[r], &self.layers.speeds)
                    .iter()
                    .map(|&(a, b, f)| (b - a) / f)
                    .sum()
            })
            .collect()
    }

    /// How much shorter the transitions at the joins make the result, seconds (0 without one).
    pub fn join_overlap(&self) -> f64 {
        let Some(t) = self.layers.transition else {
            return 0.0;
        };
        crate::transition::overlap(&crate::transition::joins(t, &self.part_lengths()))
    }

    /// The parts played faster or slower.
    pub fn speeds(&self) -> &[crate::speed::SpeedRange] {
        &self.layers.speeds
    }

    /// This list with `speeds` (no undo step; for lists read back from a file).
    pub fn with_speeds(mut self, speeds: Vec<crate::speed::SpeedRange>) -> EditList {
        self.layers.speeds = crate::speed::tidy(&speeds);
        self
    }

    /// Plays `[start, end)` at `factor` times the speed (1 puts it back), as one undo step.
    /// `false` when nothing changed.
    pub fn set_speed(&mut self, start: f64, end: f64, factor: f64) -> bool {
        let (start, end) = (start.max(0.0), end.min(self.duration));
        self.edit(|l| crate::speed::set(&mut l.speeds, start, end, factor))
    }

    /// [`EditList::kept_ranges`] with the tail as the last range (joined to the last kept part
    /// when that reaches the end of the video).
    pub fn kept_ranges_with_tail(&self) -> Vec<(f64, f64)> {
        let mut out = self.kept_ranges();
        let tail = self.tail();
        if tail > 0.0 {
            let end = self.duration + tail;
            match out.last_mut() {
                Some(last) if last.1 >= self.duration => last.1 = end,
                _ => out.push((self.duration, end)),
            }
        }
        out
    }

    /// Something worth remembering: a part is removed, the timeline is cut, the sound has
    /// clips or changes, or a video or a mask is placed over the picture (a list that is one kept
    /// segment with the original sound is the same as no list).
    pub fn has_work(&self) -> bool {
        self.segments.len() > 1
            || self.is_modified()
            || self.layers.audio.has_content()
            || !self.layers.overlays.is_empty()
            || !self.layers.masks.is_empty()
            || self.layers.hold > 0.0
            || !self.layers.speeds.is_empty()
            || self.layers.transition.is_some()
    }

    /// Something to export: a part is removed, the sound differs from the original, or a video
    /// or a mask is placed over the picture.
    pub fn has_changes(&self) -> bool {
        self.is_modified()
            || self.layers.audio.changes_sound()
            || self.layers.overlays.iter().any(OverlayClip::is_drawable)
            || !self.layers.masks.is_empty()
            || self.layers.hold > 0.0
            || !self.layers.speeds.is_empty()
    }

    /// Remembers the state now as one undo step and forgets the redo steps, for a change made
    /// in pieces (a drag). The redo steps are only set aside: dropping the step as unchanged
    /// ([`EditList::drop_checkpoint_if_unchanged`]) brings them back.
    pub fn checkpoint(&mut self) {
        let now = self.snapshot();
        let redo = std::mem::take(&mut self.redo);
        let evicted = self.push_undo(now);
        self.held = Some(Held { redo, evicted });
    }

    /// Drops the last undo step when the change it was taken for came to nothing (a drag that
    /// ended where it started), and gives back what the checkpoint set aside when nothing else
    /// happened since. `true` when the step was dropped.
    pub fn drop_checkpoint_if_unchanged(&mut self) -> bool {
        let held = self.held.take();
        if self.undo.last().is_some_and(|s| *s == self.snapshot()) {
            self.undo.pop();
            if let Some(h) = held {
                if let Some(old) = h.evicted {
                    self.undo.insert(0, old);
                }
                self.redo = h.redo;
            }
            return true;
        }
        false
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            segments: self.segments.clone(),
            layers: self.layers.clone(),
        }
    }

    fn restore(&mut self, s: Snapshot) -> Snapshot {
        let now = self.snapshot();
        self.segments = s.segments;
        self.layers = s.layers;
        now
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// The state now as one undo step, for a change made right after.
    fn step(&mut self) {
        let now = self.snapshot();
        self.push_undo(now);
    }

    /// Pushes an undo step and forgets the redo steps. The oldest step when it had to make room.
    fn push_undo(&mut self, step: Snapshot) -> Option<Snapshot> {
        let evicted = (self.undo.len() >= UNDO_DEPTH).then(|| self.undo.remove(0));
        self.undo.push(step);
        self.redo.clear();
        self.held = None;
        evicted
    }

    /// The boundary (a segment start) within [`MIN_SEGMENT`] of `t`, as a segment index.
    fn boundary_near(&self, t: f64) -> Option<usize> {
        let i = self.segments.partition_point(|s| s.start < t);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .find(|&j| j < self.segments.len() && (self.segments[j].start - t).abs() < MIN_SEGMENT)
    }

    /// Whether `t` is inside `(0, duration)`, away from both ends.
    fn inside(&self, t: f64) -> bool {
        t > MIN_SEGMENT && t < self.duration - MIN_SEGMENT
    }

    /// Splits without recording an undo step.
    fn split_raw(&mut self, t: f64) -> Option<usize> {
        if !self.inside(t) || self.boundary_near(t).is_some() {
            return None;
        }
        let i = self.segment_at(t);
        let seg = self.segments[i];
        self.segments[i].end = t;
        self.segments.insert(
            i + 1,
            Segment {
                start: t,
                end: seg.end,
                kept: seg.kept,
            },
        );
        Some(i + 1)
    }

    /// Splits the segment under `t` in two (both keep its state). Returns the index of the
    /// segment that now starts at `t`, or `None` when `t` is outside `(0, duration)` or within
    /// [`MIN_SEGMENT`] of an existing boundary (nothing changes, no undo step).
    pub fn split(&mut self, t: f64) -> Option<usize> {
        if !self.inside(t) || self.boundary_near(t).is_some() {
            return None;
        }
        self.step();
        self.split_raw(t)
    }

    /// Splits at both ends of `[a, b)` as one step, so the range becomes a part of its own.
    /// An end that is already a boundary (or an end of the video) is left as it is; `false`
    /// when neither end needed a split (nothing changes, no undo step).
    pub fn split_range(&mut self, a: f64, b: f64) -> bool {
        let needs = |l: &EditList, t: f64| l.inside(t) && l.boundary_near(t).is_none();
        if !needs(self, a) && !needs(self, b) {
            return false;
        }
        self.step();
        self.split_raw(a);
        self.split_raw(b);
        true
    }

    /// Marks segment `i` kept or removed. `false` when nothing changed.
    pub fn set_kept(&mut self, i: usize, kept: bool) -> bool {
        match self.segments.get(i) {
            Some(s) if s.kept != kept => {
                self.step();
                self.segments[i].kept = kept;
                true
            }
            _ => false,
        }
    }

    /// Flips segment `i`.
    pub fn toggle(&mut self, i: usize) -> bool {
        match self.segments.get(i) {
            Some(s) => {
                let kept = !s.kept;
                self.set_kept(i, kept)
            }
            None => false,
        }
    }

    /// The index of the segment that starts at `t` after splitting there (or at the boundary
    /// already within tolerance). `None` when `t` is outside the usable range.
    fn boundary_at(&mut self, t: f64) -> Option<usize> {
        if !self.inside(t) {
            return None;
        }
        match self.boundary_near(t) {
            Some(i) => Some(i),
            None => self.split_raw(t),
        }
    }

    /// Runs `edit` on a copy and keeps it as one undo step only when something changed.
    fn one_step(&mut self, edit: impl FnOnce(&mut EditList) -> bool) -> bool {
        let before = self.snapshot();
        let ok = edit(self);
        mask::sort(&mut self.layers.masks);
        if ok && self.snapshot() != before {
            self.push_undo(before);
            true
        } else {
            self.restore(before);
            false
        }
    }

    /// Marks every listed segment kept or removed, as one undo step. `false` when nothing
    /// changed.
    pub fn set_kept_many(&mut self, indices: &[usize], kept: bool) -> bool {
        self.one_step(|e| {
            for &i in indices {
                if let Some(s) = e.segments.get_mut(i) {
                    s.kept = kept;
                }
            }
            true
        })
    }

    /// The Delete key on several segments: when all of them are removed they come back,
    /// otherwise they are all removed. As one undo step.
    pub fn toggle_many(&mut self, indices: &[usize]) -> bool {
        let all_removed = !indices.is_empty()
            && indices
                .iter()
                .filter_map(|&i| self.segments.get(i))
                .all(|s| !s.kept);
        self.set_kept_many(indices, all_removed)
    }

    /// Keeps the listed segments and removes every other one, as one undo step.
    pub fn keep_only(&mut self, indices: &[usize]) -> bool {
        if !indices.iter().any(|&i| i < self.segments.len()) {
            return false;
        }
        self.one_step(|e| {
            for (i, s) in e.segments.iter_mut().enumerate() {
                s.kept = indices.contains(&i);
            }
            true
        })
    }

    /// Swaps kept and removed for every segment, as one undo step.
    pub fn invert(&mut self) -> bool {
        self.one_step(|e| {
            e.segments.iter_mut().for_each(|s| s.kept = !s.kept);
            true
        })
    }

    /// Keeps the range `[from, to)` (the segments are split at its ends). With `add` the other
    /// kept parts stay kept; without it everything outside the range is removed. As one undo
    /// step. Returns the segments that now make up the range, or `None` when nothing changed
    /// (a range shorter than [`MIN_SEGMENT`], or one that was kept already).
    pub fn keep_range(&mut self, from: f64, to: f64, add: bool) -> Option<std::ops::Range<usize>> {
        self.mark_range(from, to, true, !add)
    }

    /// Removes the range `[from, to)` (the segments are split at its ends), as one undo step.
    /// Everything else stays as it is. Returns the segments that now make up the range, or
    /// `None` when nothing changed (a range shorter than [`MIN_SEGMENT`], or one that was
    /// removed already).
    pub fn remove_range(&mut self, from: f64, to: f64) -> Option<std::ops::Range<usize>> {
        self.mark_range(from, to, false, false)
    }

    /// Marks `[from, to)` kept or removed (the others removed first when `only`), as one step.
    fn mark_range(
        &mut self,
        from: f64,
        to: f64,
        kept: bool,
        only: bool,
    ) -> Option<std::ops::Range<usize>> {
        let (from, to) = (from.max(0.0), to.min(self.duration));
        if to - from < MIN_SEGMENT {
            return None;
        }
        let mut found = None;
        let changed = self.one_step(|e| {
            let before = e.kept_ranges();
            let first = if from <= MIN_SEGMENT {
                Some(0)
            } else {
                e.boundary_at(from)
            };
            let end = if to >= e.duration - MIN_SEGMENT {
                Some(e.segments.len())
            } else {
                e.boundary_at(to)
            };
            let (Some(first), Some(end)) = (first, end) else {
                return false;
            };
            if first >= end {
                return false;
            }
            if only {
                e.segments.iter_mut().for_each(|s| s.kept = !kept);
            }
            e.segments[first..end]
                .iter_mut()
                .for_each(|s| s.kept = kept);
            found = Some(first..end);
            // Splitting inside a part that was so already is no change.
            e.kept_ranges() != before
        });
        changed.then_some(found).flatten()
    }

    /// Where the video starts or ends once its trimmed ends are left out: the end of the run of
    /// removed parts at the start (0 when the start is kept), the start of the one at the end
    /// (the duration when the end is kept).
    pub fn trim_bound(&self, edge: TrimEdge) -> f64 {
        match edge {
            TrimEdge::Start => self
                .segments
                .iter()
                .take_while(|s| !s.kept)
                .last()
                .map_or(0.0, |s| s.end),
            TrimEdge::End => self
                .segments
                .iter()
                .rev()
                .take_while(|s| !s.kept)
                .last()
                .map_or(self.duration, |s| s.start),
        }
    }

    /// An end of the video dragged to `t` during a drag that began with
    /// [`EditList::checkpoint`]: the trimmed part at that end (the run of removed parts there)
    /// now reaches to `t`, worked out from the edit as it was at the press, so dragging back
    /// gives back what was there (also parts removed before, crossed on the way). The whole drag
    /// is the checkpoint's one undo step. `false` (and nothing changes) without a checkpoint.
    pub fn trim_to(&mut self, edge: TrimEdge, t: f64) -> bool {
        if self.held.is_none() {
            return false;
        }
        let Some((base, hold)) = self
            .undo
            .last()
            .map(|s| (s.segments.clone(), s.layers.hold))
        else {
            return false;
        };
        let d = self.duration;
        let (next, held) = match edge {
            TrimEdge::End => {
                // The end of an untrimmed video dragged on past it holds the last picture; the
                // end of a trimmed one dragged past the video's end gives the cut back and holds.
                let untrimmed = (trim_end_of(&base, d) - d).abs() < MIN_SEGMENT;
                if t > d + MIN_SEGMENT {
                    (trimmed_end(&base, d, d), clean_hold(t - d))
                } else if untrimmed {
                    (trimmed_end(&base, d, t), 0.0)
                } else {
                    (trimmed_end(&base, d, t), hold)
                }
            }
            TrimEdge::Start => (
                mirrored(&trimmed_end(&mirrored(&base, d), d, d - t), d),
                hold,
            ),
        };
        if next == self.segments && (held - self.layers.hold).abs() < 1e-9 {
            return false;
        }
        self.segments = next;
        self.layers.hold = held;
        true
    }

    /// Back to one kept segment, as one undo step (the sound stays as it is).
    pub fn reset(&mut self) -> bool {
        if self.segments.len() == 1 && self.segments[0].kept {
            return false;
        }
        self.step();
        self.segments = vec![Segment::kept(0.0, self.duration)];
        true
    }

    pub fn undo(&mut self) -> bool {
        self.held = None;
        match self.undo.pop() {
            Some(prev) => {
                let now = self.restore(prev);
                self.redo.push(now);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        self.held = None;
        match self.redo.pop() {
            Some(next) => {
                let now = self.restore(next);
                self.undo.push(now);
                true
            }
            None => false,
        }
    }

    /// How many steps Undo can take back.
    pub fn undo_steps(&self) -> usize {
        self.undo.len()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Some segment is removed (there is something to export).
    pub fn is_modified(&self) -> bool {
        self.segments.iter().any(|s| !s.kept)
    }

    /// The index of the segment containing `t` (the last one for `t >= duration`).
    pub fn segment_at(&self, t: f64) -> usize {
        self.segments
            .partition_point(|s| s.start <= t)
            .saturating_sub(1)
    }

    /// The kept parts, adjacent kept segments merged, in order.
    pub fn kept_ranges(&self) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = Vec::new();
        for s in self.segments.iter().filter(|s| s.kept) {
            match out.last_mut() {
                Some(last) if last.1 >= s.start => last.1 = s.end,
                _ => out.push((s.start, s.end)),
            }
        }
        out
    }

    /// Where the output is cut, in source seconds: the edges of the kept parts other than the
    /// start and the end of the file.
    pub fn cut_points(&self) -> Vec<f64> {
        let mut out = Vec::new();
        for (a, b) in self.kept_ranges() {
            if a > MIN_SEGMENT {
                out.push(a);
            }
            if b < self.duration - MIN_SEGMENT {
                out.push(b);
            }
        }
        out
    }

    /// The total length of the kept parts.
    pub fn kept_duration(&self) -> f64 {
        self.segments
            .iter()
            .filter(|s| s.kept)
            .map(|s| s.end - s.start)
            .sum()
    }

    /// For playing the result: when `t` is inside a removed segment, where playback continues
    /// (the start of the next kept segment, or `duration` when nothing kept follows). `None`
    /// when `t` is in a kept segment.
    pub fn skip_target(&self, t: f64) -> Option<f64> {
        // The tail is always kept.
        if t >= self.duration && self.tail() > 0.0 {
            return None;
        }
        let i = self.segment_at(t);
        if self.segments[i].kept {
            return None;
        }
        Some(
            self.segments[i + 1..]
                .iter()
                .find(|s| s.kept)
                .map_or(self.duration, |s| s.start),
        )
    }
}

#[cfg(test)]
mod trim_tests {
    use super::*;

    fn kept_of(e: &EditList) -> Vec<(f64, f64)> {
        e.kept_ranges()
    }

    #[test]
    fn an_end_dragged_in_and_out_again_is_one_step() {
        let mut e = EditList::new(10.0);
        // Nothing happens without a drag.
        assert!(!e.trim_to(TrimEdge::End, 8.0));
        e.checkpoint();
        assert!(e.trim_to(TrimEdge::End, 7.0));
        assert_eq!(kept_of(&e), vec![(0.0, 7.0)]);
        assert_eq!(e.trim_bound(TrimEdge::End), 7.0);
        // Back out past where it was: the end comes back.
        assert!(e.trim_to(TrimEdge::End, 9.0));
        assert_eq!(kept_of(&e), vec![(0.0, 9.0)]);
        assert!(!e.drop_checkpoint_if_unchanged());
        assert_eq!(e.undo_steps(), 1);
        assert!(e.undo());
        assert_eq!(kept_of(&e), vec![(0.0, 10.0)]);
        // A drag let go where it began leaves no step.
        e.checkpoint();
        e.trim_to(TrimEdge::End, 6.0);
        e.trim_to(TrimEdge::End, 10.0);
        assert!(e.drop_checkpoint_if_unchanged());
        assert!(e.can_redo(), "Redo is still there");
    }

    #[test]
    fn a_trimmed_end_moves_its_cut_and_keeps_the_other_parts() {
        let mut e = EditList::new(10.0);
        e.remove_range(4.0, 5.0);
        e.remove_range(8.0, 10.0);
        assert_eq!(e.trim_bound(TrimEdge::End), 8.0);
        e.checkpoint();
        // Dragged out: the removed end gets shorter.
        e.trim_to(TrimEdge::End, 9.0);
        assert_eq!(kept_of(&e), vec![(0.0, 4.0), (5.0, 9.0)]);
        // In across the part removed in the middle, then back: that part is still removed.
        e.trim_to(TrimEdge::End, 3.0);
        assert_eq!(kept_of(&e), vec![(0.0, 3.0)]);
        e.trim_to(TrimEdge::End, 6.0);
        assert_eq!(kept_of(&e), vec![(0.0, 4.0), (5.0, 6.0)]);
        // Inside the removed middle part: it runs on to the end.
        e.trim_to(TrimEdge::End, 4.5);
        assert_eq!(kept_of(&e), vec![(0.0, 4.0)]);
        // Next to a boundary: it snaps to it, no sliver.
        e.trim_to(TrimEdge::End, 5.002);
        assert_eq!(kept_of(&e), vec![(0.0, 4.0)]);
        assert!(e.segments().windows(2).all(|w| w[0].end == w[1].start));
    }

    #[test]
    fn the_start_is_trimmed_the_same_way() {
        let mut e = EditList::new(10.0);
        e.remove_range(0.0, 1.0);
        assert_eq!(e.trim_bound(TrimEdge::Start), 1.0);
        e.checkpoint();
        e.trim_to(TrimEdge::Start, 2.5);
        assert_eq!(kept_of(&e), vec![(2.5, 10.0)]);
        e.trim_to(TrimEdge::Start, 0.0);
        assert_eq!(kept_of(&e), vec![(0.0, 10.0)]);
        let s = e.segments();
        assert_eq!(
            (s.first().unwrap().start, s.last().unwrap().end),
            (0.0, 10.0)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept_flags(e: &EditList) -> Vec<bool> {
        e.segments().iter().map(|s| s.kept).collect()
    }

    #[test]
    fn a_range_is_split_at_both_ends_in_one_step() {
        let mut e = EditList::new(100.0);
        assert!(e.split_range(20.0, 40.0));
        let cuts: Vec<_> = e.segments().iter().map(|s| (s.start, s.end)).collect();
        assert_eq!(cuts, [(0.0, 20.0), (20.0, 40.0), (40.0, 100.0)]);
        assert_eq!(e.undo_steps(), 1);
        // Both ends are boundaries already: nothing happens.
        assert!(!e.split_range(20.0, 40.0));
        assert_eq!(e.undo_steps(), 1);
        // One end at the start of the video: one split.
        assert!(e.split_range(0.0, 60.0));
        assert_eq!(e.segments().len(), 4);
        assert!(e.undo());
        assert_eq!(e.segments().len(), 3);
    }

    #[test]
    fn split_and_boundaries() {
        let mut e = EditList::new(100.0);
        assert!(!e.can_undo());
        assert_eq!(e.split(30.0), Some(1));
        assert_eq!(e.segments().len(), 2);
        assert_eq!(e.segments()[0].end, 30.0);
        assert_eq!(e.segments()[1].start, 30.0);
        // Near an existing boundary or either end: ignored, no undo step.
        assert_eq!(e.split(30.003), None);
        assert_eq!(e.split(29.998), None);
        assert_eq!(e.split(0.002), None);
        assert_eq!(e.split(99.999), None);
        assert_eq!(e.split(-1.0), None);
        assert_eq!(e.split(100.0), None);
        assert_eq!(e.segments().len(), 2);
        assert_eq!(e.split(10.0), Some(1));
        assert_eq!(e.segments().len(), 3);
        assert_eq!(e.segment_at(0.0), 0);
        assert_eq!(e.segment_at(10.0), 1);
        assert_eq!(e.segment_at(29.9), 1);
        assert_eq!(e.segment_at(30.0), 2);
        assert_eq!(e.segment_at(500.0), 2);
        assert_eq!(e.segment_at(-3.0), 0);
        assert!(e.undo());
        assert!(e.undo());
        assert!(!e.undo());
        assert_eq!(e.segments().len(), 1);
    }

    #[test]
    fn delete_restore_and_ranges() {
        let mut e = EditList::new(100.0);
        e.split(20.0);
        e.split(40.0);
        e.split(60.0);
        assert!(e.set_kept(1, false));
        assert!(!e.set_kept(1, false));
        assert!(!e.set_kept(9, false));
        assert!(e.is_modified());
        assert_eq!(e.kept_ranges(), vec![(0.0, 20.0), (40.0, 100.0)]);
        assert!((e.kept_duration() - 80.0).abs() < 1e-12);
        assert!(e.toggle(1));
        assert!(!e.is_modified());
        assert_eq!(e.kept_ranges(), vec![(0.0, 100.0)]);
        assert!(!e.toggle(7));
    }

    #[test]
    fn a_range_in_the_middle_is_removed_as_one_step() {
        let mut e = EditList::new(100.0);
        assert_eq!(e.remove_range(30.0, 40.0), Some(1..2));
        assert_eq!(kept_flags(&e), vec![true, false, true]);
        assert_eq!(e.kept_ranges(), vec![(0.0, 30.0), (40.0, 100.0)]);
        // Again is no change, and so is a range too short to see.
        assert_eq!(e.remove_range(32.0, 38.0), None);
        assert_eq!(e.remove_range(60.0, 60.001), None);
        // The ends of the video need no split.
        assert_eq!(e.remove_range(-5.0, 10.0), Some(0..1));
        assert_eq!(e.kept_ranges(), vec![(10.0, 30.0), (40.0, 100.0)]);
        assert!(e.remove_range(90.0, 120.0).is_some());
        assert_eq!(e.kept_ranges(), vec![(10.0, 30.0), (40.0, 90.0)]);
        // One undo step each.
        assert!(e.undo());
        assert_eq!(e.kept_ranges(), vec![(10.0, 30.0), (40.0, 100.0)]);
        assert!(e.undo());
        assert!(e.undo());
        assert!(!e.is_modified());
    }

    #[test]
    fn ranges_add_up_instead_of_clearing() {
        let mut e = EditList::new(100.0);
        // On an untouched list the first range is all that is kept.
        assert_eq!(e.keep_range(10.0, 20.0, e.is_modified()), Some(1..2));
        assert_eq!(kept_flags(&e), vec![false, true, false]);
        assert_eq!(e.kept_ranges(), vec![(10.0, 20.0)]);
        // The second one is added, and the first stays.
        assert_eq!(e.keep_range(60.0, 80.0, e.is_modified()), Some(3..4));
        assert_eq!(e.kept_ranges(), vec![(10.0, 20.0), (60.0, 80.0)]);
        assert_eq!(e.cut_points(), vec![10.0, 20.0, 60.0, 80.0]);
        // A range over the end of the file, and one that touches a kept part.
        assert!(e.keep_range(90.0, 120.0, true).is_some());
        assert!(e.keep_range(20.0, 30.0, true).is_some());
        assert_eq!(
            e.kept_ranges(),
            vec![(10.0, 30.0), (60.0, 80.0), (90.0, 100.0)]
        );
        assert_eq!(e.cut_points(), vec![10.0, 30.0, 60.0, 80.0, 90.0]);
        // Nothing to add, or too short: no change and no undo step.
        let steps = e.undo.len();
        assert_eq!(e.keep_range(12.0, 25.0, true), None);
        assert_eq!(e.keep_range(50.0, 50.001, true), None);
        assert_eq!(e.undo.len(), steps);
        assert_eq!(e.kept_ranges().len(), 3);
        // Without `add` everything else goes.
        assert!(e.keep_range(40.0, 50.0, false).is_some());
        assert_eq!(e.kept_ranges(), vec![(40.0, 50.0)]);
        // Each was one undo step.
        assert!(e.undo());
        assert_eq!(e.kept_ranges().len(), 3);
        while e.undo() {}
        assert_eq!(e.segments().len(), 1);
        assert!(e.segments()[0].kept);
    }

    #[test]
    fn a_range_from_the_start_or_to_the_end() {
        let mut e = EditList::new(100.0);
        assert_eq!(e.keep_range(0.0, 30.0, false), Some(0..1));
        assert_eq!(e.kept_ranges(), vec![(0.0, 30.0)]);
        assert_eq!(e.cut_points(), vec![30.0]);
        let mut e = EditList::new(100.0);
        assert_eq!(e.keep_range(70.0, 100.0, false), Some(1..2));
        assert_eq!(e.cut_points(), vec![70.0]);
        // Ends within a few milliseconds of an existing boundary reuse it.
        e.split(10.0);
        assert!(e.keep_range(10.002, 20.0, true).is_some());
        assert_eq!(e.segments().iter().filter(|s| s.start == 10.0).count(), 1);
    }

    #[test]
    fn several_segments_at_once() {
        let mut e = EditList::new(100.0);
        for t in [20.0, 40.0, 60.0, 80.0] {
            e.split(t);
        }
        assert_eq!(e.segments().len(), 5);
        // Keep two of five.
        assert!(e.keep_only(&[1, 3]));
        assert_eq!(kept_flags(&e), vec![false, true, false, true, false]);
        assert_eq!(e.kept_ranges(), vec![(20.0, 40.0), (60.0, 80.0)]);
        assert!(!e.keep_only(&[9]));
        // Swap kept and removed.
        assert!(e.invert());
        assert_eq!(kept_flags(&e), vec![true, false, true, false, true]);
        assert!(e.invert());
        // Remove both, then restore both with the same call.
        assert!(e.toggle_many(&[1, 3]));
        assert_eq!(kept_flags(&e), vec![false; 5]);
        assert!(e.toggle_many(&[1, 3]));
        assert_eq!(kept_flags(&e), vec![false, true, false, true, false]);
        // Mixed: they all go.
        assert!(e.toggle_many(&[0, 1]));
        assert_eq!(kept_flags(&e), vec![false, false, false, true, false]);
        assert!(!e.toggle_many(&[]));
        assert!(e.set_kept_many(&[0, 4], true));
        assert!(!e.set_kept_many(&[0, 4], true));
        // Every one of these was a single undo step.
        let mut n = 0;
        while e.undo() {
            n += 1;
        }
        assert_eq!(n, 11);
        assert!(!e.is_modified());
    }

    #[test]
    fn reset() {
        let mut e = EditList::new(100.0);
        e.split(50.0);
        e.set_kept(1, false);
        assert!(e.reset());
        assert_eq!(e.segments().len(), 1);
        assert!(!e.reset());
        assert!(e.undo());
        assert_eq!(kept_flags(&e), vec![true, false]);
    }

    #[test]
    fn undo_redo_depth_and_clearing() {
        let mut e = EditList::new(1000.0);
        for i in 1..=(UNDO_DEPTH + 20) {
            assert!(e.split(i as f64 * 2.0).is_some());
        }
        let mut n = 0;
        while e.undo() {
            n += 1;
        }
        assert_eq!(n, UNDO_DEPTH);
        assert_eq!(e.segments().len(), 21);
        assert!(e.can_redo());
        assert!(e.redo());
        assert_eq!(e.segments().len(), 22);
        // A new change clears redo.
        assert!(e.split(999.0).is_some());
        assert!(!e.can_redo());
        assert!(!e.redo());
        e.undo();
        assert!(e.can_redo());
        // A failed change does not.
        assert_eq!(e.split(999.999), None);
        assert!(e.can_redo());
    }

    /// A checkpoint for a click or a drag that changed nothing, after Undo, is dropped and gives
    /// Redo back; one that changed something forgets Redo as any change does.
    #[test]
    fn a_checkpoint_dropped_as_unchanged_keeps_redo() {
        use crate::mask::{Mask, MaskKind, Rect};
        let mut e = EditList::new(100.0);
        assert!(e.split(20.0).is_some());
        assert!(e.split(40.0).is_some());
        assert!(e.undo());
        e.checkpoint();
        assert!(!e.can_redo(), "set aside while the drag runs");
        assert!(e.drop_checkpoint_if_unchanged());
        assert!(e.can_redo());
        assert_eq!(e.undo_steps(), 1);
        assert!(e.redo());
        assert_eq!(e.segments().len(), 3);

        // The mask strength slider dragged and back to where it started.
        let m = Mask::new(1, MaskKind::Mosaic { block: 16.0 }, 0.0, 5.0, Rect::FULL);
        assert!(e.edit(|l| {
            l.masks.push(m.clone());
            true
        }));
        assert!(e.edit(|l| {
            l.masks[0].kind = MaskKind::Mosaic { block: 24.0 };
            true
        }));
        assert!(e.undo());
        e.checkpoint();
        for block in [20.0, 30.0, 16.0] {
            e.untracked().masks[0].kind = MaskKind::Mosaic { block };
        }
        assert!(e.drop_checkpoint_if_unchanged());
        assert!(e.redo());
        assert_eq!(e.masks()[0].kind, MaskKind::Mosaic { block: 24.0 });

        // A drag that changed something keeps its step and Redo is gone.
        assert!(e.undo());
        e.checkpoint();
        e.untracked().masks[0].kind = MaskKind::Mosaic { block: 40.0 };
        assert!(!e.drop_checkpoint_if_unchanged());
        assert!(!e.can_redo());
        assert!(e.undo());
        assert_eq!(e.masks()[0].kind, MaskKind::Mosaic { block: 16.0 });

        // Something else in between (here an Undo) and the set-aside steps are not given back.
        let mut e = EditList::new(100.0);
        e.split(20.0);
        e.split(40.0);
        e.undo();
        e.checkpoint();
        e.undo();
        assert!(!e.drop_checkpoint_if_unchanged());
        assert!(e.can_redo());

        // A full history: the oldest step pushed out by the checkpoint comes back too.
        let mut e = EditList::new(1000.0);
        for i in 1..=UNDO_DEPTH {
            e.split(i as f64 * 2.0);
        }
        assert_eq!(e.undo_steps(), UNDO_DEPTH);
        e.checkpoint();
        assert!(e.drop_checkpoint_if_unchanged());
        assert_eq!(e.undo_steps(), UNDO_DEPTH);
        while e.undo() {}
        assert_eq!(e.segments().len(), 1);
    }

    #[test]
    fn playing_skips_removed_parts() {
        let mut e = EditList::new(100.0);
        e.split(20.0);
        e.split(40.0);
        e.split(60.0);
        e.set_kept(1, false);
        e.set_kept(3, false);
        assert_eq!(e.skip_target(10.0), None);
        assert_eq!(e.skip_target(20.0), Some(40.0));
        assert_eq!(e.skip_target(39.9), Some(40.0));
        assert_eq!(e.skip_target(70.0), Some(100.0));
        assert_eq!(e.skip_target(150.0), Some(100.0));
    }

    #[test]
    fn cuts_and_sound_share_one_history() {
        use crate::audio::{AudioClip, ClipKind};
        let mut e = EditList::new(100.0);
        assert!(!e.has_work() && !e.has_changes());
        e.split(50.0);
        let mut id = 0;
        assert!(e.edit_audio(|a| {
            id = a.add(AudioClip::new("t.wav", 2.0, 10.0, ClipKind::Recording));
            true
        }));
        assert!(e.has_changes());
        assert!(!e.is_modified(), "a sound change removes no part");
        // A change that changes nothing is no step.
        assert!(!e.edit_audio(|a| a.move_clip(id, 10.0)));
        assert!(e.set_kept(1, false));
        assert!(e.edit_audio(|a| a.move_clip(id, 20.0)));
        // Undo goes back through both, in order.
        assert!(e.undo());
        assert_eq!(e.audio().clip(id).unwrap().at, 10.0);
        assert!(e.is_modified());
        assert!(e.undo());
        assert!(!e.is_modified());
        assert_eq!(e.audio().clips.len(), 1);
        assert!(e.undo());
        assert!(e.audio().clips.is_empty());
        assert_eq!(e.segments().len(), 2);
        assert!(e.redo() && e.redo() && e.redo());
        assert_eq!(e.audio().clip(id).unwrap().at, 20.0);
        // A drag: one step taken at its start; one that ended where it began leaves none.
        e.checkpoint();
        e.untracked().audio.move_clip(id, 30.0);
        e.untracked().audio.move_clip(id, 20.0);
        e.drop_checkpoint_if_unchanged();
        assert!(e.undo());
        assert_eq!(e.audio().clip(id).unwrap().at, 10.0);
    }

    #[test]
    fn a_clip_past_the_end_gives_the_timeline_a_kept_tail() {
        use crate::audio::{AudioClip, ClipKind};
        let mut e = EditList::new(100.0);
        assert_eq!((e.tail(), e.timeline_end()), (0.0, 100.0));
        assert_eq!(e.tail_mode(), TailMode::Hold);
        let mut id = 0;
        e.edit_audio(|a| {
            id = a.add(AudioClip::new("t.wav", 10.0, 95.0, ClipKind::Recording));
            true
        });
        assert!((e.tail() - 5.0).abs() < 1e-9);
        assert!((e.timeline_end() - 105.0).abs() < 1e-9);
        assert!((e.output_duration() - 105.0).abs() < 1e-9);
        assert_eq!(e.kept_ranges(), vec![(0.0, 100.0)], "the video's own parts");
        assert_eq!(e.kept_ranges_with_tail(), vec![(0.0, 105.0)]);
        // The end of the video removed: the tail follows what is kept.
        e.split(90.0);
        e.set_kept(1, false);
        assert_eq!(e.kept_ranges_with_tail(), vec![(0.0, 90.0), (100.0, 105.0)]);
        // Playing the result goes from the removed end into the tail, and on through it.
        assert_eq!(e.skip_target(95.0), Some(100.0));
        assert_eq!(e.skip_target(101.0), None);
        // A setting, not an edit.
        assert!(e.set_tail_mode(TailMode::Black));
        assert!(!e.set_tail_mode(TailMode::Black));
        assert!(e.undo());
        assert_eq!(e.tail_mode(), TailMode::Black);
        assert_eq!(e.kept_ranges_with_tail(), vec![(0.0, 105.0)]);
        // Muting the clip takes the tail away.
        e.edit_audio(|a| a.set_muted(id, true));
        assert_eq!(e.tail(), 0.0);
    }

    #[test]
    fn the_end_dragged_past_the_video_holds_the_last_picture_as_one_step() {
        let mut e = EditList::new(10.0);
        assert_eq!((e.hold(), e.tail()), (0.0, 0.0));
        e.checkpoint();
        assert!(e.trim_to(TrimEdge::End, 12.0));
        assert!(e.trim_to(TrimEdge::End, 14.5));
        assert!((e.hold() - 4.5).abs() < 1e-9);
        assert!((e.tail() - 4.5).abs() < 1e-9);
        assert!((e.timeline_end() - 14.5).abs() < 1e-9);
        assert_eq!(e.kept_ranges_with_tail(), vec![(0.0, 14.5)]);
        assert!(!e.drop_checkpoint_if_unchanged());
        assert!(e.has_work() && e.has_changes());
        // Dragged back to the video's end it holds nothing; further in, it trims.
        e.checkpoint();
        assert!(e.trim_to(TrimEdge::End, 10.0));
        assert_eq!(e.hold(), 0.0);
        assert!(e.trim_to(TrimEdge::End, 8.0));
        assert_eq!(e.kept_ranges(), vec![(0.0, 8.0)]);
        assert_eq!(e.hold(), 0.0);
        assert!(!e.drop_checkpoint_if_unchanged());
        // Undo gives the hold back, in one step each.
        assert!(e.undo());
        assert!((e.hold() - 4.5).abs() < 1e-9);
        assert_eq!(e.kept_ranges(), vec![(0.0, 10.0)]);
        assert!(e.undo());
        assert_eq!(e.hold(), 0.0);
        // Typed in, and longer sound wins over a shorter hold.
        assert!(e.set_hold(3.0));
        assert!(!e.set_hold(3.0));
        assert_eq!(e.tail(), 3.0);
        assert!(e.set_hold(f64::NAN));
        assert_eq!(e.hold(), 0.0);
    }

    #[test]
    fn a_trimmed_end_dragged_past_the_video_untrims_and_holds() {
        let mut e = EditList::new(10.0);
        e.checkpoint();
        e.trim_to(TrimEdge::End, 7.0);
        e.drop_checkpoint_if_unchanged();
        assert_eq!(e.trim_bound(TrimEdge::End), 7.0);
        e.checkpoint();
        assert!(e.trim_to(TrimEdge::End, 13.0));
        assert_eq!(e.kept_ranges(), vec![(0.0, 10.0)]);
        assert!((e.hold() - 3.0).abs() < 1e-9);
        assert!(e.trim_to(TrimEdge::End, 6.0));
        assert_eq!(e.kept_ranges(), vec![(0.0, 6.0)]);
        assert_eq!(e.hold(), 0.0, "the hold the press had was none");
    }
}
