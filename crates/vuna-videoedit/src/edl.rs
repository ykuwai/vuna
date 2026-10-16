//! The edit list of one source: the timeline split into contiguous segments, each kept or
//! removed. Removing a segment only flips a flag here; the file is never touched.

use crate::audio::AudioTimeline;
use crate::overlay::{self, OverlayClip};
use crate::tail::{self, TailMode};
use serde::{Deserialize, Serialize};

/// Split points closer than this to an existing boundary or to either end are ignored, in
/// seconds (well under one frame at 120 fps would be too fine to see; this is a few ms).
pub const MIN_SEGMENT: f64 = 0.005;

/// How many steps undo remembers.
pub const UNDO_DEPTH: usize = 200;

/// `[start, end)` in media seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub kept: bool,
}

/// What one undo step brings back: the cuts, the sound and the videos over the picture together,
/// so a single history covers them (an overlay moved with its sound is one step).
#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    segments: Vec<Segment>,
    audio: AudioTimeline,
    overlays: Vec<OverlayClip>,
}

/// Segments cover `[0, duration)` without gaps, in order, and the sound of the edit
/// ([`AudioTimeline`]) lies on the same source timeline. Every change can be undone.
///
/// Videos placed over the picture ([`OverlayClip`], `overlay.rs`) lie on the same timeline.
///
/// A clip that is heard, or an overlay that is shown, past the end of the video gives the
/// timeline a *tail* ([`EditList::tail`]): `[duration, timeline_end)`, always kept, after the
/// segments. Its picture is [`EditList::tail_mode`] (not part of the undo history: it is a
/// setting).
#[derive(Clone, Debug, PartialEq)]
pub struct EditList {
    duration: f64,
    segments: Vec<Segment>,
    audio: AudioTimeline,
    overlays: Vec<OverlayClip>,
    tail_mode: TailMode,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Undo steps taken so far (never less after a step is dropped for its depth), so a caller
    /// that keeps a history of its own beside this one can tell a new step was taken.
    pushes: u64,
}

