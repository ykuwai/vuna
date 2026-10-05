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
    few.extend(folder("/v/b", 40, 2, "river", &mut seed));
    assert!(run(&few, &[]).is_empty());

    // 12 folders with 6 of 20 each: 72 files across folders is too many, but each folder's
    // own 6 are a fine group.
    let mut many = Vec::new();
    for i in 0..12 {
        many.extend(folder(&format!("/v/{i}"), 20, 6, "forest", &mut seed));
    }
    let mixes = run(&many, &[]);
    assert!(!mixes.is_empty());
    assert!(mixes.iter().all(|m| m.members.len() <= MAX_FILES));
    assert!(mixes.iter().all(|m| m.members.len() == 6));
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
    assert_eq!(first.len(), MAX_SUGGESTIONS);
    let mut reversed = files.clone();
    reversed.reverse();
    assert_eq!(describe(&reversed), first);
    let mut rotated = files.clone();
    rotated.rotate_left(37);
    assert_eq!(describe(&rotated), first);
}

#[test]
fn at_most_three_are_offered_and_a_dismissed_word_makes_room_for_the_next() {
    let mut seed = 0;
    let mut files = Vec::new();
    for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
        for word in ["glacier", "harbor", "lantern", "meadow", "orchard"] {
            files.extend(folder(&format!("{dir}{word}"), 30, 3, word, &mut seed));
            files.extend(folder(&format!("{dir}-{word}"), 30, 3, word, &mut seed));
        }
    }
    let all = run(&files, &[]);
    assert_eq!(all.len(), MAX_SUGGESTIONS);
    let first = all[0].key.clone();
    let after = run(&files, &[first.as_str()]);
    assert_eq!(after.len(), MAX_SUGGESTIONS);
    assert!(after.iter().all(|m| m.key != first));
    assert!(after.iter().any(|m| !all.iter().any(|a| a.key == m.key)));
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
