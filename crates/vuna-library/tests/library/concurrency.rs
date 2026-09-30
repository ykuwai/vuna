//! Tests for concurrency.

use crate::common::*;

#[test]
fn concurrent_use_from_two_threads() {
    let (_dir, lib) = open_temp();
    let lib = Arc::new(lib);
    let m = id(1);
    lib.record_open(&m, Path::new("/v/a.mkv"), "A", Some(1000.0))
        .unwrap();

    let threads: Vec<_> = (0..2)
        .map(|t| {
            let lib = Arc::clone(&lib);
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..200 {
                    lib.save_position(&m, i as f64, None, i % 4 == 0).unwrap();
                    lib.add_bookmark(&m, (t * 1000 + i) as f64, Some("x"))
                        .unwrap();
                    lib.search("a", 5).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }

    assert_eq!(lib.bookmarks(&m).unwrap().len(), 400);
    let rec = lib.playback(&m).unwrap().unwrap();
    assert_eq!(rec.play_count, 2 * 50);
}

#[test]
fn two_handles_on_one_file() {
    // Two connections (like two processes) wait for each other's locks instead of failing.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.sqlite3");
    let libs = [
        Arc::new(Library::open(&path).unwrap()),
        Arc::new(Library::open(&path).unwrap()),
    ];
    let m = id(1);
    let threads: Vec<_> = libs
        .iter()
        .map(|lib| {
            let lib = Arc::clone(lib);
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..100 {
                    lib.save_position(&m, i as f64, None, true).unwrap();
                    lib.add_bookmark(&m, i as f64, None).unwrap();
                    lib.record_open(&m, Path::new(&format!("/v/{i}.mkv")), "", None)
                        .unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(libs[0].bookmarks(&m).unwrap().len(), 200);
    assert_eq!(libs[1].playback(&m).unwrap().unwrap().play_count, 200);
    assert_eq!(libs[0].paths(&m).unwrap().len(), 100);
}
