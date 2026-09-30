//! Tests for not interested (D-034).

use crate::common::*;

#[test]
fn not_interested_is_idempotent_and_listed() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    assert!(!lib.is_not_interested(&a).unwrap());
    assert_eq!(lib.not_interested().unwrap(), Vec::<MediaId>::new());

    lib.set_not_interested(&a, true).unwrap();
    lib.set_not_interested(&a, true).unwrap();
    lib.set_not_interested(&b, true).unwrap();
    assert!(lib.is_not_interested(&a).unwrap());
    let mut marked = lib.not_interested().unwrap();
    marked.sort_by(|x, y| x.as_str().cmp(y.as_str()));
    assert_eq!(marked, vec![a.clone(), b.clone()]);

    lib.set_not_interested(&a, false).unwrap();
    lib.set_not_interested(&a, false).unwrap();
    assert!(!lib.is_not_interested(&a).unwrap());
    assert_eq!(lib.not_interested().unwrap(), vec![b]);
    // Unknown media is not an error either way.
    lib.set_not_interested(&id(9), false).unwrap();
}

#[test]
fn not_interested_paths_cover_every_known_path() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    lib.record_open(&a, Path::new("/v/a.mkv"), "A", None)
        .unwrap();
    lib.record_open(&b, Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    lib.remember_path(&a, Path::new("/dl/a copy.mkv")).unwrap();
    lib.set_not_interested(&a, true).unwrap();
    let mut found = lib.not_interested_paths().unwrap();
    found.sort();
    assert_eq!(found, paths(&["/dl/a copy.mkv", "/v/a.mkv"]));
    // The mark changes nothing else: the history still lists it.
    assert_eq!(media_of(&lib.history(10, 0).unwrap()), vec![b, a]);
}

#[test]
fn not_interested_keeps_its_remembered_path() {
    let (_dir, lib) = open_temp();
    let (a, b) = (id(1), id(2));
    // Marked from a folder page without ever being opened.
    lib.remember_path(&a, Path::new("/dl/a.mkv")).unwrap();
    lib.set_not_interested(&a, true).unwrap();
    // Watched, marked, then the history is cleared.
    lib.record_open(&b, Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    lib.set_not_interested(&b, true).unwrap();
    lib.clear_history().unwrap();
    assert_eq!(lib.paths(&b).unwrap(), paths(&["/v/b.mkv"]));
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);

    // Leaving the favorites does not drop the path while the mark holds it.
    lib.set_favorite(&a, true).unwrap();
    lib.set_favorite(&a, false).unwrap();
    assert_eq!(lib.paths(&a).unwrap(), paths(&["/dl/a.mkv"]));

    // Unmarked and in no list: the remembered path goes, like a favorite's would.
    lib.set_not_interested(&a, false).unwrap();
    assert_eq!(lib.paths(&a).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(lib.not_interested_paths().unwrap(), paths(&["/v/b.mkv"]));
}
