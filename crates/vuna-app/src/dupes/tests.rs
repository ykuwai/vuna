use super::*;
use vuna_library::{DuplicateKind, FileCopy};
// Only the Linux trash test calls through the trait.
#[cfg(target_os = "linux")]
use vuna_library::Trasher;

fn copy(path: &str, size: u64) -> FileCopy {
    FileCopy {
        path: PathBuf::from(path),
        aliases: vec![],
        size,
        mtime_ns: 0,
        info: FileInfo::default(),
        registered: false,
        content: None,
    }
}

fn group(hash: &str, paths: &[&str], size: u64) -> GroupView {
    GroupView {
        group: DuplicateGroup {
            kind: DuplicateKind::Video,
            similar: false,
            hash: hash.into(),
            size,
            media: None,
            copies: paths.iter().map(|p| copy(p, size)).collect(),
        },
        thumb: None,
        copy_thumbs: HashMap::new(),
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
    let mut found: Vec<String> = walk(&root.join("a"), &AtomicBool::new(false), false)
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    found.sort();
    assert_eq!(found, ["a/deep/two.mkv", "a/link.mp4", "a/one.mp4"]);
    // Cancelling stops it.
    assert!(walk(&root, &AtomicBool::new(true), false).is_empty());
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

    let (mut files, roots) = candidates(&lib, &AtomicBool::new(false), false);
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

    let (mut files, roots) = candidates(&lib, &AtomicBool::new(false), false);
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
    let (files, _) = candidates(&lib, &AtomicBool::new(false), false);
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
    let mut found: Vec<String> = walk(&root, &AtomicBool::new(false), false)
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

// ---------------------------------------------------------------------------------------------
// Photos (D-132).

#[path = "../../../vuna-image/tests/support/exif_builder.rs"]
mod exif_builder;
#[path = "../../../vuna-image/tests/support/scenes.rs"]
mod scenes;

fn photo_scan_of<'a>(
    similarity: Similarity,
    hash: &'a dyn Fn(&Path) -> Option<PhotoSig>,
) -> vuna_library::PhotoScan<'a> {
    vuna_library::PhotoScan {
        is_photo: &is_photo,
        algo: vuna_image::PERCEPTUAL_ALGO,
        hash,
        similarity,
    }
}

/// Runs the library's finder with the app's own hash and probe functions, as `scan_once` does.
fn find(lib: &Library, files: &[PathBuf], similarity: Similarity) -> vuna_library::Scan {
    let probe = |p: &Path| photo_info(p);
    let hash = |p: &Path| photo_sig(p);
    lib.find_duplicates(
        files,
        &vuna_library::ScanContext {
            cancel: &AtomicBool::new(false),
            paused: &|| false,
            progress: &|_| {},
            probe: &probe,
            roots: &[],
            throttle: vuna_library::Throttle::NONE,
            photos: Some(photo_scan_of(similarity, &hash)),
        },
    )
    .unwrap()
}

