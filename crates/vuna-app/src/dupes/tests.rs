use super::*;
use vuna_library::{FileCopy, Trasher};

fn copy(path: &str, size: u64) -> FileCopy {
    FileCopy {
        path: PathBuf::from(path),
        aliases: vec![],
        size,
        mtime_ns: 0,
        info: FileInfo::default(),
        registered: false,
    }
}

fn group(hash: &str, paths: &[&str], size: u64) -> GroupView {
    GroupView {
        group: DuplicateGroup {
            hash: hash.into(),
            size,
            media: None,
            copies: paths.iter().map(|p| copy(p, size)).collect(),
        },
        thumb: None,
    }
}

#[test]
fn sizes_are_short_and_in_powers_of_a_thousand() {
    assert_eq!(format_size(10), "10 B");
    assert_eq!(format_size(12_345), "12.3 KB");
    assert_eq!(format_size(340_000_000), "340 MB");
    assert_eq!(format_size(1_234_567_890), "1.2 GB");
    assert_eq!(format_size(25_000_000_000_000), "25.0 TB");
    assert_eq!(format_bitrate(8_500_000), "8.5 Mbps");
    assert_eq!(format_bitrate(24_000_000), "24 Mbps");
    assert_eq!(format_bitrate(640_000), "640 kbps");
    assert_eq!(codec_name("hevc"), "HEVC");
    assert_eq!(codec_name("prores"), "PRORES");
}

#[test]
fn a_copy_is_described_on_one_line_without_labels() {
    let mut c = copy("/v/a.mp4", 1_500_000_000);
    c.info = FileInfo {
        width: Some(1920),
        height: Some(1080),
        codec: Some("h264".into()),
        duration: Some(1500.0),
    };
    c.mtime_ns = 1_700_000_000_000_000_000;
    let line = describe(&c);
    assert!(
        line.starts_with("1.5 GB · 1920×1080 · 8.0 Mbps · H.264 · 20"),
        "{line}"
    );
    assert!(!line.contains(':'));
    // Unknown facts are left out.
    let bare = describe(&copy("/v/b.mp4", 10));
    assert!(
        bare.starts_with("10 B · 1970-") || bare.starts_with("10 B · 1969-"),
        "{bare}"
    );
}

#[cfg(unix)]
#[test]
fn folders_are_shortened_from_the_middle() {
    let home = Path::new("/home/me");
    let short = |p: &str, max| short_folder(Path::new(p), &[], Some(home), max);
    assert_eq!(short("/home/me/a.mp4", 40), "~");
    assert_eq!(short("/home/me/Videos/trips/a.mp4", 40), "~/Videos/trips");
    assert_eq!(short("/mnt/data/a.mp4", 40), "/mnt/data");
    // Too long: the first folder, an ellipsis, the last two.
    assert_eq!(
        short("/mnt/backup/archive/2023/summer/trips/a.mp4", 30),
        "/mnt/…/summer/trips"
    );
    assert_eq!(
        short("/home/me/Videos/archive/2023/summer/trips/a.mp4", 24),
        "~/…/summer/trips"
    );
    // Inside a sidebar folder the path starts at the folder's own name.
    let roots = [PathBuf::from("/mnt/data/Videos")];
    let in_root = |p: &str, max| short_folder(Path::new(p), &roots, Some(home), max);
    assert_eq!(
        in_root("/mnt/data/Videos/Backup/a.mp4", 40),
        "Videos/Backup"
    );
    assert_eq!(in_root("/mnt/data/Videos/a.mp4", 40), "Videos");
    assert_eq!(
        in_root("/mnt/data/Videos/2023/summer/trips/italy/a.mp4", 24),
        "Videos/…/trips/italy"
    );
    // Even that is too long: the last two only.
    assert_eq!(
        short(
            "/mnt/backup/archive/2023/a-very-long-folder-name/another-long-name/a.mp4",
            20
        ),
        "…/a-very-long-folder-name/another-long-name".to_owned()
    );
}

