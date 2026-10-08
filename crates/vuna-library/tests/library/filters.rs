//! Tests for search filters and sort orders (D-059).

use crate::common::*;

/// A candidate with just the facts a test cares about.
fn cand(path: &str, duration: Option<f64>, position: Option<f64>) -> Candidate {
    Candidate {
        path: PathBuf::from(path),
        title: Path::new(path)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        facts: Facts {
            duration,
            position,
            ..Facts::default()
        },
        ..Candidate::default()
    }
}

fn names(items: &[Candidate], picked: &[usize]) -> Vec<String> {
    picked.iter().map(|&i| items[i].title.clone()).collect()
}

const NOW: i64 = 1_800_000_000;

#[test]
fn length_filter_leaves_out_unknown_lengths() {
    let items = [
        cand("/v/a.mp4", Some(100.0), None),
        cand("/v/b.mp4", Some(600.0), None),
        cand("/v/c.mp4", Some(2400.0), None),
        cand("/v/d.mp4", None, None),
    ];
    let pick = |min, max| {
        let f = SearchFilter {
            min_secs: min,
            max_secs: max,
            ..SearchFilter::default()
        };
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(pick(None, None), ["a", "b", "c", "d"]);
    // Both ends count as inside, and a video whose length is not known never passes.
    assert_eq!(pick(Some(600), None), ["b", "c"]);
    assert_eq!(pick(None, Some(600)), ["a", "b"]);
    assert_eq!(pick(Some(101), Some(2399)), ["b"]);
    // A range given the wrong way round is put right.
    let mut f = SearchFilter {
        min_secs: Some(2400),
        max_secs: Some(600),
        ..SearchFilter::default()
    };
    f.normalize();
    assert_eq!((f.min_secs, f.max_secs), (Some(600), Some(2400)));
    assert_eq!(names(&items, &select(&f, &items, NOW)), ["b", "c"]);
}

#[test]
fn watch_states_partition_the_videos() {
    // Never opened, barely started, in the middle, past the end of the resume range, and a
    // video of unknown length with a saved position.
    let items = [
        cand("/v/new.mp4", None, None),
        cand("/v/barely.mp4", Some(1000.0), Some(10.0)),
        cand("/v/half.mp4", Some(1000.0), Some(500.0)),
        cand("/v/edge.mp4", Some(1000.0), Some(950.0)),
        cand("/v/done.mp4", Some(1000.0), Some(990.0)),
        cand("/v/blind.mp4", None, Some(300.0)),
    ];
    let pick = |unwatched, partial, finished| {
        let f = SearchFilter {
            states: WatchStates {
                unwatched,
                partial,
                finished,
            },
            ..SearchFilter::default()
        };
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(pick(true, false, false), ["new", "barely"]);
    assert_eq!(pick(false, true, false), ["half", "edge", "blind"]);
    assert_eq!(pick(false, false, true), ["done"]);
    // Several states are alternatives; none chosen means all.
    assert_eq!(pick(true, false, true), ["new", "barely", "done"]);
    assert_eq!(pick(false, false, false).len(), 6);
}

#[test]
fn conditions_combine_with_and() {
    let mut items = [
        cand("/lib/a/one.mp4", Some(900.0), None),
        cand("/lib/a/two.mp4", Some(900.0), None),
        cand("/lib/b/three.mp4", Some(900.0), None),
        cand("/lib/b/four.mp4", Some(60.0), None),
    ];
    items[0].facts.favorite = true;
    items[1].facts.bookmarks = 2;
    items[2].facts.favorite = true;
    items[2].facts.not_interested = true;
    let pick = |f: SearchFilter| names(&items, &select(&f, &items, NOW));

    let folder = |dirs: &[&str]| SearchFilter {
        folders: dirs.iter().map(PathBuf::from).collect(),
        ..SearchFilter::default()
    };
    // A folder includes what is below it; a name that merely starts alike does not count.
    assert_eq!(pick(folder(&["/lib/a"])), ["one", "two"]);
    assert_eq!(pick(folder(&["/lib"])).len(), 4);
    assert_eq!(pick(folder(&["/li"])).len(), 0);
    // Several folders are alternatives.
    assert_eq!(pick(folder(&["/lib/a", "/lib/b"])).len(), 4);

    let fav = SearchFilter {
        favorite: true,
        ..SearchFilter::default()
    };
    // The video marked not interested stays, last, unless it is left out.
    assert_eq!(pick(fav.clone()), ["one", "three"]);
    let fav_shown = SearchFilter {
        hide_not_interested: true,
        ..fav.clone()
    };
    assert_eq!(pick(fav_shown), ["one"]);
    let marks = SearchFilter {
        bookmarks: true,
        ..SearchFilter::default()
    };
    assert_eq!(pick(marks), ["two"]);
    // favorite AND in folder b AND long enough.
    let all = SearchFilter {
        favorite: true,
        folders: vec![PathBuf::from("/lib/b")],
        min_secs: Some(600),
        ..SearchFilter::default()
    };
    assert_eq!(pick(all), ["three"]);
    assert_eq!(fav.active_count(), 1);
    assert!(SearchFilter::default().is_default());
}

#[test]
fn added_within_uses_the_file_date() {
    let day = 24 * 3600;
    let mut items = [
        cand("/v/hour.mp4", None, None),
        cand("/v/week.mp4", None, None),
        cand("/v/old.mp4", None, None),
        cand("/v/unknown.mp4", None, None),
    ];
    items[0].modified = Some(NOW - 3600);
    items[1].modified = Some(NOW - 5 * day);
    items[2].modified = Some(NOW - 400 * day);
    let pick = |within| {
        let f = SearchFilter {
            added: Some(within),
            ..SearchFilter::default()
        };
        assert!(f.needs_file_meta());
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(pick(AddedWithin::Today), ["hour"]);
    assert_eq!(pick(AddedWithin::Week), ["hour", "week"]);
    assert_eq!(pick(AddedWithin::Month), ["hour", "week"]);
    assert_eq!(pick(AddedWithin::Year), ["hour", "week"]);
}

#[test]
fn sort_orders_put_unknown_last_and_marked_last_of_all() {
    let mut items = [
        cand("/v/ep10.mp4", Some(300.0), None),
        cand("/v/ep2.mp4", Some(1200.0), None),
        cand("/v/Alpha.mp4", None, None),
        cand("/v/marked.mp4", Some(9999.0), None),
    ];
    items[0].facts.last_watched = Some(100);
    items[1].facts.last_watched = Some(200);
    items[0].modified = Some(50);
    items[2].modified = Some(70);
    items[1].size = Some(5);
    items[0].size = Some(9);
    items[3].facts.not_interested = true;
    let sorted = |sort| {
        let f = SearchFilter {
            sort,
            ..SearchFilter::default()
        };
        names(&items, &select(&f, &items, NOW))
    };
    assert_eq!(
        sorted(SearchSort::Relevance),
        ["ep10", "ep2", "Alpha", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::LastWatched),
        ["ep2", "ep10", "Alpha", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::Modified),
        ["Alpha", "ep10", "ep2", "marked"]
    );
    // Unknown length after the known ones, whichever way they are ordered.
    assert_eq!(
        sorted(SearchSort::Shortest),
        ["ep10", "ep2", "Alpha", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::Longest),
        ["ep2", "ep10", "Alpha", "marked"]
    );
    // Numbers in a title compare as numbers, letters without regard to case.
    assert_eq!(
        sorted(SearchSort::Title),
        ["Alpha", "ep2", "ep10", "marked"]
    );
    assert_eq!(
        sorted(SearchSort::Largest),
        ["ep10", "ep2", "Alpha", "marked"]
    );
    for s in SearchSort::ALL {
        assert_eq!(SearchSort::from_name(s.name()), Some(s));
    }
    for a in AddedWithin::ALL {
        assert_eq!(AddedWithin::from_name(a.name()), Some(a));
    }
}

#[test]
fn path_facts_read_what_the_library_knows() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    let (pa, pb, pc) = (
        PathBuf::from("/v/a.mp4"),
        PathBuf::from("/v/b.mp4"),
        PathBuf::from("/v/c.mp4"),
    );
    lib.record_open(&a, &pa, "Title A", Some(600.0)).unwrap();
    lib.save_position(&a, 300.0, Some(600.0), true).unwrap();
    lib.set_favorite(&a, true).unwrap();
    lib.add_bookmark(&a, 10.0, None).unwrap();
    lib.add_bookmark(&a, 20.0, None).unwrap();
    // b: only remembered (never opened), marked not interested.
    lib.remember_path(&b, &pb).unwrap();
    lib.set_not_interested(&b, true).unwrap();
    lib.record_open(&c, &pc, "", None).unwrap();

    let facts = lib
        .path_facts(&[
            pa.clone(),
            pb.clone(),
            pc.clone(),
            PathBuf::from("/v/none.mp4"),
        ])
        .unwrap();
    assert_eq!(facts.len(), 3);
    let fa = &facts[&pa];
    assert_eq!(fa.media, Some(a));
    assert_eq!(fa.duration, Some(600.0));
    assert_eq!(fa.position, Some(300.0));
    assert!(fa.favorite && !fa.not_interested);
    assert_eq!(fa.bookmarks, 2);
    assert!(fa.last_watched.is_some());
    let fb = &facts[&pb];
    assert!(fb.not_interested);
    assert_eq!(fb.last_watched, None, "a remembered path was never watched");
    assert_eq!(facts[&pc].duration, None);
    assert!(lib.path_facts(&[]).unwrap().is_empty());
    // More paths than fit in one query.
    let many: Vec<PathBuf> = (0..1500)
        .map(|i| PathBuf::from(format!("/x/{i}")))
        .collect();
    assert!(lib.path_facts(&many).unwrap().is_empty());
}

#[test]
fn search_filtered_narrows_before_it_counts_and_reads_file_sizes() {
    let (dir, lib) = open_temp();
    let root = dir.path().join("clips");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    // As the library records and resolves them (macOS' temp folder lies behind a link).
    let root = std::fs::canonicalize(&root).unwrap();
    // (Without the `\\?\` Windows puts in front of it.)
    let root = match root.to_string_lossy().strip_prefix(r"\\?\") {
        Some(plain) => PathBuf::from(plain),
        None => root,
    };
    // 30 videos whose names match; every third is long. Sizes grow with the number.
    for n in 0..30u128 {
        let path = if n % 2 == 0 {
            root.join(format!("cat{n:02}.mp4"))
        } else {
            root.join("sub").join(format!("cat{n:02}.mp4"))
        };
        std::fs::write(&path, vec![0u8; 10 + n as usize]).unwrap();
        let long = n % 3 == 0;
        lib.record_open(
            &id(n + 1),
            &path,
            "",
            Some(if long { 1800.0 } else { 60.0 }),
        )
        .unwrap();
    }
    // The default filter is the plain search.
    let plain = lib.search("cat", 5).unwrap();
    assert_eq!(
        media_of(
            &lib.search_filtered("cat", &SearchFilter::default(), 5)
                .unwrap()
        ),
        media_of(&plain)
    );

    // The 10 long ones are found although the newest 5 videos are all short.
    let long = SearchFilter {
        min_secs: Some(600),
        ..SearchFilter::default()
    };
    let hits = lib.search_filtered("cat", &long, 100).unwrap();
    assert_eq!(hits.len(), 10);
    assert!(hits.iter().all(|h| h.duration == Some(1800.0)));

    // A folder condition, given as the folder itself.
    let in_sub = SearchFilter {
        folders: vec![root.join("sub")],
        ..SearchFilter::default()
    };
    let hits = lib.search_filtered("cat", &in_sub, 100).unwrap();
    assert_eq!(hits.len(), 15);
    assert!(hits.iter().all(|h| h.path.starts_with(root.join("sub"))));

    // By size, largest first, cut to the limit after ordering.
    let largest = SearchFilter {
        sort: SearchSort::Largest,
        ..SearchFilter::default()
    };
    let hits = lib.search_filtered("cat", &largest, 3).unwrap();
    let files: Vec<String> = hits
        .iter()
        .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["cat29.mp4", "cat28.mp4", "cat27.mp4"]);

    // Files written just now are "today"; a file that is gone is not.
    let today = SearchFilter {
        added: Some(AddedWithin::Today),
        ..SearchFilter::default()
    };
    assert_eq!(lib.search_filtered("cat", &today, 100).unwrap().len(), 30);
    std::fs::remove_file(root.join("cat00.mp4")).unwrap();
    assert_eq!(lib.search_filtered("cat", &today, 100).unwrap().len(), 29);
}
