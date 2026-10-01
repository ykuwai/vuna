//! From cuts to chapters (D-093). Pure code, no mpv.
//!
//! The cut detectors say where the picture changes abruptly; that is every camera cut, and a film
//! has hundreds. A chapter list should only have the changes of place or setting. So every cut
//! gets a *significance*, how different the pictures a few seconds before and after it are, and
//! the weakest cuts are dropped one by one (the shots around a dropped cut become one scene,
//! whose neighbours are then compared again) until what is left is distinct enough, not too
//! many for the length of the video and not too short.

use super::analysis::{Sample, Signature};

/// Cuts whose two sides are less different than this are not chapter starts: 0.15 plus a
/// 1200th of the video's seconds, between 0.24 (a minute) and 0.45 (6 minutes and longer). A short
/// clip has few cuts and may keep the smaller changes, a long film needs the large ones.
/// Measured: the cuts inside one place of `scenes-rooms.mp4` score up to 0.42 and its changes of
/// place 0.78 and 0.81; the unrelated test patterns of `scenes.mp4` score from 0.32.
const SIGNIFICANCE_BASE: f32 = 0.15;
const SIGNIFICANCE_PER_SECOND: f32 = 1.0 / 1200.0;
const SIGNIFICANCE_RANGE: (f32, f32) = (0.24, 0.45);
/// How far (seconds) on each side of a cut the pictures are averaged, within the neighbouring
/// scene.
const WINDOW: f64 = 12.0;
/// Chapters are at least a twentieth of the video long, between these many seconds ...
const MIN_LEN_FLOOR: f64 = 3.0;
const MIN_LEN_CAP: f64 = 25.0;
/// ... and there are at most a chapter per 2 minutes (at least this many), and never more than
/// the hard cap. Short clips are allowed more (they are limited by the minimum length instead).
const MIN_BUDGET: f64 = 4.0;
const BUDGET_SECONDS_PER_CHAPTER: f64 = 120.0;
const HARD_CAP: usize = 40;

/// What makes a cut a chapter start for a video of one length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Policy {
    /// Shortest chapter (seconds).
    pub(super) min_len: f64,
    /// Most chapters, the one at 0 included.
    pub(super) max_chapters: usize,
    /// Smallest significance of a kept cut.
    pub(super) min_significance: f32,
}

impl Policy {
    pub(super) fn for_duration(duration: f64) -> Self {
        let duration = duration.max(0.0);
        let budget = MIN_BUDGET
            .max(duration / BUDGET_SECONDS_PER_CHAPTER)
            .max(20.0 - duration / 12.0);
        Self {
            min_len: (duration / 20.0).clamp(MIN_LEN_FLOOR, MIN_LEN_CAP),
            max_chapters: (budget.round() as usize).clamp(1, HARD_CAP),
            min_significance: (SIGNIFICANCE_BASE + duration as f32 * SIGNIFICANCE_PER_SECOND)
                .clamp(SIGNIFICANCE_RANGE.0, SIGNIFICANCE_RANGE.1),
        }
    }
}

/// The cuts that start chapters. `samples` are the analysed pictures in time order, `cuts` the
/// candidate times (increasing, after 0). The result is a subset of `cuts`, in order; the first
/// chapter (0) is implicit. `duration` of 0 means unknown: the last sample's time is used.
pub(super) fn select(samples: &[Sample], cuts: &[f64], duration: f64, policy: Policy) -> Vec<f64> {
    let end = if duration > 0.0 {
        duration
    } else {
        samples.last().map_or(0.0, |s| s.time)
    };
    let mut kept: Vec<Cut> = cuts
        .iter()
        .filter(|t| t.is_finite() && **t > 0.0)
        .map(|&time| Cut {
            time,
            significance: 0.0,
        })
        .collect();
    kept.dedup_by(|b, a| b.time <= a.time);
    for i in 0..kept.len() {
        kept[i].significance = significance(samples, &kept, i, end);
    }
    while !kept.is_empty() {
        let (first, count) = if let Some(i) = shortest_chapter(&kept, end, policy.min_len) {
            short_chapter_cuts(samples, &kept, i, end, policy)
        } else {
            let weakest = (0..kept.len())
                .min_by(|&a, &b| kept[a].significance.total_cmp(&kept[b].significance))
                .unwrap_or(0);
            if kept[weakest].significance >= policy.min_significance
                && kept.len() < policy.max_chapters
            {
                break;
            }
            (weakest, 1)
        };
        kept.drain(first..first + count);
        // The scenes on both sides of the dropped cuts changed: compare their cuts again.
        for i in first.saturating_sub(1)..(first + 1).min(kept.len()) {
            kept[i].significance = significance(samples, &kept, i, end);
        }
    }
    kept.into_iter().map(|c| c.time).collect()
}

