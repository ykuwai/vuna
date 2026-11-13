//! The play page's memo and tags, and the facts it shows (play count, added date).

use crate::common::*;
use vuna_library::{Memo, Tag, tag_query};

const ALL: StoredKinds = StoredKinds::ALL.with(StoredKind::Audio);

fn names(tags: &[Tag]) -> Vec<String> {
    tags.iter().map(|t| t.name.clone()).collect()
}

#[test]
fn a_memo_is_saved_replaced_and_cleared() {
    let (_dir, lib) = open_temp();
    let v = id(1);
    let path = Path::new("/v/a.mp4");
    assert_eq!(lib.memo(&v).unwrap(), None);
    lib.set_memo(StoredKind::Video, &v, path, "0:00 Intro\n1:00 Talk")
        .unwrap();
    let Memo { text, updated_at } = lib.memo(&v).unwrap().unwrap();
    assert_eq!(text, "0:00 Intro\n1:00 Talk");
    assert!(updated_at >= now() - 5);
    lib.set_memo(StoredKind::Video, &v, path, "other  ")
        .unwrap();
    assert_eq!(lib.memo(&v).unwrap().unwrap().text, "other  ");
    // A blank memo is no memo.
    lib.set_memo(StoredKind::Video, &v, path, " \n ").unwrap();
    assert_eq!(lib.memo(&v).unwrap(), None);
    lib.set_memo(StoredKind::Video, &v, path, "x").unwrap();
    lib.clear_memo(&v).unwrap();
    lib.clear_memo(&v).unwrap();
    assert_eq!(lib.memo(&v).unwrap(), None);
}

#[test]
fn a_memo_follows_its_file_through_a_rename_and_keeps_the_path_known() {
    let (_dir, lib) = open_temp();
    let s = id(1);
    // A song never played: the memo makes its row an audio row with a known path.
    lib.set_memo(StoredKind::Audio, &s, Path::new("/m/a.mp3"), "note")
        .unwrap();
    assert_eq!(lib.paths(&s).unwrap(), paths(&["/m/a.mp3"]));
    lib.rename_path(Path::new("/m/a.mp3"), Path::new("/m/b.mp3"))
        .unwrap();
    assert_eq!(
        lib.media_at(Path::new("/m/b.mp3")).unwrap(),
        Some(s.clone())
    );
    assert_eq!(lib.memo(&s).unwrap().unwrap().text, "note");
    // Clearing the memo forgets the path that only it kept.
    lib.clear_memo(&s).unwrap();
    assert!(lib.paths(&s).unwrap().is_empty());
    assert_eq!(lib.media_at(Path::new("/m/b.mp3")).unwrap(), None);
}

#[test]
fn tags_are_one_per_key_and_listed_with_counts() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    let travel = lib
        .add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "#Travel")
        .unwrap();
    assert_eq!((travel.name.as_str(), travel.count), ("Travel", 1));
    // Other spellings of the same key are the same tag; the first name stays.
    let again = lib
        .add_tag(StoredKind::Image, &b, Path::new("/p/b.jpg"), "ＴＲＡＶＥＬ")
        .unwrap();
    assert_eq!(
        (again.id, again.name.as_str(), again.count),
        (travel.id, "Travel", 2)
    );
    // Idempotent on one file.
    lib.add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "travel")
        .unwrap();
    lib.add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "旅行")
        .unwrap();
    lib.add_tag(StoredKind::Audio, &c, Path::new("/m/c.mp3"), "旅行")
        .unwrap();
    lib.add_tag(StoredKind::Audio, &c, Path::new("/m/c.mp3"), "music")
        .unwrap();

    assert_eq!(names(&lib.tags_of(&a).unwrap()), ["Travel", "旅行"]);
    let all = lib.tags().unwrap();
    assert_eq!(names(&all), ["Travel", "旅行", "music"]);
    assert_eq!(all.iter().map(|t| t.count).collect::<Vec<_>>(), [2, 2, 1]);

    assert!(matches!(
        lib.add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), " # "),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        lib.add_tag(
            StoredKind::Video,
            &a,
            Path::new("/v/a.mp4"),
            &"x".repeat(65)
        ),
        Err(Error::InvalidInput(_))
    ));

    // Lookup by any spelling, and the search box's `#name`.
    assert_eq!(lib.tag_named("＃travel").unwrap().unwrap().id, travel.id);
    let query = tag_query("#TRAVEL").unwrap();
    assert_eq!(lib.tag_named(&query).unwrap().unwrap().id, travel.id);
    assert_eq!(lib.tag_named("nothing").unwrap(), None);
    assert_eq!(lib.tag(travel.id).unwrap().name, "Travel");
    assert!(matches!(lib.tag(9999), Err(Error::NotFound)));
}

