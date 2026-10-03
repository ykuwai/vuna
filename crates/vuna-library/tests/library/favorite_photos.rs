//! Tests for favorite photos (kept by content like videos, listed with them).

use crate::common::*;

#[test]
fn photos_are_favorites_of_their_own_kind_and_mix_with_videos_by_time() {
    let (_dir, lib) = open_temp();
    let (v, p, w, q) = (id(1), id(2), id(3), id(4));
    lib.record_open(&v, Path::new("/m/v.mp4"), "", None)
        .unwrap();
    lib.record_open(&w, Path::new("/m/w.mp4"), "", None)
        .unwrap();
    // Starring a photo records the path without a history entry.
    lib.remember_path_kind(StoredKind::Image, &p, Path::new("/m/p.jpg"))
        .unwrap();
    lib.remember_path_kind(StoredKind::Image, &q, Path::new("/m/q.jpg"))
        .unwrap();
    for m in [&v, &p, &w, &q] {
        lib.set_favorite(m, true).unwrap();
    }
    // Videos only through the old query, photos only through the kind, newest first in the mix.
    assert_eq!(
        media_of(&lib.favorites(10, 0).unwrap()),
        [w.clone(), v.clone()]
    );
    assert_eq!(
        media_of(&lib.favorites_kinds(StoredKinds::IMAGE, 10, 0).unwrap()),
        [q.clone(), p.clone()]
    );
    let all = lib.favorites_kinds(StoredKinds::ALL, 10, 0).unwrap();
    assert_eq!(media_of(&all), [q.clone(), w, p.clone(), v]);
    assert_eq!(
        all.iter().map(|k| k.kind).collect::<Vec<_>>(),
        [
            StoredKind::Image,
            StoredKind::Video,
            StoredKind::Image,
            StoredKind::Video
        ]
    );
    // A photo has no history, though it is a favorite.
    assert!(
        lib.history_kinds(StoredKinds::IMAGE, 10, 0)
            .unwrap()
            .is_empty()
    );

    // Lookups by path need no fingerprint.
    assert_eq!(
        lib.favorites_at(Path::new("/m/p.jpg")).unwrap(),
        std::slice::from_ref(&p)
    );
    assert!(
        lib.favorites_at(Path::new("/m/none.jpg"))
            .unwrap()
            .is_empty()
    );
    let paths = lib.favorite_paths().unwrap();
    assert!(paths.contains(&PathBuf::from("/m/p.jpg")));
    assert!(paths.contains(&PathBuf::from("/m/v.mp4")));
    assert_eq!(
        lib.favorite_images().unwrap(),
        [
            (q.clone(), vec![PathBuf::from("/m/q.jpg")]),
            (p.clone(), vec![PathBuf::from("/m/p.jpg")])
        ]
    );

    // Taking the star away forgets the path nothing else lists, and touches no history.
    lib.set_favorite(&p, false).unwrap();
    assert!(lib.favorites_at(Path::new("/m/p.jpg")).unwrap().is_empty());
    assert_eq!(lib.favorite_images().unwrap().len(), 1);
}

#[test]
fn a_starred_photo_stays_a_favorite_when_renamed_or_moved_in_vuna() {
    let (_dir, lib) = open_temp();
    let p = id(5);
    lib.remember_path_kind(StoredKind::Image, &p, Path::new("/m/a/p.jpg"))
        .unwrap();
    lib.set_favorite(&p, true).unwrap();
    lib.rename_path(Path::new("/m/a/p.jpg"), Path::new("/m/a/renamed.jpg"))
        .unwrap();
    lib.rename_path(Path::new("/m/a/renamed.jpg"), Path::new("/m/b/renamed.jpg"))
        .unwrap();
    let fav = lib.favorites_kinds(StoredKinds::IMAGE, 10, 0).unwrap();
    assert_eq!(media_of(&fav), std::slice::from_ref(&p));
    assert_eq!(fav[0].path, PathBuf::from("/m/b/renamed.jpg"));
    assert_eq!(
        lib.favorites_at(Path::new("/m/b/renamed.jpg")).unwrap(),
        [p]
    );
    assert!(
        lib.favorites_at(Path::new("/m/a/p.jpg"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_photo_found_again_at_a_new_place_keeps_its_star() {
    // A move outside vuna: the same content shows up at another path and is remembered there.
    let (_dir, lib) = open_temp();
    let p = id(6);
    lib.remember_path_kind(StoredKind::Image, &p, Path::new("/m/old.jpg"))
        .unwrap();
    lib.set_favorite(&p, true).unwrap();
    lib.remember_path_kind(StoredKind::Image, &p, Path::new("/n/new.jpg"))
        .unwrap();
    let fav = lib.favorites_kinds(StoredKinds::IMAGE, 10, 0).unwrap();
    assert_eq!(fav.len(), 1);
    assert_eq!(fav[0].path, PathBuf::from("/n/new.jpg"));
}