#[test]
fn the_index_finds_copies_and_their_aliases_by_path() {
    let mut linked = group("h1", &["/a/x.mp4", "/b/x.mp4"], 10);
    linked.group.copies[1]
        .aliases
        .push(PathBuf::from("/b/x-link.mp4"));
    let index = Index::build(&[
        linked,
        group("h2", &["/c/y.mp4", "/d/y.mp4", "/e/y.mp4"], 5),
    ]);
    let mut real = HashMap::new();
    let s = index.slot(Path::new("/b/x.mp4"), &mut real).unwrap();
    assert_eq!((s.hash.as_str(), s.copies, s.rank), ("h1", 2, 1));
    let s = index.slot(Path::new("/b/x-link.mp4"), &mut real).unwrap();
    assert_eq!((s.copies, s.rank), (2, 1));
    let s = index.slot(Path::new("/e/y.mp4"), &mut real).unwrap();
    assert_eq!((s.hash.as_str(), s.copies, s.rank), ("h2", 3, 2));
    assert!(index.slot(Path::new("/a/other.mp4"), &mut real).is_none());
    assert!(!index.is_empty() && Index::default().is_empty());
}

#[test]
fn a_file_listed_under_another_spelling_of_its_folder_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let real_dir = dunce::canonicalize(dir.path()).unwrap();
    std::fs::create_dir(real_dir.join("v")).unwrap();
    std::fs::write(real_dir.join("v/a.mp4"), b"x").unwrap();
    let index = Index::build(&[group(
        "h",
        &[
            real_dir.join("v/a.mp4").to_str().unwrap(),
            "/elsewhere/a.mp4",
        ],
        1,
    )]);
    // "v/../v" is another spelling of the same folder.
    let spelled = real_dir.join("v").join("..").join("v").join("a.mp4");
    let mut cache = HashMap::new();
    assert!(index.slot(&spelled, &mut cache).is_some());
}

#[test]
fn trashed_files_leave_the_groups_and_a_group_of_one_disappears() {
    let d = Dupes::new();
    {
        let mut i = d.inner.locked();
        let groups = vec![
            group("big", &["/a/1.mp4", "/b/1.mp4", "/c/1.mp4"], 100),
            group("small", &["/a/2.mp4", "/b/2.mp4"], 10),
        ];
        i.index = Arc::new(Index::build(&groups));
        i.groups = Arc::new(groups);
    }
    let before = Arc::as_ptr(&d.snapshot().groups);
    d.remove(&[PathBuf::from("/b/1.mp4"), PathBuf::from("/b/2.mp4")]);
    let snap = d.snapshot();
    assert_ne!(Arc::as_ptr(&snap.groups), before);
    // The big group keeps two copies; the small one is left with one and is gone.
    assert_eq!(snap.groups.len(), 1);
    assert_eq!(snap.groups[0].group.copies.len(), 2);
    let index = d.index();
    let mut cache = HashMap::new();
    assert_eq!(
        index
            .slot(Path::new("/a/1.mp4"), &mut cache)
            .unwrap()
            .copies,
        2
    );
    assert!(index.slot(Path::new("/a/2.mp4"), &mut cache).is_none());
}

#[test]
fn a_file_open_in_any_window_counts_as_playing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.mp4");
    std::fs::write(&file, b"x").unwrap();
    let other = dir.path().join("b.mp4");
    std::fs::write(&other, b"x").unwrap();
    let d = Dupes::new();
    assert!(!d.is_open(&file));
    d.set_open(2, std::slice::from_ref(&file), false);
    assert!(d.is_open(&file));
    assert!(!d.is_open(&other));
    d.set_open(2, &[], false);
    assert!(!d.is_open(&file));
    d.set_open(3, std::slice::from_ref(&file), true);
    assert!(d.is_paused());
    d.forget_window(3);
    assert!(!d.is_open(&file));
    assert!(!d.is_paused());
}

