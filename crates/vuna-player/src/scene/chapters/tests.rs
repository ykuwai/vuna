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