#[test]
fn files_with_a_tag_by_kind_and_counts() {
    let (_dir, lib) = open_temp();
    let (v, p, s) = (id(1), id(2), id(3));
    lib.record_open(&v, Path::new("/v/v.mp4"), "Video", Some(60.0))
        .unwrap();
    let t = lib
        .add_tag(StoredKind::Video, &v, Path::new("/v/v.mp4"), "x")
        .unwrap();
    lib.add_tag(StoredKind::Image, &p, Path::new("/p/p.jpg"), "x")
        .unwrap();
    lib.add_tag(StoredKind::Audio, &s, Path::new("/m/s.mp3"), "x")
        .unwrap();

    let all = lib.files_with_tag(t.id, ALL, 10, 0).unwrap();
    let got: Vec<(MediaId, StoredKind, PathBuf)> = all
        .iter()
        .map(|f| (f.known.media.clone(), f.known.kind, f.known.path.clone()))
        .collect();
    assert_eq!(
        got,
        [
            (s.clone(), StoredKind::Audio, PathBuf::from("/m/s.mp3")),
            (p.clone(), StoredKind::Image, PathBuf::from("/p/p.jpg")),
            (v.clone(), StoredKind::Video, PathBuf::from("/v/v.mp4")),
        ]
    );
    assert!(all.iter().all(|f| f.tagged_at >= now() - 5));
    assert_eq!(all[2].known.title, "Video");
    assert_eq!(
        media_of(
            &lib.files_with_tag(t.id, StoredKinds::AUDIO, 10, 0)
                .unwrap()
                .into_iter()
                .map(|f| f.known)
                .collect::<Vec<_>>()
        ),
        std::slice::from_ref(&s)
    );
    assert_eq!(lib.files_with_tag(t.id, ALL, 1, 1).unwrap().len(), 1);
    let counts = lib.tag_kind_counts(t.id).unwrap();
    assert_eq!(
        (counts.video, counts.image, counts.audio, counts.total()),
        (1, 1, 1, 3)
    );

    // Taken off history, the video keeps its path because of the tag.
    lib.remove_from_history(&v).unwrap();
    assert_eq!(lib.files_with_tag(t.id, ALL, 10, 0).unwrap().len(), 3);
    lib.clear_history().unwrap();
    assert_eq!(lib.files_with_tag(t.id, ALL, 10, 0).unwrap().len(), 3);
}

#[test]
fn removing_the_last_file_deletes_the_tag_and_forgets_its_paths() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    let t = lib
        .add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "x")
        .unwrap();
    lib.add_tag(StoredKind::Video, &b, Path::new("/v/b.mp4"), "x")
        .unwrap();
    lib.remove_tag(&a, t.id).unwrap();
    lib.remove_tag(&a, t.id).unwrap();
    assert!(lib.paths(&a).unwrap().is_empty());
    assert_eq!(lib.tag(t.id).unwrap().count, 1);
    assert!(lib.remove_tag_named(&b, "X").unwrap());
    assert!(!lib.remove_tag_named(&b, "X").unwrap());
    assert!(!lib.remove_tag_named(&b, "#").unwrap());
    assert!(matches!(lib.tag(t.id), Err(Error::NotFound)));
    assert!(lib.tags().unwrap().is_empty());

    // A favorite keeps its path when its tag goes.
    lib.add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "y")
        .unwrap();
    lib.set_favorite(&a, true).unwrap();
    lib.remove_tag_named(&a, "y").unwrap();
    assert_eq!(lib.paths(&a).unwrap(), paths(&["/v/a.mp4"]));
}