#[cfg(unix)]
#[test]
fn walk_lists_videos_below_a_folder_and_skips_hidden_and_linked_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    for sub in ["a", "a/deep", ".hidden", "elsewhere"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    for f in [
        "a/one.mp4",
        "a/deep/two.mkv",
        "a/notes.txt",
        ".hidden/three.mp4",
        "elsewhere/four.mp4",
        "a/.dot.mp4",
    ] {
        std::fs::write(root.join(f), b"x").unwrap();
    }
    // A link to a folder is not entered; a link to a file is listed.
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("a/linked-dir")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere/four.mp4"), root.join("a/link.mp4")).unwrap();
    let mut found: Vec<String> = walk(&root.join("a"), &AtomicBool::new(false))
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    found.sort();
    assert_eq!(found, ["a/deep/two.mkv", "a/link.mp4", "a/one.mp4"]);
    // Cancelling stops it.
    assert!(walk(&root, &AtomicBool::new(true)).is_empty());
}

#[test]
fn candidates_are_the_library_paths_the_sidebar_folders_and_the_folders_videos_were_opened_from() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    for sub in ["side/inner", "opened", "known", "stranger"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    for f in [
        "side/a.mp4",
        "side/inner/b.mp4",
        "opened/c.mp4",
        "opened/d.mp4",
        "known/e.mp4",
        "stranger/never-seen.mp4",
    ] {
        std::fs::write(root.join(f), b"x").unwrap();
    }
    let lib = Library::open(&root.join("library.sqlite3")).unwrap();
    lib.save_folder(&root.join("side")).unwrap();
    let id = vuna_core::MediaId::v1(1, 1);
    lib.record_open(&id, &root.join("opened/c.mp4"), "", None)
        .unwrap();
    let other = vuna_core::MediaId::v1(1, 2);
    lib.remember_path(&other, &root.join("known/e.mp4"))
        .unwrap();

    let (mut files, roots) = candidates(&lib, &AtomicBool::new(false));
    files.sort();
    let names: Vec<String> = files
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    // Nothing from a folder the app was never told about.
    assert_eq!(
        names,
        [
            "known/e.mp4",
            "opened/c.mp4",
            "opened/d.mp4",
            "side/a.mp4",
            "side/inner/b.mp4"
        ]
    );
    assert_eq!(roots, [root.join("side")]);
}

/// D-084: letting go of a volume stops a running scan and makes it go round again, but a scan
/// that is not running is left alone and only the app closing stops scans for good.
#[test]
fn letting_go_of_a_volume_restarts_a_running_scan_only() {
    let d = Dupes::new();
    d.let_go();
    assert!(!d.cancel.load(Ordering::Relaxed) && !d.inner.locked().dirty);
    d.inner.locked().running = true;
    d.let_go();
    assert!(d.cancel.load(Ordering::Relaxed) && d.inner.locked().dirty);
    assert!(!d.closing.load(Ordering::Relaxed));
    d.shutdown();
    assert!(d.closing.load(Ordering::Relaxed));
}

/// D-084: a removable volume is read only for the folders the user saved on it.
#[test]
fn candidates_leave_out_removable_volumes_except_their_saved_folders() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let (stick, card) = (root.join("stick"), root.join("card"));
    for sub in ["stick/DCIM", "stick/saved", "card/DCIM", "home"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    for f in [
        "stick/DCIM/a.mp4",
        "stick/saved/b.mp4",
        "card/DCIM/c.mp4",
        "home/d.mp4",
    ] {
        std::fs::write(root.join(f), b"x").unwrap();
    }
    let lib = Library::open(&root.join("library.sqlite3")).unwrap();
    // Seen before (history and a folder a video was opened from) on both volumes, and on disk.
    for (i, f) in ["stick/DCIM/a.mp4", "card/DCIM/c.mp4", "home/d.mp4"]
        .into_iter()
        .enumerate()
    {
        lib.record_open(
            &vuna_core::MediaId::v1(1, i as u128 + 10),
            &root.join(f),
            "",
            None,
        )
        .unwrap();
    }
    lib.save_folder(&stick.join("saved")).unwrap();

    let source = vuna_volumes::FakeSource::with_volumes(vec![
        crate::volumes::test_volume("uuid:S", "stick", &stick.to_string_lossy()),
        crate::volumes::test_volume("uuid:C", "card", &card.to_string_lossy()),
    ]);
    crate::volumes::install_for_test(&source);

    let (mut files, roots) = candidates(&lib, &AtomicBool::new(false));
    files.sort();
    let names: Vec<String> = files
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    // Only the ordinary disk, and the folder saved on the stick.
    assert_eq!(names, ["home/d.mp4", "stick/saved/b.mp4"]);
    assert_eq!(roots, [stick.join("saved")]);

    // While the stick is let go of for an eject, even its saved folder is left alone.
    crate::volumes::hold_released(&stick);
    let (files, _) = candidates(&lib, &AtomicBool::new(false));
    crate::volumes::unhold_released(&stick);
    assert!(files.iter().all(|p| !p.starts_with(&stick)));
}

