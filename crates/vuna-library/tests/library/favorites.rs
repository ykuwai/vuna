//! Tests for favorites.

use crate::common::*;

#[test]
fn favorites_toggle_idempotently() {
    let (_dir, lib) = open_temp();
    let m = id(1);
    assert!(!lib.is_favorite(&m).unwrap());
    lib.set_favorite(&m, true).unwrap();
    lib.set_favorite(&m, true).unwrap();
    assert!(lib.is_favorite(&m).unwrap());
    assert!(!lib.is_favorite(&id(2)).unwrap());
    lib.set_favorite(&m, false).unwrap();
    lib.set_favorite(&m, false).unwrap();
    assert!(!lib.is_favorite(&m).unwrap());
}
