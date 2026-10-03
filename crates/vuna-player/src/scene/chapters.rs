//! From cuts to chapters (D-093). Pure code, no mpv.
//!
//! The cut detectors say where the picture changes abruptly; that is every camera cut, and a film
//! has hundreds. A chapter list should only have the changes of place or setting. So every cut
//! gets a *significance*, how different the pictures a few seconds before and after it are, and
//! the weakest cuts are dropped one by one (the shots around a dropped cut become one scene,
//! whose neighbours are then compared again) until what is left is distinct enough, not too
//! many for the length of the video and not too short.

use super::analysis::{Sample, Signature};

/// Cuts whose two sides are less different than this are noise (D-100): the same room, the same
/// light. Any visible change is above it. It does not grow with the length of the video.
const NOISE_FLOOR: f32 = 0.08;
/// When there are more cuts than the budget has room for, the cuts that stand out are kept: those
/// above the median of all candidates plus this many robust standard deviations (1.4826 MAD) ...
const OUTSTANDING_SIGMAS: f32 = 1.5;
/// ... but a cut at least this different is never dropped for being ordinary: the measured
/// changes of place of `scenes-rooms.mp4` score 0.78 and 0.81, its cuts inside one place up to
/// 0.42, the unrelated test patterns of `scenes.mp4` 0.32 to 0.64.
const OUTSTANDING_CAP: f32 = 0.45;
/// A video of every started 5 minutes gets at least one chapter start, if it has any candidate.
const GUARANTEE_SECONDS: f64 = 300.0;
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
    /// Chapter starts a video with candidate cuts gets in any case.
    pub(super) guaranteed: usize,
}

impl Policy {
    pub(super) fn for_duration(duration: f64) -> Self {
        let duration = duration.max(0.0);
        let budget = MIN_BUDGET
            .max(duration / BUDGET_SECONDS_PER_CHAPTER)
            .max(20.0 - duration / 12.0);
        let max_chapters = (budget.round() as usize).clamp(1, HARD_CAP);
        Self {
            min_len: (duration / 20.0).clamp(MIN_LEN_FLOOR, MIN_LEN_CAP),
            max_chapters,
            guaranteed: ((duration / GUARANTEE_SECONDS).ceil() as usize).min(max_chapters - 1),
        }
    }
}

/// Why a cut was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reason {
    /// The chapter next to it was too short.
    MinLength,
    /// The chapter next to it was too short, and the scenes on both sides of it look alike.
    Alike,
    /// Below the floor of the pass.
    Floor,
    /// More chapters than the budget, and it was the weakest.
    Budget,
}

