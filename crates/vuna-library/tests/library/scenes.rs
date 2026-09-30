//! Tests for bookmark kinds and scene bookmarks.

use crate::common::*;

fn times_and_kinds(lib: &Library, m: &MediaId) -> Vec<(f64, BookmarkKind)> {
    lib.bookmarks(m)
        .unwrap()
        .into_iter()
        .map(|b| (b.time, b.kind))
        .collect()
}

#[test]
fn bookmarks_carry_their_kind() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let user = lib.add_bookmark(&m, 10.0, Some("mine")).unwrap();
    assert_eq!(user.kind, BookmarkKind::User);
    let scene = lib
        .add_bookmark_kind(&m, 5.0, None, BookmarkKind::Scene)
        .unwrap();
    assert_eq!(scene.kind, BookmarkKind::Scene);
    assert_eq!(
        (scene.media.clone(), scene.time, scene.title.clone()),
        (m.clone(), 5.0, None)
    );
    let explicit_user = lib
        .add_bookmark_kind(&m, 20.0, Some("x"), BookmarkKind::User)
        .unwrap();
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![scene, user, explicit_user]);
    assert!(
        lib.add_bookmark_kind(&m, f64::NAN, None, BookmarkKind::Scene)
            .is_err()
    );
}

#[test]
fn replace_scene_bookmarks_cleans_times() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let before = now();
    let got = lib
        .replace_scene_bookmarks(
            &m,
            &[
                30.0,
                f64::NAN,
                10.0,
                -1.0,
                10.1, // within 0.25 s of 10.0
                f64::INFINITY,
                0.0,
                10.4, // 0.4 s after the kept 10.0
                30.0, // exact duplicate
                f64::NEG_INFINITY,
                29.9, // sorted before 30.0, so 30.0 is the one dropped
            ],
        )
        .unwrap();
    let times: Vec<f64> = got.iter().map(|b| b.time).collect();
    assert_eq!(times, vec![0.0, 10.0, 10.4, 29.9]);
    for b in &got {
        assert_eq!(
            (b.kind, &b.title, &b.note),
            (BookmarkKind::Scene, &None, &None)
        );
        assert_eq!(b.media, m);
        assert!(b.created_at >= before && b.created_at <= now());
    }
    assert_eq!(lib.bookmarks(&m).unwrap(), got, "returned as stored");
}

#[test]
fn replace_scene_bookmarks_keeps_user_bookmarks() {
    let (_dir, lib) = open_temp();
    let (m, other) = (id(1), id(2));
    let user = lib.add_bookmark(&m, 15.0, None).unwrap();
    let other_scene = lib.replace_scene_bookmarks(&other, &[1.0]).unwrap();
    lib.replace_scene_bookmarks(&m, &[10.0, 20.0, 15.0])
        .unwrap();
    assert_eq!(
        times_and_kinds(&lib, &m),
        vec![
            (10.0, BookmarkKind::Scene),
            (15.0, BookmarkKind::User),
            (15.0, BookmarkKind::Scene),
            (20.0, BookmarkKind::Scene),
        ]
    );

    // A second run replaces only the scene bookmarks.
    let got = lib.replace_scene_bookmarks(&m, &[40.0]).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        times_and_kinds(&lib, &m),
        vec![(15.0, BookmarkKind::User), (40.0, BookmarkKind::Scene)]
    );
    assert_eq!(lib.bookmarks(&m).unwrap()[0], user);

    // No cuts: all scene bookmarks go, user ones stay; other media are untouched.
    assert_eq!(lib.replace_scene_bookmarks(&m, &[]).unwrap(), vec![]);
    assert_eq!(lib.bookmarks(&m).unwrap(), vec![user]);
    assert_eq!(lib.bookmarks(&other).unwrap(), other_scene);
}

#[test]
fn naming_a_scene_bookmark_makes_it_a_user_bookmark() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let scenes = lib
        .replace_scene_bookmarks(&m, &[10.0, 20.0, 30.0])
        .unwrap();

    // Blank titles and notes do not claim the bookmark.
    lib.update_bookmark(scenes[0].id, Some(""), None).unwrap();
    lib.update_bookmark(scenes[1].id, Some("   "), Some("just a note"))
        .unwrap();
    lib.update_bookmark(scenes[2].id, Some("Chorus"), None)
        .unwrap();
    assert_eq!(
        times_and_kinds(&lib, &m),
        vec![
            (10.0, BookmarkKind::Scene),
            (20.0, BookmarkKind::Scene),
            (30.0, BookmarkKind::User),
        ]
    );

    // Re-running detection keeps the named one.
    lib.replace_scene_bookmarks(&m, &[5.0]).unwrap();
    let got = lib.bookmarks(&m).unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].time, got[0].kind), (5.0, BookmarkKind::Scene));
    assert_eq!(got[1].id, scenes[2].id);
    assert_eq!(got[1].title.as_deref(), Some("Chorus"));

    // Clearing the title later does not turn it back into a scene bookmark.
    lib.update_bookmark(got[1].id, None, None).unwrap();
    assert_eq!(lib.bookmarks(&m).unwrap()[1].kind, BookmarkKind::User);
}
