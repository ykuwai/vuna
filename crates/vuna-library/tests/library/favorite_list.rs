//! Tests for favorites list.

use crate::common::*;

#[test]
fn favorites_newest_first_and_paged() {
    let (_dir, lib) = open_temp();
    let (a, b, c) = (id(1), id(2), id(3));
    open_all(&lib, &[&a, &b, &c]);
    assert_eq!(lib.favorites(10, 0).unwrap(), vec![]);
    lib.set_favorite(&a, true).unwrap();
    lib.set_favorite(&c, true).unwrap();
    lib.set_favorite(&b, true).unwrap();
    lib.set_favorite(&a, true).unwrap(); // Already a favorite: keeps its place.
    let all = lib.favorites(10, 0).unwrap();
    assert_eq!(media_of(&all), vec![b.clone(), c.clone(), a.clone()]);
    assert_eq!(all, lib.favorites(usize::MAX, 0).unwrap());
    let paged: Vec<KnownMedia> = (0..3)
        .flat_map(|page| lib.favorites(1, page).unwrap())
        .collect();
    assert_eq!(paged, all);
    assert_eq!(lib.favorites(10, 3).unwrap(), vec![]);

    // Fields are the same as in history.
    let history = lib.history(10, 0).unwrap();
    assert!(all.iter().all(|f| history.contains(f)));

    // Unfavorite and favorite again: back on top.
    lib.set_favorite(&a, false).unwrap();
    lib.set_favorite(&a, true).unwrap();
    assert_eq!(media_of(&lib.favorites(10, 0).unwrap()), vec![a, b, c]);
}

#[test]
fn favorites_use_the_latest_path_and_skip_pathless_media() {
    let (_dir, lib) = open_temp();
    let (a, never_opened) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&a, Path::new("/nas/a.mkv"), "", None)
        .unwrap();
    lib.set_favorite(&a, true).unwrap();
    lib.set_favorite(&never_opened, true).unwrap();
    let favorites = lib.favorites(10, 0).unwrap();
    assert_eq!(media_of(&favorites), vec![a.clone()]);
    assert_eq!(favorites[0].path, PathBuf::from("/nas/a.mkv"));

    // Forgotten from history: out of it, but still listed at the same path.
    lib.remove_from_history(&a).unwrap();
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);
    let favorites = lib.favorites(10, 0).unwrap();
    assert_eq!(media_of(&favorites), vec![a.clone()]);
    assert_eq!(favorites[0].path, PathBuf::from("/nas/a.mkv"));
    // A path remembered without opening the file lists it too.
    lib.remember_path(&never_opened, Path::new("/v/b.mkv"))
        .unwrap();
    assert_eq!(
        media_of(&lib.favorites(10, 0).unwrap()),
        vec![never_opened, a]
    );
}

#[test]
fn toggle_favorite_returns_the_new_state() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert!(lib.toggle_favorite(&m).unwrap());
    assert!(lib.is_favorite(&m).unwrap());
    assert!(!lib.toggle_favorite(&m).unwrap());
    assert!(!lib.is_favorite(&m).unwrap());
    assert!(lib.toggle_favorite(&m).unwrap());
    assert!(lib.is_favorite(&m).unwrap());
}