/// The cuts to drop for the too short chapter `i` (0 = the one before the first cut): the index
/// of the first and how many. The weaker of the two cuts around it, or both when the scenes on
/// either side are alike (a flash, an insert), since each of them alone would still look
/// different next to the chapter it was merged into.
fn short_chapter_cuts(
    samples: &[Sample],
    cuts: &[Cut],
    i: usize,
    end: f64,
    policy: Policy,
) -> (usize, usize) {
    match (i.checked_sub(1), (i < cuts.len()).then_some(i)) {
        (Some(before), Some(after)) => {
            let scene_start = if before == 0 {
                0.0
            } else {
                cuts[before - 1].time
            };
            let scene_end = cuts
                .get(after + 1)
                .map_or(end.max(cuts[after].time), |c| c.time);
            let alike = difference(
                samples,
                scene_start,
                cuts[before].time,
                cuts[after].time,
                scene_end,
            ) < policy.min_significance;
            if alike {
                (before, 2)
            } else if cuts[after].significance < cuts[before].significance {
                (after, 1)
            } else {
                (before, 1)
            }
        }
        (Some(before), None) => (before, 1),
        (None, Some(after)) => (after, 1),
        (None, None) => (0, 0),
    }
}

#[derive(Debug, Clone, Copy)]
struct Cut {
    time: f64,
    significance: f32,
}

