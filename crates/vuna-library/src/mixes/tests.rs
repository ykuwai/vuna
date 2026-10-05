use super::*;
use crate::test_support::{id, open_temp};
use std::path::Path;

/// A made-up word nobody else shares, so a filler file adds no theme of its own.
fn uniq(mut n: usize) -> String {
    let mut s = String::from("q");
    loop {
        s.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
        if n == 0 {
            return s;
        }
    }
}

/// `count` files in `folder`, `with` of them named with `word` (the rest are filler).
fn folder(
    name: &str,
    count: usize,
    with: usize,
    word: &str,
    seed: &mut usize,
) -> Vec<(String, String)> {
    (0..count)
        .map(|i| {
            *seed += 1;
            let file = if i < with {
                format!("{word}_{}_{:03}.mp4", uniq(*seed), i)
            } else {
                format!("{}_{}.mp4", uniq(*seed), uniq(*seed + 7919))
            };
            (name.to_owned(), file)
        })
        .collect()
}

fn run(files: &[(String, String)], dismissed: &[&str]) -> Vec<Mix> {
    let input: Vec<MixFile<'_>> = files
        .iter()
        .map(|(f, n)| MixFile { folder: f, name: n })
        .collect();
    let dismissed = dismissed.iter().map(|s| (*s).to_owned()).collect();
    suggest(&input, &dismissed)
}

fn keys(mixes: &[Mix]) -> Vec<&str> {
    mixes.iter().map(|m| m.key.as_str()).collect()
}

#[test]
fn a_word_across_folders_is_suggested() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        files.extend(folder(dir, 12, 2, "Alpine", &mut seed));
    }
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["alpine"]);
    assert_eq!(mixes[0].label, "Alpine");
    assert_eq!(mixes[0].members.len(), 8);
    for &m in &mixes[0].members {
        assert!(files[m].1.starts_with("Alpine"));
    }
}

#[test]
fn a_word_in_most_of_a_folder_is_that_folders_own_and_is_not_offered() {
    let mut seed = 0;
    let mut files = folder("/v/trip", 10, 10, "Holiday", &mut seed);
    files.extend(folder("/v/other", 10, 0, "x", &mut seed));
    assert!(run(&files, &[]).is_empty());
}

#[test]
fn a_broad_word_does_not_count_in_the_folder_where_it_is_broad() {
    // "beach" is half of folder a, so only the 2 files of b and c remain: too few.
    let mut seed = 0;
    let mut files = folder("/v/a", 10, 5, "beach", &mut seed);
    files.extend(folder("/v/b", 10, 1, "beach", &mut seed));
    files.extend(folder("/v/c", 10, 1, "beach", &mut seed));
    assert!(run(&files, &[]).is_empty());
    // With enough elsewhere it is offered, without the files of the broad folder.
    for dir in ["/v/d", "/v/e", "/v/f", "/v/g", "/v/h"] {
        files.extend(folder(dir, 10, 1, "beach", &mut seed));
    }
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["beach"]);
    assert_eq!(mixes[0].members.len(), 7);
    assert!(mixes[0].members.iter().all(|&m| files[m].0 != "/v/a"));
}

#[test]
fn a_small_part_of_one_folder_is_offered() {
    let mut seed = 0;
    let files = folder("/v/all", 40, 8, "sunset", &mut seed);
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["sunset"]);
    assert_eq!(mixes[0].members.len(), 8);
}

#[test]
fn groups_that_are_too_small_or_too_large_are_not_offered() {
    let mut seed = 0;
    let mut few = folder("/v/a", 40, 2, "river", &mut seed);
    few.extend(folder("/v/b", 40, 1, "river", &mut seed));
    assert!(run(&few, &[]).is_empty());

    // 12 folders with 6 of 20 each: 72 files across folders is too many, so the group across
    // folders is cut down to 50 taken from every folder in turn.
    let mut many = Vec::new();
    for i in 0..12 {
        many.extend(folder(&format!("/v/{i}"), 20, 6, "forest", &mut seed));
    }
    let mixes = run(&many, &[]);
    assert!(mixes.iter().all(|m| m.members.len() <= MAX_FILES));
    let across = mixes.iter().find(|m| m.members.len() == MAX_FILES).unwrap();
    for i in 0..12 {
        let dir = format!("/v/{i}");
        assert!(across.members.iter().any(|&m| many[m].0 == dir), "{dir}");
    }
}