#[test]
fn rename_merges_into_an_existing_tag_and_delete_removes_from_every_file() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    let trip = lib
        .add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "trip")
        .unwrap();
    lib.add_tag(StoredKind::Video, &b, Path::new("/v/b.mp4"), "trip")
        .unwrap();
    let travel = lib
        .add_tag(StoredKind::Video, &b, Path::new("/v/b.mp4"), "travel")
        .unwrap();
    lib.add_tag(StoredKind::Video, &c, Path::new("/v/c.mp4"), "travel")
        .unwrap();

    // Case only: renamed in place.
    let renamed = lib.rename_tag(trip.id, "Trip").unwrap();
    assert_eq!((renamed.id, renamed.name.as_str()), (trip.id, "Trip"));
    // Onto another tag's key: merged into it.
    let merged = lib.rename_tag(trip.id, "#Travel").unwrap();
    assert_eq!(
        (merged.id, merged.name.as_str(), merged.count),
        (travel.id, "travel", 3)
    );
    assert!(matches!(lib.tag(trip.id), Err(Error::NotFound)));
    assert_eq!(names(&lib.tags_of(&b).unwrap()), ["travel"]);
    assert!(matches!(lib.rename_tag(trip.id, "z"), Err(Error::NotFound)));
    assert!(matches!(
        lib.rename_tag(travel.id, "#"),
        Err(Error::InvalidInput(_))
    ));

    lib.delete_tag(travel.id).unwrap();
    assert!(lib.tags().unwrap().is_empty());
    assert!(lib.tags_of(&a).unwrap().is_empty());
    assert!(lib.paths(&c).unwrap().is_empty());
    assert!(matches!(lib.delete_tag(travel.id), Err(Error::NotFound)));
}

#[test]
fn related_tags_and_suggestions() {
    let (_dir, lib) = open_temp();
    let tag = |n: u128, name: &str| {
        lib.add_tag(
            StoredKind::Video,
            &id(n),
            Path::new(&format!("/v/{n}.mp4")),
            name,
        )
        .unwrap()
    };
    let travel = tag(1, "travel");
    tag(1, "beach");
    tag(2, "travel");
    tag(2, "beach");
    tag(2, "food");
    tag(3, "travel");
    tag(3, "food");
    tag(4, "food");
    tag(5, "tram");
    tag(6, "music");

    let related: Vec<(String, usize, usize)> = lib
        .related_tags(travel.id, 10)
        .unwrap()
        .into_iter()
        .map(|r| (r.tag.name, r.shared, r.tag.count))
        .collect();
    // beach and food share two files each; food is used more.
    assert_eq!(
        related,
        [("food".to_owned(), 2, 3), ("beach".to_owned(), 2, 2)]
    );
    assert_eq!(lib.related_tags(travel.id, 1).unwrap().len(), 1);

    // Prefix matches first, then the rest that contain the text.
    assert_eq!(
        names(&lib.tag_suggestions("TR", 10).unwrap()),
        ["travel", "tram"]
    );
    assert_eq!(
        names(&lib.tag_suggestions("a", 10).unwrap()),
        ["travel", "beach", "tram"]
    );
    assert_eq!(lib.tag_suggestions("", 2).unwrap().len(), 2);
    assert!(lib.tag_suggestions("zzz", 10).unwrap().is_empty());
}

#[test]
fn play_facts_come_from_the_playback_and_the_first_sighting() {
    let (_dir, lib) = open_temp();
    let v = id(1);
    assert_eq!(
        (
            lib.play_facts(&v).unwrap().play_count,
            lib.play_facts(&v).unwrap().added_at
        ),
        (0, None)
    );
    lib.record_open(&v, Path::new("/v/a.mp4"), "", None)
        .unwrap();
    lib.save_position(&v, 1.0, None, true).unwrap();
    lib.save_position(&v, 2.0, None, false).unwrap();
    lib.save_position(&v, 3.0, None, true).unwrap();
    let facts = lib.play_facts(&v).unwrap();
    assert_eq!(facts.play_count, 2);
    assert!(facts.added_at.is_some_and(|t| t >= now() - 5));
    assert_eq!(lib.media_with_paths().unwrap(), [v]);
}