/// The one real trash test, in a child process so that it can point HOME and XDG_DATA_HOME at a
/// throwaway directory (nothing may reach the real trash). The child is this same test
/// binary asked for `real_trash_in_fake_home_child`.
#[cfg(target_os = "linux")]
#[test]
fn the_trash_can_moves_a_file_to_the_trash_of_a_fake_home() {
    // The fake home is inside the repository's git-ignored `testdata`, on the same disk as the
    // files, so the trash is that home's, never a `.Trash-<uid>` folder at a mount point.
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/fake-trash-home");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("share")).unwrap();
    std::fs::create_dir_all(base.join("videos")).unwrap();
    let base = dunce::canonicalize(&base).unwrap();
    let file = base.join("videos/copy.mp4");
    std::fs::write(&file, b"a synthetic video").unwrap();

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "dupes::tests::real_trash_in_fake_home_child",
            "--ignored",
            "--nocapture",
        ])
        .env("HOME", &base)
        .env("XDG_DATA_HOME", base.join("share"))
        .env("VUNA_TRASH_TEST_FILE", &file)
        .env("VUNA_TRASH_TEST_HOME", &base)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(!file.exists());
    assert_eq!(
        std::fs::read(base.join("share/Trash/files/copy.mp4")).unwrap(),
        b"a synthetic video"
    );
    assert!(base.join("share/Trash/info/copy.mp4.trashinfo").is_file());
    std::fs::remove_dir_all(&base).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run by the test above, in a child process with a fake home"]
fn real_trash_in_fake_home_child() {
    let (Some(file), Some(home)) = (
        std::env::var_os("VUNA_TRASH_TEST_FILE"),
        std::env::var_os("VUNA_TRASH_TEST_HOME"),
    ) else {
        panic!("only meant to run from the parent test");
    };
    // Refuse to touch anything outside the throwaway home.
    let (file, home) = (PathBuf::from(file), PathBuf::from(home));
    assert!(file.starts_with(&home));
    assert_eq!(
        std::env::var_os("XDG_DATA_HOME").unwrap(),
        home.join("share")
    );
    TrashCan.send_to_trash(&file).unwrap();
}

/// The scan thread runs at a nice value above the normal 0.
#[cfg(target_os = "linux")]
#[test]
fn the_scan_thread_runs_at_a_lower_priority() {
    let nice = std::thread::spawn(|| {
        lower_priority();
        // Field 19 of /proc/<pid>/task/<tid>/stat is the thread's nice value; the fields
        // after the command name (in parentheses) start at the third.
        let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
        let after = &stat[stat.rfind(')').unwrap() + 2..];
        after.split(' ').nth(16).unwrap().parse::<i32>().unwrap()
    })
    .join()
    .unwrap();
    assert!(nice > 0, "nice was {nice}");
}

/// The deep folder tree of a camcorder card (`cargo xtask testdata`): the duplicate scan lists
/// the clips, `.mod` only when it is a video, and every one of them has a fingerprint.
#[test]
fn walk_lists_camcorder_clips_in_a_deep_tree() {
    let root =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/camcorder");
    if !root.is_dir() {
        eprintln!(
            "skipping: {} missing (run `cargo xtask testdata`)",
            root.display()
        );
        return;
    }
    let root = dunce::canonicalize(root).unwrap();
    let mut found: Vec<String> = walk(&root, &AtomicBool::new(false))
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            "MOD/MOV001.MOD",
            "PRIVATE/AVCHD/BDMV/STREAM/00001.MTS",
            "dv.dv",
            "hdv.m2t",
            "xavc-s.mp4"
        ]
    );
    for name in &found {
        vuna_library::fingerprint(&root.join(name)).expect("a fingerprint");
    }
}