#[test]
fn four_files_are_enough_for_a_group() {
    assert_eq!(MIN_FILES, 4);
    let mut seed = 0;
    let mut files = folder("/v/a", 30, 2, "marble", &mut seed);
    files.extend(folder("/v/b", 30, 2, "marble", &mut seed));
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["marble"]);
    assert_eq!(mixes[0].members.len(), 4);
}

#[test]
fn files_in_small_folders_still_count_for_a_group_across_folders() {
    // Every file of three 3-file folders has the word: nothing to say about any one folder.
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c"] {
        files.extend(folder(dir, 3, 3, "delta", &mut seed));
    }
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["delta"]);
    assert_eq!(mixes[0].members.len(), 9);
}

#[test]
fn the_folder_share_applies_from_ten_files_and_a_small_folder_offers_half_at_most() {
    let mut seed = 0;
    // 4 of 10 is over 30%, 3 of 10 is not: the other folders have 2 each.
    let mut files = folder("/v/big", 10, 4, "ember", &mut seed);
    for dir in ["/v/b", "/v/c", "/v/d"] {
        files.extend(folder(dir, 12, 2, "ember", &mut seed));
    }
    let mixes = run(&files, &[]);
    assert_eq!(mixes[0].members.len(), 6);
    assert!(mixes[0].members.iter().all(|&m| files[m].0 != "/v/big"));

    // Inside one folder of 8: 4 is half and fine, 5 is the better part of it.
    let half = folder("/v/small", 8, 4, "cinder", &mut seed);
    assert_eq!(keys(&run(&half, &[])), ["cinder"]);
    let most = folder("/v/small", 8, 5, "cinder", &mut seed);
    assert!(run(&most, &[]).is_empty());
}

#[test]
fn a_group_held_mostly_by_one_folder_is_offered_only_for_that_folder() {
    let mut seed = 0;
    let mut files = folder("/v/a", 40, 8, "canyon", &mut seed);
    files.extend(folder("/v/b", 20, 2, "canyon", &mut seed));
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["canyon"]);
    assert_eq!(mixes[0].members.len(), 8);
    assert!(mixes[0].members.iter().all(|&m| files[m].0 == "/v/a"));
}

#[test]
fn japanese_words_are_found_and_the_longest_piece_names_the_group() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/あ", "/v/い", "/v/う"] {
        let mut part = folder(dir, 14, 0, "x", &mut seed);
        for (i, f) in part.iter_mut().take(2).enumerate() {
            f.1 = format!("京都旅行_{}_{i}.mp4", uniq(seed + i));
        }
        for (i, f) in part.iter_mut().skip(2).take(2).enumerate() {
            f.1 = format!("{}アルプス散歩{i}.mkv", uniq(seed + i + 40));
        }
        files.extend(part);
    }
    let mixes = run(&files, &[]);
    let found = keys(&mixes);
    assert!(found.contains(&"京都旅行"), "{found:?}");
    assert!(found.contains(&"アルプス"), "{found:?}");
    assert!(!found.contains(&"京都"), "{found:?}");
    assert!(!found.contains(&"アルプ"), "{found:?}");
}

