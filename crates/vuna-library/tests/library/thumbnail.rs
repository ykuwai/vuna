//! Tests for thumbnail time.

use crate::common::*;

#[test]
fn thumbnail_time_round_trip() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None, "unknown media");
    lib.set_thumbnail_time(&m, None).unwrap();
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None);

    // Unknown media gets an untitled row.
    lib.set_thumbnail_time(&m, Some(12.5)).unwrap();
    assert_eq!(lib.thumbnail_time(&m).unwrap(), Some(12.5));
    assert_eq!(lib.search("", 10).unwrap(), vec![], "no path yet");

    lib.record_open(&m, Path::new("/v/a.mkv"), "A", Some(60.0))
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/b.mkv"), "B", None)
        .unwrap();
    let hits = lib.search("", 10).unwrap();
    assert_eq!(
        hits.iter()
            .map(|h| (h.media.clone(), h.thumbnail_time))
            .collect::<Vec<_>>(),
        vec![(id(2), None), (m.clone(), Some(12.5))]
    );

    lib.set_thumbnail_time(&m, Some(3.0)).unwrap();
    assert_eq!(
        lib.search("a.mkv", 10).unwrap()[0].thumbnail_time,
        Some(3.0)
    );
    lib.set_thumbnail_time(&m, None).unwrap();
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None);
    assert_eq!(lib.search("a.mkv", 10).unwrap()[0].thumbnail_time, None);

    assert!(matches!(
        lib.set_thumbnail_time(&m, Some(f64::NAN)),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(lib.thumbnail_time(&m).unwrap(), None);
}