/// The chapter (0 = the one before the first cut) that is shorter than `min_len`, the shortest
/// first.
fn shortest_chapter(cuts: &[Cut], end: f64, min_len: f64) -> Option<usize> {
    let length = |i: usize| {
        let start = if i == 0 { 0.0 } else { cuts[i - 1].time };
        let stop = cuts.get(i).map_or(end, |c| c.time);
        stop - start
    };
    (0..=cuts.len())
        .map(|i| (i, length(i)))
        .filter(|&(_, len)| len < min_len)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// How different the scene before `cuts[i]` looks from the scene after it: the pictures of each
/// side within [`WINDOW`] of the cut, up to the next cut.
fn significance(samples: &[Sample], cuts: &[Cut], i: usize, end: f64) -> f32 {
    let time = cuts[i].time;
    let scene_start = if i == 0 { 0.0 } else { cuts[i - 1].time };
    let scene_end = cuts.get(i + 1).map_or(end.max(time), |c| c.time);
    difference(samples, scene_start, time, time, scene_end)
}

/// How different the scene that ends at `left_end` (it starts at `scene_start`) looks from the one
/// that starts at `right_start` (it ends at `scene_end`), going by the pictures within [`WINDOW`]
/// of the meeting point.
fn difference(
    samples: &[Sample],
    scene_start: f64,
    left_end: f64,
    right_start: f64,
    scene_end: f64,
) -> f32 {
    let before = mean(
        samples,
        scene_start.max(left_end - WINDOW),
        left_end,
        Side::Before,
    );
    let after = mean(
        samples,
        right_start,
        scene_end.min(right_start + WINDOW),
        Side::After,
    );
    match (before, after) {
        (Some(a), Some(b)) => a.distance(&b),
        // No picture on a side (an empty stretch): nothing says it is different.
        _ => 0.0,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Before,
    After,
}

/// The mean signature of the samples in `from..to`. Keyframes can be further apart than the
/// window: then the one nearest to the cut, on the cut's own side of it, stands for the window.
fn mean(samples: &[Sample], from: f64, to: f64, side: Side) -> Option<Signature> {
    let first = samples.partition_point(|s| s.time < from);
    let last = samples.partition_point(|s| s.time < to);
    let inside = &samples[first..last];
    if inside.is_empty() {
        let nearest = match side {
            Side::Before => samples[..first].last(),
            Side::After => samples.get(last),
        }?;
        return Some(nearest.sig.clone());
    }
    Some(Signature::mean(inside.iter().map(|s| &s.sig)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of one palette (`hue` picks the colour bin) at a brightness.
    fn pic(hue: usize, level: f32) -> Signature {
        Signature::synthetic(hue, level)
    }

    /// One sample per second; `scenes` lists (length in seconds, palette, brightness).
    fn film(scenes: &[(u32, usize, f32)]) -> (Vec<Sample>, Vec<f64>) {
        let mut samples = Vec::new();
        let mut cuts = Vec::new();
        let mut at = 0;
        for (i, &(len, hue, level)) in scenes.iter().enumerate() {
            if i > 0 {
                cuts.push(f64::from(at));
            }
            for s in 0..len {
                samples.push(Sample {
                    time: f64::from(at + s),
                    sig: pic(hue, level),
                });
            }
            at += len;
        }
        (samples, cuts)
    }

    fn pick(scenes: &[(u32, usize, f32)]) -> Vec<f64> {
        let (samples, cuts) = film(scenes);
        let duration = samples.len() as f64;
        select(&samples, &cuts, duration, Policy::for_duration(duration))
    }

    #[test]
    fn policy_scales_with_length() {
        let short = Policy::for_duration(60.0);
        assert_eq!(short.min_len, 3.0);
        assert_eq!(short.max_chapters, 15);
        let six_minutes = Policy::for_duration(360.0);
        assert_eq!(six_minutes.min_len, 18.0);
        assert_eq!(six_minutes.max_chapters, 4);
        let two_hours = Policy::for_duration(7200.0);
        assert_eq!(two_hours.min_len, 25.0);
        assert_eq!(two_hours.max_chapters, 40);
        let hour = Policy::for_duration(3600.0);
        assert_eq!(hour.max_chapters, 30);
        let unknown = Policy::for_duration(0.0);
        assert_eq!(unknown.min_len, 3.0);
    }

    #[test]
    fn small_differences_merge_and_large_ones_stay() {
        // Palette 0 (indoor) with small changes of brightness, then palette 6 (outdoor), then
        // palette 0 again.
        let mut scenes = Vec::new();
        for i in 0..8 {
            scenes.push((10, 0, 0.30 + 0.02 * (i % 3) as f32));
        }
        for i in 0..8 {
            scenes.push((10, 6, 0.80 - 0.02 * (i % 3) as f32));
        }
        for i in 0..8 {
            scenes.push((10, 0, 0.30 + 0.02 * (i % 2) as f32));
        }
        assert_eq!(pick(&scenes), [80.0, 160.0]);
    }

    #[test]
    fn tiny_chapters_are_merged_even_when_different() {
        // A 4 second flash of another palette inside a 6 minute film is not a chapter.
        let scenes = [(100, 0, 0.3), (4, 6, 0.8), (100, 0, 0.3), (150, 6, 0.8)];
        assert_eq!(pick(&scenes), [204.0]);
    }

    #[test]
    fn short_clips_keep_their_close_cuts() {
        // 5 s shots in a 30 s clip are fine: the minimum length scales down.
        let scenes = [
            (5, 0, 0.3),
            (5, 3, 0.8),
            (5, 6, 0.2),
            (5, 9, 0.9),
            (5, 1, 0.4),
            (5, 7, 0.7),
        ];
        assert_eq!(pick(&scenes), [5.0, 10.0, 15.0, 20.0, 25.0]);
    }

    #[test]
    fn budget_follows_the_duration_and_is_never_exceeded() {
        // 60 distinct scenes of 30 s: 30 minutes, so 15 chapters at most; the most different
        // cuts stay (every other cut is a big step, the rest a medium one).
        let scenes: Vec<_> = (0..60)
            .map(|i| {
                (
                    30,
                    if i % 2 == 0 { 0 } else { 6 },
                    0.2 + 0.01 * (i % 7) as f32,
                )
            })
            .collect();
        let kept = pick(&scenes);
        assert_eq!(kept.len() + 1, Policy::for_duration(1800.0).max_chapters);
        assert!(kept.windows(2).all(|w| w[0] < w[1]));
        // Never more than the hard cap, however long.
        let long: Vec<_> = (0..400)
            .map(|i| (60, (i % 12) as usize, 0.1 + 0.002 * (i % 400) as f32))
            .collect();
        assert!(pick(&long).len() < HARD_CAP);
    }

    #[test]
    fn the_strongest_cuts_survive_a_tight_budget() {
        // Cuts of three sizes in a 12 minute film (budget 6 chapters).
        let mut scenes = Vec::new();
        for block in 0..4 {
            let hue = if block % 2 == 0 { 0 } else { 6 };
            for shot in 0..4 {
                // Small brightness steps inside the block, and a medium hue step in the middle.
                let hue = if shot >= 2 { hue + 1 } else { hue };
                scenes.push((45, hue, 0.4 + 0.01 * shot as f32));
            }
        }
        let kept = pick(&scenes);
        assert_eq!(kept.len() + 1, 6);
        for block in 1..4 {
            assert!(
                kept.contains(&(f64::from(block) * 180.0)),
                "block change {block} in {kept:?}"
            );
        }
    }

    #[test]
    fn result_is_ordered_a_subset_and_stable() {
        let scenes: Vec<_> = (0..30)
            .map(|i| (20, (i * 5 % 12) as usize, 0.2 + 0.02 * (i % 5) as f32))
            .collect();
        let (samples, cuts) = film(&scenes);
        let duration = samples.len() as f64;
        let policy = Policy::for_duration(duration);
        let kept = select(&samples, &cuts, duration, policy);
        assert!(kept.windows(2).all(|w| w[0] < w[1]));
        assert!(kept.iter().all(|k| cuts.contains(k)));
        assert!(kept.len() < policy.max_chapters);
        assert_eq!(kept, select(&samples, &cuts, duration, policy));
        // Chapters keep the minimum length, the tail included.
        let mut starts = vec![0.0];
        starts.extend(&kept);
        starts.push(duration);
        assert!(starts.windows(2).all(|w| w[1] - w[0] >= policy.min_len));
    }

    #[test]
    fn degenerate_input() {
        let policy = Policy::for_duration(100.0);
        assert!(select(&[], &[], 100.0, policy).is_empty());
        // Cuts without any picture are not chapters.
        assert!(select(&[], &[30.0, 60.0], 100.0, policy).is_empty());
        // Unsorted garbage in the candidates is ignored.
        let (samples, _) = film(&[(50, 0, 0.3), (50, 6, 0.8)]);
        let kept = select(&samples, &[f64::NAN, -1.0, 0.0, 50.0], 100.0, policy);
        assert_eq!(kept, [50.0]);
    }
}