#[test]
fn decomposed_and_full_width_names_match_the_plain_ones() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b"] {
        files.extend(folder(dir, 20, 0, "x", &mut seed));
    }
    let names = [
        "ガーデン_a.mp4",
        "カ\u{3099}ーテ\u{3099}ン_b.mp4",
        "ガーデン_c.mp4",
        "Ａｌｐｉｎｅ one.mp4",
        "alpine two.mp4",
        "ALPINE three.mp4",
        "Alpine four.mp4",
        "Alpine five.mp4",
        "ホ\u{3099}ホ\u{309A}.mp4",
    ];
    for (i, n) in names.iter().enumerate() {
        files[i * 4 + 1].1 = (*n).to_owned();
    }
    for (i, n) in ["ガーデン", "ガーデン", "ガーデン"].iter().enumerate() {
        files[30 + i].1 = format!("{n}{i}.mp4");
    }
    files[34].1 = "カ\u{3099}ーテ\u{3099}ン4.mp4".to_owned();
    files[35].1 = "カ\u{3099}ーテ\u{3099}ン5.mp4".to_owned();
    let mixes = run(&files, &[]);
    let garden = mixes.iter().find(|m| m.key == "ガーデン").expect("garden");
    assert_eq!(garden.members.len(), 8);
    let alpine = mixes.iter().find(|m| m.key == "alpine").expect("alpine");
    assert_eq!(alpine.members.len(), 5);
    assert_eq!(alpine.label, "Alpine");
}

#[test]
fn numbers_dates_quality_words_and_camera_names_are_not_themes() {
    let mut files = Vec::new();
    let mut seed = 0;
    for dir in ["/v/a", "/v/b", "/v/c"] {
        for i in 0..20 {
            seed += 1;
            files.push((
                dir.to_owned(),
                format!(
                    "IMG_{:04} 2023-01-{:02} 1080p 60fps final copy HD part2 {}.mp4",
                    seed,
                    i + 1,
                    uniq(seed)
                ),
            ));
        }
    }
    assert!(run(&files, &[]).is_empty());
}

#[test]
fn the_same_names_in_any_order_give_the_same_suggestions() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        files.extend(folder(dir, 30, 4, "glacier", &mut seed));
        files.extend(folder(&format!("{dir}x"), 25, 3, "harbor", &mut seed));
        files.extend(folder(&format!("{dir}y"), 25, 3, "lantern", &mut seed));
    }
    let describe = |files: &[(String, String)]| -> Vec<(String, Vec<(String, String)>)> {
        run(files, &[])
            .into_iter()
            .map(|m| {
                (
                    m.label,
                    m.members.iter().map(|&i| files[i].clone()).collect(),
                )
            })
            .collect()
    };
    let first = describe(&files);
    assert!(first.len() >= 3);
    let mut reversed = files.clone();
    reversed.reverse();
    assert_eq!(describe(&reversed), first);
    let mut rotated = files.clone();
    rotated.rotate_left(37);
    assert_eq!(describe(&rotated), first);
}

/// `words` themes, each in 2 files of every one of four folders.
fn themes(words: usize) -> Vec<(String, String)> {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        for k in 0..words {
            files.extend(folder(dir, 10, 2, &format!("w{}", uniq(k)), &mut seed));
        }
    }
    files
}

#[test]
fn many_suggestions_are_returned_up_to_the_limit_and_a_dismissed_word_makes_room() {
    let files = themes(55);
    let all = run(&files, &[]);
    assert_eq!(all.len(), MAX_SUGGESTIONS);
    assert!(all.iter().all(|m| m.members.len() == 8));
    let first = all[0].key.clone();
    let after = run(&files, &[first.as_str()]);
    assert_eq!(after.len(), MAX_SUGGESTIONS);
    assert!(after.iter().all(|m| m.key != first));
    assert!(after.iter().any(|m| !all.iter().any(|a| a.key == m.key)));
    // Fewer themes, fewer suggestions.
    assert_eq!(run(&themes(7), &[]).len(), 7);
}

