//! Tests for playback.

use crate::common::*;

#[test]
fn playback_unknown_is_none() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.playback(&id(1)).unwrap(), None);
}

#[test]
fn save_position_counts_sessions() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    let before = now();
    lib.save_position(&m, 10.0, Some(3600.0), true).unwrap();
    lib.save_position(&m, 20.0, None, false).unwrap();
    lib.save_position(&m, 30.0, None, false).unwrap();
    let rec = lib.playback(&m).unwrap().unwrap();
    assert_eq!(rec.media, m);
    assert_eq!(rec.position, 30.0);
    assert_eq!(rec.duration, Some(3600.0), "None keeps the known duration");
    assert_eq!(rec.play_count, 1);
    assert!(rec.updated_at >= before && rec.updated_at <= now());

    lib.save_position(&m, 5.0, Some(3601.0), true).unwrap();
    let rec = lib.playback(&m).unwrap().unwrap();
    assert_eq!(
        (rec.position, rec.duration, rec.play_count),
        (5.0, Some(3601.0), 2)
    );
}

#[test]
fn first_save_without_new_session_counts_zero() {
    let (_dir, lib) = open_temp();
    lib.save_position(&id(1), 1.0, None, false).unwrap();
    let rec = lib.playback(&id(1)).unwrap().unwrap();
    assert_eq!((rec.play_count, rec.duration), (0, None));
}

#[test]
fn save_position_rejects_nan() {
    let (_dir, lib) = open_temp();
    assert!(matches!(
        lib.save_position(&id(1), f64::NAN, None, true),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(lib.playback(&id(1)).unwrap(), None);
}
