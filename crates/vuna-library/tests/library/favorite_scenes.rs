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