#[test]
fn the_page_order_puts_a_different_group_before_one_that_repeats_a_chosen_one() {
    // alpha and bravo share 3 of their 8 files (under the overlap limit); charlie shares none.
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        files.extend(folder(dir, 20, 0, "x", &mut seed));
    }
    let name = |files: &mut Vec<(String, String)>, f: usize, slot: usize, text: &str| {
        files[f * 20 + slot].1 = format!("{text}_{}.mp4", uniq(f * 20 + slot + 500));
    };
    for f in 0..4 {
        name(
            &mut files,
            f,
            0,
            if f < 3 { "alpha_bravo" } else { "alpha" },
        );
        name(&mut files, f, 1, "alpha");
        name(&mut files, f, 10, "charlie");
        name(&mut files, f, 11, "charlie");
    }
    for f in 0..3 {
        name(&mut files, f, 2, "bravo");
    }
    name(&mut files, 3, 2, "bravo");
    name(&mut files, 3, 3, "bravo");
    let mixes = run(&files, &[]);
    assert_eq!(keys(&mixes), ["alpha", "charlie", "bravo"]);
}

#[test]
fn a_group_that_is_the_same_idea_as_a_chosen_one_is_left_out() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        files.extend(folder(dir, 20, 0, "x", &mut seed));
    }
    for f in 0..4 {
        for slot in 0..2 {
            files[f * 20 + slot].1 = format!("alpha_bravo_{}.mp4", uniq(f * 20 + slot + 500));
        }
    }
    assert_eq!(keys(&run(&files, &[])).len(), 1);
}

#[test]
fn dismissing_a_japanese_word_hides_its_pieces() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b"] {
        files.extend(folder(dir, 30, 0, "x", &mut seed));
    }
    for i in 0..8 {
        files[i * 7].1 = format!("京都旅行{i}.mp4");
    }
    assert_eq!(keys(&run(&files, &[])), ["京都旅行"]);
    assert!(run(&files, &["京都旅行"]).is_empty());
}

#[test]
fn a_library_without_enough_files_suggests_nothing() {
    let mut seed = 0;
    let files = folder("/v/a", 4, 4, "tiny", &mut seed);
    assert!(run(&files, &[]).is_empty());
    assert!(run(&[], &[]).is_empty());
}

#[test]
fn twenty_thousand_names_are_quick() {
    let mut seed = 0;
    let mut files = Vec::new();
    for i in 0..200 {
        files.extend(folder(&format!("/v/{i}"), 100, 6, "ridge", &mut seed));
    }
    let started = std::time::Instant::now();
    let mixes = run(&files, &[]);
    assert!(!mixes.is_empty());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn known_videos_lists_each_video_once_at_its_latest_path() {
    let (_dir, lib) = open_temp();
    lib.record_open(&id(1), Path::new("/v/a/one.mp4"), "one", None)
        .unwrap();
    lib.record_open(&id(1), Path::new("/v/b/one.mp4"), "one", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/a/two.mp4"), "two", None)
        .unwrap();
    lib.remember_path(&id(3), Path::new("/v/c/three.mp4"))
        .unwrap();
    let mut paths: Vec<_> = lib
        .known_videos()
        .unwrap()
        .into_iter()
        .map(|k| k.path)
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        [
            Path::new("/v/a/two.mp4"),
            Path::new("/v/b/one.mp4"),
            Path::new("/v/c/three.mp4")
        ]
    );
}

fn pool(words: usize) -> Vec<Mix> {
    let files = themes(words);
    run(&files, &[])
}

fn shown(pool: &[Mix], seed: u64, sharpness: f64, last: &[String], n: usize) -> Vec<String> {
    rotate(pool.to_vec(), seed, sharpness, last)
        .into_iter()
        .take(n)
        .map(|m| m.key)
        .collect()
}

#[test]
fn the_same_seed_gives_the_same_view_and_other_seeds_give_other_ones() {
    let pool = pool(30);
    assert_eq!(pool.len(), 30);
    assert_eq!(shown(&pool, 7, 3.0, &[], 3), shown(&pool, 7, 3.0, &[], 3));
    let views: std::collections::HashSet<Vec<String>> =
        (0..20).map(|s| shown(&pool, s, 3.0, &[], 3)).collect();
    assert!(views.len() >= 10, "{}", views.len());
}

#[test]
fn a_view_is_every_group_once_and_dropping_one_keeps_the_others_in_order() {
    let pool = pool(12);
    let all = shown(&pool, 3, 1.0, &[], 12);
    let mut sorted = all.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 12);
    let gone = all[4].clone();
    let rest: Vec<Mix> = pool.iter().filter(|m| m.key != gone).cloned().collect();
    let after = shown(&rest, 3, 1.0, &[], 11);
    let mut expect = all.clone();
    expect.retain(|k| *k != gone);
    assert_eq!(after, expect);
}