impl Reason {
    pub(super) fn describe(self) -> &'static str {
        match self {
            Self::MinLength => "minimum length",
            Self::Alike => "minimum length, scenes on both sides alike",
            Self::Floor => "below the floor",
            Self::Budget => "budget",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Step {
    pub(super) pass: &'static str,
    pub(super) time: f64,
    pub(super) significance: f32,
    pub(super) reason: Reason,
}

/// What [`select_traced`] found out besides the chapter starts.
#[derive(Debug, Default)]
pub(super) struct Selection {
    pub(super) cuts: Vec<f64>,
    /// The candidates (time, significance among their neighbours) before anything was dropped.
    pub(super) candidates: Vec<(f64, f32)>,
    /// The floor of the outstanding pass, if it ran.
    pub(super) outstanding: Option<f32>,
    pub(super) steps: Vec<Step>,
    /// The pass whose result was taken.
    pub(super) pass: &'static str,
}

/// The cuts that start chapters. `samples` are the analysed pictures in time order, `cuts` the
/// candidate times (increasing, after 0), `forced` those of them that are fades to black (a
/// chapter break whatever the pictures on both sides look like; only the minimum length and the
/// budget can drop one). The result is a subset of `cuts`, in order; the first
/// chapter (0) is implicit. `duration` of 0 means unknown: the last sample's time is used.
#[cfg(test)]
pub(super) fn select(samples: &[Sample], cuts: &[f64], duration: f64, policy: Policy) -> Vec<f64> {
    select_traced(samples, cuts, &[], duration, policy).cuts
}

/// What a pass of merging may keep.
#[derive(Clone, Copy)]
struct Limits {
    pass: &'static str,
    /// Smallest significance of a kept cut.
    floor: f32,
    /// Most chapters, the one at 0 included.
    max_chapters: usize,
}

/// [`select`] with the reasoning.
///
/// 1. The weakest cuts are dropped one by one while one is below [`NOISE_FLOOR`], there are more
///    chapters than the budget or a chapter is too short.
/// 2. If the budget forced cuts out, there are more changes than a chapter list holds. Then the
///    cuts that stand out among all candidates are what is wanted (a second pass with a floor
///    from the distribution of this video's significances, so that a video of soft cuts only
///    gets its strongest, and a video of strong cuts keeps all it has room for).
/// 3. A video with candidates always gets [`Policy::guaranteed`] of them, the strongest the
///    minimum length allows, however small they are.
pub(super) fn select_traced(
    samples: &[Sample],
    cuts: &[f64],
    forced: &[f64],
    duration: f64,
    policy: Policy,
) -> Selection {
    let end = if duration > 0.0 {
        duration
    } else {
        samples.last().map_or(0.0, |s| s.time)
    };
    let mut all: Vec<Cut> = cuts
        .iter()
        .filter(|t| t.is_finite() && **t > 0.0)
        .map(|&time| Cut {
            time,
            significance: 0.0,
            forced: forced.contains(&time),
        })
        .collect();
    all.dedup_by(|b, a| b.time <= a.time);
    for i in 0..all.len() {
        all[i].significance = significance(samples, &all, i, end);
    }
    let mut out = Selection {
        candidates: all.iter().map(|c| (c.time, c.significance)).collect(),
        ..Selection::default()
    };
    // Candidates nobody has a picture of say nothing about the video.
    let wanted = if samples.is_empty() {
        0
    } else {
        policy.guaranteed.min(all.len())
    };
    let budget = policy.max_chapters;

    let mut chosen = merge(
        samples,
        &all,
        end,
        policy,
        Limits {
            pass: "noise floor",
            floor: NOISE_FLOOR,
            max_chapters: budget,
        },
        &mut out,
    );
    if chosen.over_budget {
        let ordinary: Vec<(f64, f32)> = all
            .iter()
            .filter(|c| !c.forced)
            .map(|c| (c.time, c.significance))
            .collect();
        let floor = outstanding_floor(&ordinary);
        out.outstanding = Some(floor);
        chosen = merge(
            samples,
            &all,
            end,
            policy,
            Limits {
                pass: "outstanding",
                floor,
                max_chapters: budget,
            },
            &mut out,
        );
    }
    if chosen.cuts.len() < wanted {
        chosen = merge(
            samples,
            &all,
            end,
            policy,
            Limits {
                pass: "guarantee",
                floor: 0.0,
                max_chapters: wanted + 1,
            },
            &mut out,
        );
    }
    out.pass = chosen.pass;
    out.cuts = chosen.cuts;
    out
}

/// The floor for the cuts that stand out: the median of the candidates plus a few robust
/// deviations, kept between the noise and the size no cut is ordinary beyond.
fn outstanding_floor(candidates: &[(f64, f32)]) -> f32 {
    let mut sorted: Vec<f32> = candidates.iter().map(|c| c.1).collect();
    let median = median_of(&mut sorted);
    let mut deviations: Vec<f32> = sorted.iter().map(|v| (v - median).abs()).collect();
    let mad = median_of(&mut deviations);
    (median + OUTSTANDING_SIGMAS * 1.4826 * mad).clamp(NOISE_FLOOR, OUTSTANDING_CAP)
}

fn median_of(values: &mut [f32]) -> f32 {
    values.sort_by(f32::total_cmp);
    match values.len() {
        0 => 0.0,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2.0,
    }
}

struct Pass {
    pass: &'static str,
    cuts: Vec<f64>,
    /// The budget, not the floor, dropped a cut.
    over_budget: bool,
}

/// Drops cuts from all candidates until the [`Limits`] and the minimum length hold.
fn merge(
    samples: &[Sample],
    all: &[Cut],
    end: f64,
    policy: Policy,
    limits: Limits,
    out: &mut Selection,
) -> Pass {
    let mut kept = all.to_vec();
    let mut over_budget = false;
    while !kept.is_empty() {
        let (first, count, reason) = if let Some(i) = shortest_chapter(&kept, end, policy.min_len) {
            let alike_below = limits.floor.max(NOISE_FLOOR);
            let (first, count) = short_chapter_cuts(samples, &kept, i, end, alike_below);
            let reason = if count > 1 {
                Reason::Alike
            } else {
                Reason::MinLength
            };
            (first, count, reason)
        } else {
            let weakest = (0..kept.len())
                .min_by(|&a, &b| kept[a].significance.total_cmp(&kept[b].significance))
                .unwrap_or(0);
            let below = kept[weakest].significance < limits.floor;
            let crowded = kept.len() >= limits.max_chapters;
            if !below && !crowded {
                break;
            }
            over_budget |= crowded && !below;
            let reason = if below { Reason::Floor } else { Reason::Budget };
            (weakest, 1, reason)
        };
        for cut in &kept[first..first + count] {
            out.steps.push(Step {
                pass: limits.pass,
                time: cut.time,
                significance: cut.significance,
                reason,
            });
        }
        kept.drain(first..first + count);
        // The scenes on both sides of the dropped cuts changed: compare their cuts again.
        for i in first.saturating_sub(1)..(first + 1).min(kept.len()) {
            kept[i].significance = significance(samples, &kept, i, end);
        }
    }
    Pass {
        pass: limits.pass,
        cuts: kept.into_iter().map(|c| c.time).collect(),
        over_budget,
    }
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
    floor: f32,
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
            // A fade to black is a break of its own: it is never one of a pair of cuts around a
            // flash.
            let alike = !(cuts[before].forced || cuts[after].forced)
                && difference(
                    samples,
                    scene_start,
                    cuts[before].time,
                    cuts[after].time,
                    scene_end,
                ) < floor;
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
    /// A fade to black.
    forced: bool,
}

/// What a fade to black counts for, however alike the scenes on both sides look: more than any
/// ordinary cut, which are ranked by how different the scenes are (at most about 0.8).
const FADE_SIGNIFICANCE: f32 = 0.9;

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
    let measured = difference(samples, scene_start, time, time, scene_end);
    if cuts[i].forced {
        measured.max(FADE_SIGNIFICANCE)
    } else {
        measured
    }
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

    /// One sample per second; `scenes` lists (length in seconds, picture).
    fn film_of(scenes: &[(u32, Signature)]) -> (Vec<Sample>, Vec<f64>) {
        let mut samples = Vec::new();
        let mut cuts = Vec::new();
        let mut at = 0;
        for (i, (len, sig)) in scenes.iter().enumerate() {
            if i > 0 {
                cuts.push(f64::from(at));
            }
            for s in 0..*len {
                samples.push(Sample {
                    time: f64::from(at + s),
                    sig: sig.clone(),
                });
            }
            at += len;
        }
        (samples, cuts)
    }

    fn pick_of(scenes: &[(u32, Signature)]) -> Vec<f64> {
        let (samples, cuts) = film_of(scenes);
        let duration = samples.len() as f64;
        select(&samples, &cuts, duration, Policy::for_duration(duration))
    }

    /// The same place seen a little differently: `share` of the way to the next palette.
    fn soft(share: f32) -> Signature {
        pic(0, 0.3).blend(&pic(1, 0.3), share)
    }

    #[test]
    fn low_contrast_footage_still_gets_chapters() {
        // 20 minutes of 30 s shots whose neighbours differ by 0.13 only (and a few by more): the
        // absolute floor of D-093 (0.45) removed everything.
        let scenes: Vec<_> = (0..40)
            .map(|i| {
                (
                    30,
                    soft(if i % 2 == 0 {
                        0.0
                    } else {
                        0.2 + 0.01 * (i % 7) as f32
                    }),
                )
            })
            .collect();
        let kept = pick_of(&scenes);
        let policy = Policy::for_duration(1200.0);
        assert!(kept.len() >= policy.guaranteed, "{kept:?}");
        assert!(kept.len() < policy.max_chapters, "{kept:?}");
        assert!(kept.windows(2).all(|w| w[1] - w[0] >= policy.min_len));
        assert_eq!(kept, pick_of(&scenes));
    }

    #[test]
    fn a_video_with_candidates_is_never_without_chapters() {
        // Three 150 s shots differing below the noise floor: 450 s are two guaranteed starts.
        let scenes = [(150, soft(0.0)), (150, soft(0.05)), (150, soft(0.0))];
        assert_eq!(Policy::for_duration(450.0).guaranteed, 2);
        assert_eq!(pick_of(&scenes), [150.0, 300.0]);
        // The strongest come first when there is room for only some.
        let scenes = [
            (250, soft(0.0)),
            (250, soft(0.04)),
            (250, soft(0.0)),
            (250, soft(0.07)),
        ];
        let kept = pick_of(&scenes);
        assert_eq!(kept.len(), 3);
        // A candidate that cannot keep the minimum length does not make a chapter.
        assert!(pick_of(&[(100, soft(0.0)), (2, soft(0.05)), (98, soft(0.0))]).is_empty());
    }

    #[test]
    fn noise_is_dropped_when_there_is_room() {
        // A 3 minute video: one guaranteed start, taken by the big change, not by the noise.
        let scenes = [(60, soft(0.0)), (60, soft(0.04)), (60, pic(6, 0.8))];
        assert_eq!(pick_of(&scenes), [120.0]);
    }

    #[test]
    fn big_changes_come_first_among_soft_ones() {
        // 20 minutes: a soft cut every 30 s and a change of place at 400 s and 800 s.
        let mut scenes = Vec::new();
        for i in 0..40 {
            let place = if (13..27).contains(&i) {
                pic(6, 0.8)
            } else {
                pic(0, 0.3)
            };
            let share = if i % 2 == 0 { 0.0 } else { 0.22 };
            let soft_part = soft(share);
            scenes.push((
                30,
                if (13..27).contains(&i) {
                    place.blend(&soft_part, 0.2)
                } else {
                    soft_part
                },
            ));
        }
        let kept = pick_of(&scenes);
        assert!(kept.contains(&390.0), "{kept:?}");
        assert!(kept.contains(&810.0), "{kept:?}");
        assert!(kept.len() < Policy::for_duration(1200.0).max_chapters);
    }

    fn pick_with_fades(scenes: &[(u32, usize, f32)], cuts: &[f64], forced: &[f64]) -> Vec<f64> {
        let (samples, _) = film(scenes);
        let duration = samples.len() as f64;
        select_traced(
            &samples,
            cuts,
            forced,
            duration,
            Policy::for_duration(duration),
        )
        .cuts
    }

    #[test]
    fn a_fade_to_black_counts_for_more_than_any_cut_whatever_the_scenes_look_like() {
        // The same place before and after (a later scene in the same room): the cut is noise,
        // the fade a break of the film.
        let (samples, _) = film(&[(200, 0, 0.3), (200, 0, 0.3)]);
        let policy = Policy::for_duration(400.0);
        let plain = select_traced(&samples, &[200.0], &[], 400.0, policy);
        assert!(plain.candidates[0].1 < 0.01, "{:?}", plain.candidates);
        let fade = select_traced(&samples, &[200.0], &[200.0], 400.0, policy);
        assert!(
            fade.candidates[0].1 >= FADE_SIGNIFICANCE,
            "{:?}",
            fade.candidates
        );
        assert_eq!(fade.cuts, [200.0]);
    }

    #[test]
    fn fades_are_not_dropped_as_alike_next_to_a_flash() {
        // A short chapter between two cuts that look alike drops both cuts, unless one is a
        // fade.
        let scenes = [(100, 0, 0.3), (2, 6, 0.8), (100, 0, 0.3)];
        assert_eq!(
            pick_with_fades(&scenes, &[100.0, 102.0], &[]),
            [] as [f64; 0]
        );
        assert_eq!(pick_with_fades(&scenes, &[100.0, 102.0], &[100.0]), [100.0]);
    }

    #[test]
    fn fades_win_the_budget_over_ordinary_cuts() {
        // Twelve minutes have room for 6 chapters: the three fades stay though the cuts between
        // places are as different.
        let scenes = [
            (120, 0, 0.3),
            (120, 6, 0.8),
            (120, 0, 0.3),
            (120, 6, 0.8),
            (120, 0, 0.3),
            (120, 6, 0.8),
        ];
        let cuts = [120.0, 240.0, 360.0, 480.0, 600.0];
        let kept = pick_with_fades(&scenes, &cuts, &[240.0, 480.0]);
        assert!(kept.contains(&240.0) && kept.contains(&480.0), "{kept:?}");
        assert!(kept.len() < Policy::for_duration(720.0).max_chapters);
    }

    #[test]
    fn a_fade_too_close_to_the_start_or_the_end_makes_no_tiny_chapter() {
        let scenes = [(200, 0, 0.3)];
        // 1 s after the start and 1 s before the end: shorter than the minimum length.
        assert_eq!(
            pick_with_fades(&scenes, &[1.0, 199.0], &[1.0, 199.0]),
            [] as [f64; 0]
        );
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
