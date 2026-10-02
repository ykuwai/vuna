//! The edit list of one source: the timeline split into contiguous segments, each kept or
//! removed. Removing a segment only flips a flag here; the file is never touched.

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

/// Segments cover `[0, duration)` without gaps, in order. Every change can be undone.
#[derive(Clone, Debug, PartialEq)]
pub struct EditList {
    duration: f64,
    segments: Vec<Segment>,
    undo: Vec<Vec<Segment>>,
    redo: Vec<Vec<Segment>>,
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
            undo: Vec::new(),
            redo: Vec::new(),
        }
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
        self.undo.push(self.segments.clone());
        self.redo.clear();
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
        let before = self.segments.clone();
        let ok = edit(self);
        if ok && self.segments != before {
            if self.undo.len() >= UNDO_DEPTH {
                self.undo.remove(0);
            }
            self.undo.push(before);
            self.redo.clear();
            true
        } else {
            self.segments = before;
            false
        }
    }

    /// "Start here": splits at `t` and removes every segment before it, as one undo step.
    pub fn trim_start(&mut self, t: f64) -> bool {
        self.one_step(|e| {
            let Some(i) = e.boundary_at(t) else {
                return false;
            };
            e.segments[..i].iter_mut().for_each(|s| s.kept = false);
            true
        })
    }

    /// "End here": splits at `t` and removes every segment after it, as one undo step.
    pub fn trim_end(&mut self, t: f64) -> bool {
        self.one_step(|e| {
            let Some(i) = e.boundary_at(t) else {
                return false;
            };
            e.segments[i..].iter_mut().for_each(|s| s.kept = false);
            true
        })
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

    /// Back to one kept segment, as one undo step.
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
                let now = std::mem::replace(&mut self.segments, prev);
                self.redo.push(now);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(next) => {
                let now = std::mem::replace(&mut self.segments, next);
                self.undo.push(now);
                true
            }
            None => false,
        }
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
    /// removed segment maps to the output position of the next kept part.
    pub fn output_time(&self, t: f64) -> f64 {
        if t >= self.duration {
            return self.kept_duration();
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
    fn trims_are_one_step() {
        let mut e = EditList::new(100.0);
        assert!(e.trim_start(10.0));
        assert_eq!(kept_flags(&e), vec![false, true]);
        assert!(e.trim_end(90.0));
        assert_eq!(kept_flags(&e), vec![false, true, false]);
        assert_eq!(e.kept_ranges(), vec![(10.0, 90.0)]);
        // Trimming at an existing boundary changes nothing more.
        assert!(!e.trim_start(10.002));
        assert!(!e.trim_start(0.0));
        assert!(!e.trim_end(100.0));
        assert!(e.undo());
        assert_eq!(kept_flags(&e), vec![false, true]);
        assert!(e.undo());
        assert_eq!(e.segments().len(), 1);
        assert!(!e.can_undo());
        // trim_start near an existing boundary reuses it.
        e.split(50.0);
        assert!(e.trim_start(50.001));
        assert_eq!(kept_flags(&e), vec![false, true]);
        assert_eq!(e.segments().len(), 2);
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