fn names_of(g: &DuplicateGroup) -> Vec<String> {
    let mut v: Vec<String> = g
        .copies
        .iter()
        .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Real pictures made by the tests: one scene saved in a dozen ways, and other scenes that must
/// never be joined to it. What the page would show is checked in each case.
#[test]
fn the_same_picture_saved_in_other_ways_is_one_group_and_other_pictures_are_not() {
    use image::imageops;
    let dir = tempfile::tempdir().unwrap();
    let r = dunce::canonicalize(dir.path()).unwrap();
    let lib = Library::open(&r.join("library.sqlite3")).unwrap();
    let original = scenes::scene(101, 960, 640);
    let mut files = Vec::new();
    let mut add = |name: &str| {
        let p = r.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        files.push(p.clone());
        p
    };
    scenes::save_as(&original, &add("a/original.png"));
    scenes::save_jpeg(&original, &add("b/recompressed.jpg"), 60);
    scenes::save_as(&scenes::resized(&original, 0.4), &add("c/small.png"));
    scenes::save_as(&original, &add("d/other format.webp"));
    scenes::save_as(&original, &add("d/bitmap.bmp"));
    // Orientation 6 with the pixels turned the other way: it shows upright.
    {
        let spec = exif_builder::ExifSpec {
            orientation: Some(6),
            ..Default::default()
        };
        let stored = imageops::rotate270(&original);
        let jpeg = exif_builder::insert_exif(&scenes::jpeg_bytes(&stored, 88), &spec);
        std::fs::write(add("e/phone.jpg"), jpeg).unwrap();
    }
    scenes::save_as(&scenes::crop_percent(&original, 2.0), &add("f/trimmed.png"));
    // Not the same picture: other scenes, one in the same shape, one of another shape.
    scenes::save_as(&scenes::scene(102, 960, 640), &add("g/other scene.png"));
    scenes::save_jpeg(&scenes::scene(103, 640, 960), &add("g/portrait.jpg"), 90);
    // And one that is no picture at all.
    std::fs::write(add("h/broken.jpg"), vec![7u8; 4000]).unwrap();

    let found = find(&lib, &files, Similarity::Normal);
    assert_eq!(
        found.groups.len(),
        1,
        "{:?}",
        found.groups.iter().map(names_of).collect::<Vec<_>>()
    );
    let g = &found.groups[0];
    assert_eq!(g.kind, DuplicateKind::Photo);
    assert!(g.similar);
    assert_eq!(
        names_of(g),
        [
            "bitmap.bmp",
            "original.png",
            "other format.webp",
            "phone.jpg",
            "recompressed.jpg",
            "small.png",
            "trimmed.png",
        ]
    );
    // The suggested keeper is the one with the most pixels, and among the equal ones the
    // larger file: the uncompressed bitmap.
    assert_eq!(g.copies[0].path.file_name().unwrap(), "bitmap.bmp");
    assert_eq!(
        (g.copies[0].info.width, g.copies[0].info.height),
        (Some(960), Some(640))
    );
    // The upright size of the phone's picture, not its stored one.
    let phone = g
        .copies
        .iter()
        .find(|c| c.path.ends_with("phone.jpg"))
        .unwrap();
    assert_eq!(
        (phone.info.width, phone.info.height),
        (Some(960), Some(640))
    );
    assert_eq!(phone.info.codec.as_deref(), Some("JPEG"));
    let original = g
        .copies
        .iter()
        .find(|c| c.path.ends_with("original.png"))
        .unwrap();
    assert_eq!(original.info.codec.as_deref(), Some("PNG"));

    // Strictly, the trimmed one is left out, and still nothing foreign joins.
    let strict = find(&lib, &files, Similarity::Strict);
    let strict_names = names_of(&strict.groups[0]);
    assert!(!strict_names.contains(&"trimmed.png".to_owned()));
    assert!(strict_names.contains(&"recompressed.jpg".to_owned()));
    assert!(
        strict
            .groups
            .iter()
            .flat_map(|g| g.copies.iter())
            .all(|c| !c.path.starts_with(r.join("g")) && !c.path.starts_with(r.join("h")))
    );

    // The page's index counts only videos: a photo that looks like another is not "in 2 places".
    let views: Vec<GroupView> = found
        .groups
        .into_iter()
        .map(|group| GroupView {
            group,
            thumb: None,
            copy_thumbs: HashMap::new(),
        })
        .collect();
    assert!(Index::build(&views).is_empty());
}

#[test]
fn a_rescan_of_unchanged_photos_reads_no_picture_again() {
    let dir = tempfile::tempdir().unwrap();
    let r = dunce::canonicalize(dir.path()).unwrap();
    let lib = Library::open(&r.join("library.sqlite3")).unwrap();
    let a = scenes::scene(7, 320, 240);
    scenes::save_as(&a, &r.join("one.png"));
    scenes::save_jpeg(&a, &r.join("two.jpg"), 80);
    let files = vec![r.join("one.png"), r.join("two.jpg")];
    let count = std::cell::Cell::new(0);
    let hash = |p: &Path| {
        count.set(count.get() + 1);
        photo_sig(p)
    };
    let probe = |p: &Path| photo_info(p);
    let scan = |similarity| {
        lib.find_duplicates(
            &files,
            &vuna_library::ScanContext {
                cancel: &AtomicBool::new(false),
                paused: &|| false,
                progress: &|_| {},
                probe: &probe,
                roots: &[],
                throttle: vuna_library::Throttle::NONE,
                photos: Some(photo_scan_of(similarity, &hash)),
            },
        )
        .unwrap()
    };
    assert_eq!(scan(Similarity::Normal).groups.len(), 1);
    assert_eq!(count.get(), 2);
    assert_eq!(scan(Similarity::Normal).groups.len(), 1);
    assert_eq!(scan(Similarity::Loose).groups.len(), 1);
    assert_eq!(count.get(), 2, "the second and third scan used the cache");
}

#[test]
fn photos_are_listed_only_when_asked_and_only_where_videos_are() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    for sub in ["side/inner", "side/.hidden", "opened", "known", "stranger"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    for f in [
        "side/a.mp4",
        "side/p1.jpg",
        "side/inner/p2.png",
        "side/.hidden/p3.jpg",
        "side/notes.txt",
        "opened/c.mp4",
        "opened/p4.heic",
        "known/p5.jpg",
        "stranger/p6.jpg",
    ] {
        std::fs::write(root.join(f), b"x").unwrap();
    }
    let lib = Library::open(&root.join("library.sqlite3")).unwrap();
    lib.save_folder(&root.join("side")).unwrap();
    lib.record_open(
        &vuna_core::MediaId::v1(1, 1),
        &root.join("opened/c.mp4"),
        "",
        None,
    )
    .unwrap();
    lib.remember_path(&vuna_core::MediaId::v1(1, 2), &root.join("known/p5.jpg"))
        .unwrap();

    let names = |photos: bool| -> Vec<String> {
        let (mut files, _) = candidates(&lib, &AtomicBool::new(false), photos);
        files.sort();
        files
            .iter()
            .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
            .collect()
    };
    // The start-up scan and the scan after a cleanup: videos only, as before.
    assert_eq!(names(false), ["opened/c.mp4", "side/a.mp4"]);
    // The page with photos in view: the same folders, same rules (no hidden folders, nothing
    // from a folder vuna was never told about).
    assert_eq!(
        names(true),
        [
            "known/p5.jpg",
            "opened/c.mp4",
            "opened/p4.heic",
            "side/a.mp4",
            "side/inner/p2.png",
            "side/p1.jpg",
        ]
    );
}

#[test]
fn photos_on_removable_volumes_follow_the_same_gate_as_videos() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let (stick, card) = (root.join("stick"), root.join("card"));
    for sub in ["stick/DCIM", "stick/saved", "card/DCIM", "home"] {
        std::fs::create_dir_all(root.join(sub)).unwrap();
    }
    for f in [
        "stick/DCIM/a.jpg",
        "stick/saved/b.jpg",
        "card/DCIM/c.jpg",
        "home/d.jpg",
    ] {
        std::fs::write(root.join(f), b"x").unwrap();
    }
    let lib = Library::open(&root.join("library.sqlite3")).unwrap();
    for (i, f) in ["stick/DCIM/a.jpg", "card/DCIM/c.jpg", "home/d.jpg"]
        .into_iter()
        .enumerate()
    {
        lib.remember_path(&vuna_core::MediaId::v1(1, i as u128 + 10), &root.join(f))
            .unwrap();
    }
    lib.save_folder(&stick.join("saved")).unwrap();
    let source = vuna_volumes::FakeSource::with_volumes(vec![
        crate::volumes::test_volume("uuid:S", "stick", &stick.to_string_lossy()),
        crate::volumes::test_volume("uuid:C", "card", &card.to_string_lossy()),
    ]);
    crate::volumes::install_for_test(&source);
    let (mut files, _) = candidates(&lib, &AtomicBool::new(false), true);
    files.sort();
    let names: Vec<String> = files
        .iter()
        .map(|p| p.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    assert_eq!(names, ["home/d.jpg", "stick/saved/b.jpg"]);
}

#[test]
fn asking_for_photos_or_another_similarity_makes_the_last_scan_stale() {
    let d = Dupes::new();
    assert_eq!(d.snapshot().want, Want::VIDEOS);
    // Never scanned: stale. A finished scan of the same wishes is fresh for a while.
    assert!(d.stale());
    {
        let mut i = d.inner.locked();
        i.finished_at = Some(Instant::now());
        i.scanned = Some(i.want);
    }
    assert!(!d.stale());
    // Photos asked for: stale at once, and asking again is not news.
    assert!(d.want_photos());
    assert!(!d.want_photos());
    assert!(d.stale());
    {
        let mut i = d.inner.locked();
        i.scanned = Some(i.want);
    }
    assert!(!d.stale());
    assert!(d.set_similarity(Similarity::Loose));
    assert!(!d.set_similarity(Similarity::Loose));
    assert!(d.stale());
    assert_eq!(d.snapshot().want.similarity, Similarity::Loose);
}

#[test]
fn dropping_photos_clears_the_wish_and_stops_only_a_scan_that_looks_at_photos() {
    let d = Dupes::new();
    // Nothing runs: the wish is cleared and no stop is left standing for the next scan.
    d.want_photos();
    d.drop_photos();
    assert!(!d.snapshot().want.photos);
    assert!(!d.cancel.load(Ordering::Relaxed));
    // A videos only scan is not stopped by it.
    d.inner.locked().running_want = Some(Want::VIDEOS);
    d.want_photos();
    d.drop_photos();
    assert!(!d.cancel.load(Ordering::Relaxed));
    // A scan with photos is, and photos are no longer asked for, so it does not start again.
    d.inner.locked().running_want = Some(Want {
        photos: true,
        similarity: Similarity::Normal,
    });
    d.want_photos();
    d.drop_photos();
    assert!(d.cancel.load(Ordering::Relaxed));
    assert!(!d.snapshot().want.photos);
}

#[test]
fn every_replacement_of_the_groups_counts_as_a_change() {
    // A window rebuilds its lists when this number moves, not when the pointer does (a new
    // allocation can land where the last one was freed).
    let d = Dupes::new();
    let start = d.snapshot().generation;
    d.inner
        .locked()
        .set_groups(vec![group("h", &["/a", "/b", "/c"], 10)]);
    let first = d.snapshot().generation;
    assert!(first > start);
    d.remove(&[PathBuf::from("/a")]);
    let second = d.snapshot().generation;
    assert!(second > first);
    d.renamed(Path::new("/b"), Path::new("/d"));
    assert!(d.snapshot().generation > second);
}

#[test]
fn photo_formats_are_named_on_the_page() {
    assert_eq!(text::format_label(vuna_image::Format::Jpeg), "JPEG");
    assert_eq!(text::format_label(vuna_image::Format::Heic), "HEIC");
    assert_eq!(text::format_label(vuna_image::Format::Apng), "PNG");
    assert_eq!(codec_name("WebP"), "WebP");
    assert_eq!(codec_name("HEIC"), "HEIC");
    let c = FileCopy {
        info: FileInfo {
            width: Some(4000),
            height: Some(3000),
            codec: Some("HEIC".into()),
            duration: None,
        },
        ..copy("/p/a.heic", 3_200_000)
    };
    let line = describe(&c);
    assert!(line.starts_with("3.2 MB · 4000×3000 · HEIC"), "{line}");
    let (picture, file) = describe_photo(&c);
    assert_eq!(picture, "4000×3000 · HEIC");
    assert!(file.starts_with("3.2 MB"), "{file}");
}

/// The tree `cargo xtask testdata-photo-dupes` makes (skipped when it is not there).
#[test]
fn the_generated_photo_dupes_tree_groups_as_documented() {
    let tree = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/photo-dupes");
    if !tree.is_dir() {
        return;
    }
    let tree = dunce::canonicalize(tree).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(&dir.path().join("library.sqlite3")).unwrap();
    let mut files: Vec<PathBuf> = walk(&tree, &AtomicBool::new(false), true);
    files.sort();
    for pass in 0..2 {
        let found = find(&lib, &files, Similarity::Normal);
        let mut sets: Vec<Vec<String>> = found.groups.iter().map(names_of).collect();
        sets.sort();
        println!("pass {pass}: {sets:#?}");
        assert!(
            !sets.is_empty(),
            "pass {pass} found nothing among {} files",
            files.len()
        );
    }
}