#[test]
fn higher_scores_come_first_more_often() {
    let mut pool = pool(10);
    for (i, m) in pool.iter_mut().enumerate() {
        m.score = if i == 0 { 0.9 } else { 0.5 };
    }
    let best = pool[0].key.clone();
    let firsts = (0..200)
        .filter(|&s| shown(&pool, s, 3.0, &[], 1)[0] == best)
        .count();
    // Well above the 1 in 10 of a plain shuffle, and far from always.
    assert!(firsts > 40 && firsts < 140, "{firsts}");
}

#[test]
fn the_set_shown_last_time_does_not_come_back_whole_while_the_pool_allows() {
    let pool = pool(5);
    for seed in 0..40 {
        let first = shown(&pool, seed, 3.0, &[], 3);
        let again = shown(&pool, seed, 3.0, &first, 3);
        let (mut a, mut b) = (first.clone(), again.clone());
        a.sort();
        b.sort();
        assert_ne!(a, b, "seed {seed}");
    }
}

#[test]
fn a_small_pool_degrades_gracefully() {
    let pool = pool(2);
    assert_eq!(shown(&pool, 1, 3.0, &[], 3).len(), 2);
    let last: Vec<String> = pool.iter().map(|m| m.key.clone()).collect();
    assert_eq!(shown(&pool, 1, 3.0, &last, 3).len(), 2);
    assert!(rotate(Vec::new(), 1, 3.0, &[]).is_empty());
}

#[test]
fn nearly_the_same_groups_are_kept_apart_in_a_view() {
    // alpha and bravo share 3 of 8 (over the view limit, under the pool limit).
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        files.extend(folder(dir, 20, 0, "x", &mut seed));
    }
    let name = |files: &mut Vec<(String, String)>, f: usize, slot: usize, text: &str| {
        files[f * 20 + slot].1 = format!("{text}_{}.mp4", uniq(f * 20 + slot + 500));
    };
    for f in 0..4 {
        name(
            &mut files,
            f,
            0,
            if f < 3 { "alpha_bravo" } else { "alpha" },
        );
        name(&mut files, f, 1, "alpha");
        name(&mut files, f, 10, "charlie");
        name(&mut files, f, 11, "charlie");
        name(&mut files, f, 12, "delta");
        name(&mut files, f, 13, "delta");
    }
    for f in 0..3 {
        name(&mut files, f, 2, "bravo");
    }
    name(&mut files, 3, 2, "bravo");
    name(&mut files, 3, 3, "bravo");
    let pool = run(&files, &[]);
    assert_eq!(pool.len(), 4);
    for s in 0..30 {
        let view = shown(&pool, s, 1.0, &[], 3);
        assert!(
            !(view.contains(&"alpha".to_owned()) && view.contains(&"bravo".to_owned())),
            "{view:?}"
        );
    }
}

#[test]
fn a_dismissed_word_is_never_in_the_pool_whatever_the_seed() {
    let files = themes(12);
    let gone = run(&files, &[])[0].key.clone();
    let pool = run(&files, &[gone.as_str()]);
    for s in 0..20 {
        assert!(!shown(&pool, s, 3.0, &[], 12).contains(&gone));
    }
}
