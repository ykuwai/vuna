//! Tests for favorite scenes, the marks that are not chapters.

use crate::common::*;

#[test]
fn favorite_scenes_are_sorted_by_time_and_per_media() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let before = now();
    let late = lib.add_favorite_scene(&m, 300.0, Some("late")).unwrap();
    let early = lib.add_favorite_scene(&m, 5.5, None).unwrap();
    lib.add_favorite_scene(&id(2), 1.0, Some("other media"))
        .unwrap();
    assert_eq!((late.media.clone(), late.time), (m.clone(), 300.0));
    assert_eq!(late.title.as_deref(), Some("late"));
    assert!(late.created_at >= before && late.created_at <= now());
    assert_eq!(lib.favorite_scenes(&m).unwrap(), vec![early, late]);
    assert_eq!(lib.favorite_scenes(&id(3)).unwrap(), vec![]);
}

#[test]
fn favorite_scenes_are_not_chapters() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    lib.add_favorite_scene(&m, 10.0, None).unwrap();
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![]);
    lib.add_bookmark(&m, 20.0, None).unwrap();
    assert_eq!(lib.favorite_scenes(&m).unwrap().len(), 1);
    assert_eq!(lib.bookmarks(&m).unwrap().len(), 1);
}

#[test]
fn the_same_moment_is_one_favorite_scene() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let first = lib.add_favorite_scene(&m, 10.0, Some("a")).unwrap();
    let again = lib.add_favorite_scene(&m, 10.6, None).unwrap();
    assert_eq!(again, first);
    lib.add_favorite_scene(&m, 12.0, None).unwrap();
    assert_eq!(lib.favorite_scenes(&m).unwrap().len(), 2);
}

#[test]
fn update_and_delete_favorite_scene() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let f = lib.add_favorite_scene(&m, 10.0, None).unwrap();
    lib.update_favorite_scene(f.id, Some("title"), Some("a note"))
        .unwrap();
    let got = &lib.favorite_scenes(&m).unwrap()[0];
    assert_eq!(got.title.as_deref(), Some("title"));
    assert_eq!(got.note.as_deref(), Some("a note"));
    lib.delete_favorite_scene(f.id).unwrap();
    assert_eq!(lib.favorite_scenes(&m).unwrap(), vec![]);
    assert!(matches!(
        lib.delete_favorite_scene(f.id),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        lib.update_favorite_scene(f.id, None, None),
        Err(Error::NotFound)
    ));
}

#[test]
fn bad_times_are_rejected_or_clamped() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert!(lib.add_favorite_scene(&m, f64::NAN, None).is_err());
    assert_eq!(lib.add_favorite_scene(&m, -3.0, None).unwrap().time, 0.0);
}

#[test]
fn a_favorite_scene_moves_and_the_list_stays_sorted() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let a = lib.add_favorite_scene(&m, 10.0, Some("a")).unwrap();
    lib.add_favorite_scene(&m, 20.0, None).unwrap();
    lib.move_favorite_scene(a.id, 30.5).unwrap();
    let got: Vec<(f64, Option<String>)> = lib
        .favorite_scenes(&m)
        .unwrap()
        .into_iter()
        .map(|f| (f.time, f.title))
        .collect();
    assert_eq!(got, [(20.0, None), (30.5, Some("a".to_owned()))]);
    lib.move_favorite_scene(a.id, -4.0).unwrap();
    assert_eq!(lib.favorite_scenes(&m).unwrap()[0].time, 0.0);
    assert!(lib.move_favorite_scene(a.id, f64::NAN).is_err());
    assert!(matches!(
        lib.move_favorite_scene(9999, 1.0),
        Err(Error::NotFound)
    ));
}

#[test]
fn moving_a_chapter_keeps_it_across_scene_scans() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let scenes = lib.replace_scene_bookmarks(&m, &[10.0, 20.0]).unwrap();
    lib.move_bookmark(scenes[0].id, 12.5).unwrap();
    lib.replace_scene_bookmarks(&m, &[30.0]).unwrap();
    let got: Vec<(f64, BookmarkKind)> = lib
        .bookmarks(&m)
        .unwrap()
        .into_iter()
        .map(|b| (b.time, b.kind))
        .collect();
    assert_eq!(
        got,
        [(12.5, BookmarkKind::User), (30.0, BookmarkKind::Scene)]
    );
    assert!(lib.move_bookmark(scenes[0].id, f64::NAN).is_err());
    assert!(matches!(lib.move_bookmark(9999, 1.0), Err(Error::NotFound)));
}

#[test]
fn videos_with_favorite_scenes_are_listed_once_each_newest_first() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    lib.record_open(&a, std::path::Path::new("/v/a.mp4"), "a", None)
        .unwrap();
    lib.record_open(&b, std::path::Path::new("/v/b.mp4"), "b", None)
        .unwrap();
    lib.add_favorite_scene(&a, 30.0, None).unwrap();
    lib.add_favorite_scene(&a, 10.0, None).unwrap();
    lib.add_favorite_scene(&b, 5.0, None).unwrap();
    // No path is known for c: it cannot be shown.
    lib.add_favorite_scene(&c, 1.0, None).unwrap();
    let listed = lib.favorite_scene_media(10).unwrap();
    let mut seen: Vec<_> = listed
        .iter()
        .map(|s| (s.known.media.clone(), s.times.clone()))
        .collect();
    seen.sort_by_key(|(m, _)| m.as_str().to_owned());
    let mut want = vec![(a.clone(), vec![10.0, 30.0]), (b, vec![5.0])];
    want.sort_by_key(|(m, _)| m.as_str().to_owned());
    assert_eq!(seen, want);
    assert_eq!(lib.favorite_scene_media(1).unwrap().len(), 1);
    lib.set_favorite(&a, true).unwrap();
    assert!(lib.favorite_times().unwrap().contains_key(&a));
}

#[test]
fn scenes_at_other_moments_are_added_and_one_delete_leaves_them() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let a = lib.add_favorite_scene(&m, 10.0, None).unwrap();
    let b = lib.add_favorite_scene(&m, 40.0, None).unwrap();
    // Exactly a second away is another moment; within it the nearest one is meant.
    let c = lib.add_favorite_scene(&m, 41.0, None).unwrap();
    assert_ne!(c.id, b.id);
    assert_eq!(lib.add_favorite_scene(&m, 40.4, None).unwrap().id, b.id);
    assert_eq!(lib.favorite_scenes(&m).unwrap().len(), 3);
    lib.delete_favorite_scene(b.id).unwrap();
    assert_eq!(lib.favorite_scenes(&m).unwrap(), vec![a, c]);
}

#[test]
fn a_chapter_added_elsewhere_leaves_the_other_chapters() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let first = lib.add_bookmark(&m, 20.0, None).unwrap();
    lib.add_bookmark(&m, 90.0, None).unwrap();
    let marks = lib.bookmarks(&m).unwrap();
    assert_eq!(marks.len(), 2);
    assert!(marks.iter().any(|b| b.id == first.id));
}