#[test]
fn a_provisional_photo_keeps_its_tags_and_memo_when_resolved_and_pruned() {
    let (dir, lib) = open_temp();
    let file = dir.path().join("p.jpg");
    std::fs::write(&file, vec![7u8; 300]).unwrap();
    let provisional = lib.record_view_image(&file).unwrap();
    assert!(lib.is_provisional(&provisional).unwrap());
    assert_eq!(lib.media_at(&file).unwrap(), Some(provisional.clone()));
    lib.add_tag(StoredKind::Image, &provisional, &file, "sea")
        .unwrap();
    lib.set_memo(StoredKind::Image, &provisional, &file, "a note")
        .unwrap();

    // Out of the history it is still known (its tag keeps the path), and the scan prune leaves
    // it alone.
    lib.remove_from_history(&provisional).unwrap();
    lib.prune_image_scans().unwrap();
    assert!(lib.is_provisional(&provisional).unwrap());

    let real = vuna_library::fingerprint(&file).unwrap();
    lib.resolve_fingerprint(&provisional, &real).unwrap();
    assert_eq!(names(&lib.tags_of(&real).unwrap()), ["sea"]);
    assert_eq!(lib.memo(&real).unwrap().unwrap().text, "a note");
    assert!(lib.tags_of(&provisional).unwrap().is_empty());
    let t = lib.tag_named("sea").unwrap().unwrap();
    assert_eq!(t.count, 1);
    assert_eq!(
        lib.files_with_tag(t.id, StoredKinds::IMAGE, 10, 0).unwrap()[0]
            .known
            .media,
        real
    );
}

#[test]
fn notes_search_finds_memos_and_tags_of_every_kind_whatever_the_width_and_case() {
    let (_dir, lib) = open_temp();
    let (v, p, s, other) = (id(1), id(2), id(3), id(4));
    lib.set_memo(
        StoredKind::Video,
        &v,
        Path::new("/v/a.mp4"),
        "0:10 the ＴＲＡＩＮ leaves\nsecond line",
    )
    .unwrap();
    lib.add_tag(StoredKind::Image, &p, Path::new("/p/b.jpg"), "Trains")
        .unwrap();
    lib.set_memo(StoredKind::Audio, &s, Path::new("/m/c.mp3"), "ｶﾞｲﾄﾞ の 曲")
        .unwrap();
    lib.set_memo(StoredKind::Video, &other, Path::new("/v/d.mp4"), "nothing")
        .unwrap();

    let sorted = |mut ids: Vec<MediaId>| {
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids
    };
    assert_eq!(
        sorted(media_of(&lib.search_notes("train", ALL, 50).unwrap())),
        sorted(vec![v.clone(), p.clone()])
    );
    // Full-width typed, upper case typed: the same.
    assert_eq!(
        media_of(&lib.search_notes("ＴＲＡＩＮＳ", ALL, 50).unwrap()),
        [p]
    );
    // Half-width katakana in the memo is found by the full-width word.
    assert_eq!(media_of(&lib.search_notes("ガイド", ALL, 50).unwrap()), [s]);
    // Only the kinds asked for.
    assert_eq!(
        media_of(&lib.search_notes("train", StoredKinds::VIDEO, 50).unwrap()),
        [v]
    );
    assert!(lib.search_notes("  ", ALL, 50).unwrap().is_empty());
    assert!(lib.search_notes("absent", ALL, 50).unwrap().is_empty());
    assert_eq!(vuna_library::note_fold("ＡＢｶﾞ"), "abガ");
}

#[test]
fn the_overview_counts_each_tags_files_by_kind_and_knows_when_it_was_last_used() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    lib.add_tag(StoredKind::Video, &a, Path::new("/v/a.mp4"), "travel")
        .unwrap();
    lib.add_tag(StoredKind::Image, &b, Path::new("/p/b.jpg"), "Travel")
        .unwrap();
    lib.add_tag(StoredKind::Audio, &c, Path::new("/m/c.mp3"), "travel")
        .unwrap();
    lib.add_tag(StoredKind::Audio, &c, Path::new("/m/c.mp3"), "music")
        .unwrap();
    let overview = lib.tag_overview().unwrap();
    let rows: Vec<(String, usize, usize, usize, usize)> = overview
        .iter()
        .map(|o| {
            (
                o.tag.name.clone(),
                o.tag.count,
                o.counts.video,
                o.counts.image,
                o.counts.audio,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("travel".to_owned(), 3, 1, 1, 1),
            ("music".to_owned(), 1, 0, 0, 1)
        ]
    );
    assert!(overview.iter().all(|o| o.last_tagged >= now() - 5));
    // Renamed onto another tag's key: one row with the files of both.
    lib.rename_tag(overview[1].tag.id, "TRAVEL").unwrap();
    let overview = lib.tag_overview().unwrap();
    assert_eq!(overview.len(), 1);
    assert_eq!(overview[0].tag.count, 3);
    assert_eq!(overview[0].counts.total(), 3);
    lib.delete_tag(overview[0].tag.id).unwrap();
    assert!(lib.tag_overview().unwrap().is_empty());
}
