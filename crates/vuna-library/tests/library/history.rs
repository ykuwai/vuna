//! Tests for history.

use crate::common::*;

#[test]
fn history_matches_empty_search_and_pages() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.history(10, 0).unwrap(), vec![]);
    let (a, _b, _c) = sample(&lib);
    for n in 4..=8 {
        lib.record_open(&id(n), Path::new(&format!("/v/{n}.mkv")), "", None)
            .unwrap();
    }
    lib.set_thumbnail_time(&a, Some(7.5)).unwrap();
    // A second path for `a` and a reopen: one row per media, newest path, moved to the front.
    lib.record_open(&a, Path::new("/backup/trip.mkv"), "", None)
        .unwrap();
    // Media without a path are not history.
    lib.add_bookmark(&id(99), 1.0, None).unwrap();

    let all = lib.history(usize::MAX, 0).unwrap();
    assert_eq!(all.len(), 8);
    assert_eq!(all, lib.search("", 100).unwrap());
    assert_eq!(lib.history(3, 0).unwrap(), lib.search("", 3).unwrap());
    assert_eq!(all[0].media, a);
    assert_eq!(all[0].path, PathBuf::from("/backup/trip.mkv"));
    assert_eq!(all[0].thumbnail_time, Some(7.5));

    let paged: Vec<KnownMedia> = (0..3)
        .flat_map(|page| lib.history(3, page * 3).unwrap())
        .collect();
    assert_eq!(paged, all);
    assert_eq!(lib.history(3, 6).unwrap().len(), 2);
    assert_eq!(lib.history(3, 8).unwrap(), vec![]);
    assert_eq!(lib.history(0, 0).unwrap(), vec![]);
    assert_eq!(lib.history(usize::MAX, usize::MAX).unwrap(), vec![]);
}