impl EditList {
    /// One kept segment over the whole file.
    pub fn new(duration: f64) -> EditList {
        EditList {
            duration,
            segments: vec![Segment {
                start: 0.0,
                end: duration,
                kept: true,
            }],
            audio: AudioTimeline::default(),
            overlays: Vec::new(),
            tail_mode: TailMode::Hold,
            undo: Vec::new(),
            redo: Vec::new(),
            pushes: 0,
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
        sane.then(|| EditList {
            duration,
            segments,
            audio: AudioTimeline::default(),
            overlays: Vec::new(),
            tail_mode: TailMode::Hold,
            undo: Vec::new(),
            redo: Vec::new(),
            pushes: 0,
        })
    }

    /// This list with `audio` as its sound (no undo step; for lists read back from a file).
    /// Clips from before tracks are put on a first track ([`AudioTimeline::normalize`]).
    pub fn with_audio(mut self, mut audio: AudioTimeline) -> EditList {
        audio.normalize();
        self.audio = audio;
        self
    }

    /// This list with `overlays` over its picture (no undo step; for lists read back from a
    /// file). Links to sound clips that are gone are forgotten.
    pub fn with_overlays(mut self, mut overlays: Vec<OverlayClip>) -> EditList {
        overlays.retain(OverlayClip::is_valid);
        overlay::drop_dead_links(&mut overlays, &self.audio);
        self.overlays = overlays;
        self
    }

    /// The videos over the picture.
    pub fn overlays(&self) -> &[OverlayClip] {
        &self.overlays
    }

    /// Changes the overlays (and the sound, for their linked clips) as one undo step. `edit`
    /// says whether it changed something; `false` when nothing did (no undo step).
    pub fn edit_overlays(
        &mut self,
        edit: impl FnOnce(&mut Vec<OverlayClip>, &mut AudioTimeline) -> bool,
    ) -> bool {
        self.one_step(|e| edit(&mut e.overlays, &mut e.audio))
    }

    /// The overlays and the sound without an undo step, for a drag in progress: call
    /// [`EditList::checkpoint_audio`] once when it starts.
    pub fn overlays_mut_untracked(&mut self) -> (&mut Vec<OverlayClip>, &mut AudioTimeline) {
        (&mut self.overlays, &mut self.audio)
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
        let changed = self.tail_mode != mode;
        self.tail_mode = mode;
        changed
    }

    /// How long a clip that is heard, or an overlay, runs on past the end of the video, seconds
    /// (0: none).
    pub fn tail(&self) -> f64 {
        tail::tail_secs_with(&self.audio, &self.overlays, self.duration)
    }

    /// The end of the timeline: the video's, or the end of the tail.
    pub fn timeline_end(&self) -> f64 {
        self.duration + self.tail()
    }

    /// The length of the result: the kept parts plus the tail.
    pub fn output_duration(&self) -> f64 {
        self.kept_duration() + self.tail()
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
    /// clips or changes, or a video is placed over the picture (a list that is one kept segment
    /// with the original sound is the same as no list).
    pub fn has_work(&self) -> bool {
        self.segments.len() > 1
            || self.is_modified()
            || self.audio.has_content()
            || !self.overlays.is_empty()
    }

    /// Something to export: a part is removed, the sound differs from the original, or a video
    /// is placed over the picture.
    pub fn has_changes(&self) -> bool {
        self.is_modified()
            || self.audio.changes_sound()
            || self.overlays.iter().any(OverlayClip::is_valid)
    }

    /// The sound of the edit.
    pub fn audio(&self) -> &AudioTimeline {
        &self.audio
    }

    /// Changes the sound as one undo step (shared with the cuts). `edit` says whether it changed
    /// something; `false` when nothing did (no undo step).
    pub fn edit_audio(&mut self, edit: impl FnOnce(&mut AudioTimeline) -> bool) -> bool {
        self.one_step(|e| edit(&mut e.audio))
    }

    /// Changes the sound without an undo step, for a drag in progress: call
    /// [`EditList::checkpoint_audio`] once when it starts.
    pub fn audio_mut_untracked(&mut self) -> &mut AudioTimeline {
        &mut self.audio
    }

    /// Remembers the state now as one undo step, for a change made in pieces (a drag).
    pub fn checkpoint_audio(&mut self) {
        self.checkpoint();
    }

    /// Drops the last undo step when the change it was taken for came to nothing (a drag that
    /// ended where it started).
    /// `true` when the step was dropped.
    pub fn drop_checkpoint_if_unchanged(&mut self) -> bool {
        if self.undo.last().is_some_and(|s| *s == self.snapshot()) {
            self.undo.pop();
            self.pushes = self.pushes.saturating_sub(1);
            return true;
        }
        false
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            segments: self.segments.clone(),
            audio: self.audio.clone(),
            overlays: self.overlays.clone(),
        }
    }

    fn restore(&mut self, s: Snapshot) -> Snapshot {
        let now = self.snapshot();
        self.segments = s.segments;
        self.audio = s.audio;
        self.overlays = s.overlays;
        now
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    /// Remembers the current state as one undo step and forgets the redo steps.
    fn checkpoint(&mut self) {
        if self.undo.len() >= UNDO_DEPTH {
            self.undo.remove(0);
        }
        let now = self.snapshot();
        self.undo.push(now);
        self.redo.clear();
        self.pushes += 1;
    }

    /// The boundary (a segment start) within [`MIN_SEGMENT`] of `t`, as a segment index.
    fn boundary_near(&self, t: f64) -> Option<usize> {
        let i = self.segments.partition_point(|s| s.start < t);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .find(|&j| j < self.segments.len() && (self.segments[j].start - t).abs() < MIN_SEGMENT)
    }

    /// Splits without recording an undo step.
    fn split_raw(&mut self, t: f64) -> Option<usize> {
        if !(t > MIN_SEGMENT && t < self.duration - MIN_SEGMENT) || self.boundary_near(t).is_some()
        {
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
        if !(t > MIN_SEGMENT && t < self.duration - MIN_SEGMENT) || self.boundary_near(t).is_some()
        {
            return None;
        }
        self.checkpoint();
        self.split_raw(t)
    }

    /// Marks segment `i` kept or removed. `false` when nothing changed.
    pub fn set_kept(&mut self, i: usize, kept: bool) -> bool {
        match self.segments.get(i) {
            Some(s) if s.kept != kept => {
                self.checkpoint();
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
        if !(t > MIN_SEGMENT && t < self.duration - MIN_SEGMENT) {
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
        if ok && self.snapshot() != before {
            if self.undo.len() >= UNDO_DEPTH {
                self.undo.remove(0);
            }
            self.undo.push(before);
            self.redo.clear();
            self.pushes += 1;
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
            if !add {
                e.segments.iter_mut().for_each(|s| s.kept = false);
            }
            e.segments[first..end]
                .iter_mut()
                .for_each(|s| s.kept = true);
            found = Some(first..end);
            // Splitting inside a part that was kept already is no change.
            e.kept_ranges() != before
        });
        changed.then_some(found).flatten()
    }

    /// Removes the range `[from, to)` (the segments are split at its ends), as one undo step.
    /// Everything else stays as it is. Returns the segments that now make up the range, or
    /// `None` when nothing changed (a range shorter than [`MIN_SEGMENT`], or one that was
    /// removed already).
    pub fn remove_range(&mut self, from: f64, to: f64) -> Option<std::ops::Range<usize>> {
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
            e.segments[first..end]
                .iter_mut()
                .for_each(|s| s.kept = false);
            found = Some(first..end);
            // Splitting inside a part that was removed already is no change.
            e.kept_ranges() != before
        });
        changed.then_some(found).flatten()
    }

    /// Removes the boundary between segment `i` and `i + 1`; the merged segment takes the state
    /// of segment `i`.
    pub fn merge_with_next(&mut self, i: usize) -> bool {
        if i + 1 >= self.segments.len() {
            return false;
        }
        self.checkpoint();
        self.segments[i].end = self.segments[i + 1].end;
        self.segments.remove(i + 1);
        true
    }

    /// Back to one kept segment, as one undo step (the sound stays as it is).
    pub fn reset(&mut self) -> bool {
        if self.segments.len() == 1 && self.segments[0].kept {
            return false;
        }
        self.checkpoint();
        self.segments = vec![Segment {
            start: 0.0,
            end: self.duration,
            kept: true,
        }];
        true
    }

    pub fn undo(&mut self) -> bool {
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
        match self.redo.pop() {
            Some(next) => {
                let now = self.restore(next);
                self.undo.push(now);
                true
            }
            None => false,
        }
    }

    /// How many undo steps were taken since this list was made (a step dropped again by
    /// [`EditList::drop_checkpoint_if_unchanged`] does not count; undo and redo do not change
    /// it). Grows by one with every change that can be undone, also once the history is full.
    pub fn undo_pushes(&self) -> u64 {
        self.pushes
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

    /// Where source time `t` lands in the output (removed parts squeezed out). A time inside a
    /// removed segment maps to the output position of the next kept part; a time in the tail
    /// lands after all of them.
    pub fn output_time(&self, t: f64) -> f64 {
        if t >= self.duration {
            return self.kept_duration() + (t - self.duration).clamp(0.0, self.tail());
        }
        let i = self.segment_at(t);
        let before: f64 = self.segments[..i]
            .iter()
            .filter(|s| s.kept)
            .map(|s| s.end - s.start)
            .sum();
        let s = &self.segments[i];
        if s.kept {
            before + (t - s.start).max(0.0)
        } else {
            before
        }
    }
}

/// `t` moved to the nearest of `candidates` (sorted) when one lies within `tolerance`,
/// otherwise `t` itself. The UI snaps splits to keyframes this way in fast mode.
pub fn snap(t: f64, candidates: &[f64], tolerance: f64) -> f64 {
    let i = candidates.partition_point(|c| *c < t);
    let after = candidates.get(i).copied();
    let before = i.checked_sub(1).map(|j| candidates[j]);
    let best = match (before, after) {
        (Some(b), Some(a)) => {
            if t - b <= a - t {
                b
            } else {
                a
            }
        }
        (Some(b), None) => b,
        (None, Some(a)) => a,
        (None, None) => return t,
    };
    if (best - t).abs() <= tolerance {
        best
    } else {
        t
    }
}

/// The keyframe before (strictly earlier than `t - 1 ms`) and after (strictly later than
/// `t + 1 ms`) `t` in sorted `keyframes`, for "previous/next keyframe".
pub fn neighbour_keyframes(t: f64, keyframes: &[f64]) -> (Option<f64>, Option<f64>) {
    let lo = keyframes.partition_point(|k| *k < t - 0.001);
    let hi = keyframes.partition_point(|k| *k <= t + 0.001);
    (
        lo.checked_sub(1).map(|i| keyframes[i]),
        keyframes.get(hi).copied(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept_flags(e: &EditList) -> Vec<bool> {
        e.segments().iter().map(|s| s.kept).collect()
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
    fn merge_and_reset() {
        let mut e = EditList::new(100.0);
        e.split(50.0);
        e.set_kept(1, false);
        assert!(e.merge_with_next(0));
        assert_eq!(e.segments().len(), 1);
        assert!(e.segments()[0].kept);
        assert!(!e.merge_with_next(0));
        e.undo();
        assert_eq!(e.segments().len(), 2);
        assert!(e.reset());
        assert_eq!(e.segments().len(), 1);
        assert!(!e.reset());
        assert!(e.undo());
        assert_eq!(kept_flags(&e), vec![true, false]);
    }

    #[test]
    fn every_new_undo_step_is_counted_also_when_the_history_is_full() {
        let mut e = EditList::new(1000.0);
        assert_eq!(e.undo_pushes(), 0);
        for i in 1..=(UNDO_DEPTH + 5) {
            e.split(i as f64 * 2.0);
        }
        assert_eq!(e.undo_pushes(), (UNDO_DEPTH + 5) as u64);
        // Undo and redo take no new step; a change that came to nothing neither.
        e.undo();
        e.redo();
        assert!(!e.edit_audio(|_| false));
        assert_eq!(e.undo_pushes(), (UNDO_DEPTH + 5) as u64);
        // A drag's step, dropped again when it changed nothing.
        e.checkpoint_audio();
        assert_eq!(e.undo_pushes(), (UNDO_DEPTH + 6) as u64);
        assert!(e.drop_checkpoint_if_unchanged());
        assert_eq!(e.undo_pushes(), (UNDO_DEPTH + 5) as u64);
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

    #[test]
    fn skip_and_output_time() {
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
        assert_eq!(e.output_time(10.0), 10.0);
        assert_eq!(e.output_time(30.0), 20.0);
        assert_eq!(e.output_time(45.0), 25.0);
        assert_eq!(e.output_time(70.0), 40.0);
        assert_eq!(e.output_time(100.0), 40.0);
        assert_eq!(e.output_time(0.0), 0.0);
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
        e.checkpoint_audio();
        e.audio_mut_untracked().move_clip(id, 30.0);
        e.audio_mut_untracked().move_clip(id, 20.0);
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
        assert!((e.output_time(102.0) - 92.0).abs() < 1e-9);
        assert!((e.output_time(500.0) - 95.0).abs() < 1e-9);
        assert_eq!(e.output_time(95.0), 90.0);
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
        assert_eq!(e.output_time(500.0), 100.0);
    }

    #[test]
    fn snap_and_neighbours() {
        let k = [1.0, 2.0, 4.0, 8.0];
        assert_eq!(snap(2.2, &k, 0.5), 2.0);
        assert_eq!(snap(3.1, &k, 1.0), 4.0);
        assert_eq!(snap(3.1, &k, 0.5), 3.1);
        assert_eq!(snap(0.2, &k, 1.0), 1.0);
        assert_eq!(snap(9.0, &k, 1.0), 8.0);
        assert_eq!(snap(3.0, &k, 1.0), 2.0);
        assert_eq!(snap(5.0, &[], 1.0), 5.0);
        assert_eq!(neighbour_keyframes(3.0, &k), (Some(2.0), Some(4.0)));
        assert_eq!(neighbour_keyframes(4.0, &k), (Some(2.0), Some(8.0)));
        assert_eq!(neighbour_keyframes(4.0005, &k), (Some(2.0), Some(8.0)));
        assert_eq!(neighbour_keyframes(0.5, &k), (None, Some(1.0)));
        assert_eq!(neighbour_keyframes(9.0, &k), (Some(8.0), None));
        assert_eq!(neighbour_keyframes(1.0, &[]), (None, None));
    }
}
