//! Tests for recent, hidden and saved folders.

use crate::common::*;

#[test]
fn recent_folders_group_by_parent_newest_first() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![]);
    let before = now();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/sub/b.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(4), Path::new("/v/d.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(5), Path::new("/root.mkv"), "", None)
        .unwrap();

    let got = lib.recent_folders(10).unwrap();
    assert_eq!(folders(&got), paths(&["/", "/v", "/w", "/v/sub"]));
    assert!(
        got.iter()
            .all(|e| e.last_used >= before && e.last_used <= now())
    );
    assert_eq!(
        folders(&lib.recent_folders(2).unwrap()),
        paths(&["/", "/v"])
    );
    assert_eq!(lib.recent_folders(0).unwrap(), vec![]);

    // A folder is as recent as its newest path; forgotten media leave it.
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "", None)
        .unwrap();
    assert_eq!(folders(&lib.recent_folders(1).unwrap()), paths(&["/w"]));
    lib.remove_from_history(&id(3)).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/", "/v", "/v/sub"])
    );
}

#[test]
fn recent_folders_understand_windows_paths() {
    let (_dir, lib) = open_temp();
    for (n, path) in [
        r"C:\Users\me\Videos\a.mkv",
        r"C:\Users\me\Videos\b.mkv",
        r"D:\c.mkv",
        r"\\nas\share\anime\d.mkv",
        "E:/forward/e.mkv",
        r"C:\Users\me\Videos\Sub\f.mkv",
    ]
    .into_iter()
    .enumerate()
    {
        lib.record_open(&id(n as u128), Path::new(path), "", None)
            .unwrap();
    }
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&[
            r"C:\Users\me\Videos\Sub",
            "E:/forward",
            r"\\nas\share\anime",
            r"D:\",
            r"C:\Users\me\Videos",
        ])
    );

    // Hiding matches the exact folder, with or without a trailing separator.
    lib.hide_folder(Path::new(r"C:\Users\me\Videos\")).unwrap();
    lib.hide_folder(Path::new(r"D:\")).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&[
            r"C:\Users\me\Videos\Sub",
            "E:/forward",
            r"\\nas\share\anime"
        ])
    );
}

#[test]
fn hidden_folders_stay_hidden_until_unhidden() {
    let (_dir, lib) = open_temp();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(2), Path::new("/v/sub/b.mkv"), "", None)
        .unwrap();
    lib.record_open(&id(3), Path::new("/w/c.mkv"), "", None)
        .unwrap();

    lib.hide_folder(Path::new("/v/")).unwrap();
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/w", "/v/sub"]),
        "subfolders are not hidden"
    );

    // Opening a video there again does not bring it back.
    lib.record_open(&id(4), Path::new("/v/new.mkv"), "", None)
        .unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/w", "/v/sub"])
    );
    // Hiding is not a history edit.
    assert_eq!(lib.history(10, 0).unwrap().len(), 4);

    lib.unhide_folder(Path::new("/v")).unwrap();
    assert_eq!(
        folders(&lib.recent_folders(10).unwrap()),
        paths(&["/v", "/w", "/v/sub"])
    );
    // Unknown and already-visible folders are fine; hiding a folder with no videos is too.
    lib.unhide_folder(Path::new("/v")).unwrap();
    lib.unhide_folder(Path::new("/nowhere")).unwrap();
    lib.hide_folder(Path::new("/nowhere")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap().len(), 3);
}

#[test]
fn saved_folders_in_add_order() {
    let (_dir, lib) = open_temp();
    assert_eq!(lib.saved_folders().unwrap(), vec![]);
    let before = now();
    let b = lib.save_folder(Path::new("/videos/b/")).unwrap();
    let a = lib.save_folder(Path::new("/videos/a")).unwrap();
    let win = lib.save_folder(Path::new(r"C:\Videos\")).unwrap();
    assert_eq!(b.path, PathBuf::from("/videos/b"), "stored normalized");
    assert_eq!(win.path, PathBuf::from(r"C:\Videos"));
    assert!(b.last_used >= before && b.last_used <= now());
    assert_eq!(
        lib.saved_folders().unwrap(),
        vec![b.clone(), a.clone(), win.clone()]
    );

    // Re-adding keeps the place and the add time.
    assert_eq!(lib.save_folder(Path::new("/videos/b")).unwrap(), b);
    assert_eq!(
        lib.saved_folders().unwrap(),
        vec![b.clone(), a.clone(), win.clone()]
    );

    lib.remove_saved_folder(Path::new("/videos/a/")).unwrap();
    assert_eq!(lib.saved_folders().unwrap(), vec![b.clone(), win.clone()]);
    lib.remove_saved_folder(Path::new("/videos/a")).unwrap();
    lib.remove_saved_folder(Path::new("/never/saved")).unwrap();

    // Removed then added again: goes to the end.
    let again = lib.save_folder(Path::new("/videos/a")).unwrap();
    assert_eq!(lib.saved_folders().unwrap(), vec![b, win, again]);
}

#[test]
fn saving_a_folder_unhides_it() {
    let (_dir, lib) = open_temp();
    lib.record_open(&id(1), Path::new("/v/a.mkv"), "", None)
        .unwrap();
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![]);
    lib.save_folder(Path::new("/v/")).unwrap();
    assert_eq!(folders(&lib.recent_folders(10).unwrap()), paths(&["/v"]));

    // Saved and recent are independent lists otherwise.
    lib.hide_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![]);
    assert_eq!(folders(&lib.saved_folders().unwrap()), paths(&["/v"]));
    lib.remove_saved_folder(Path::new("/v")).unwrap();
    assert_eq!(lib.recent_folders(10).unwrap(), vec![], "still hidden");
}
