//! Tests for photos: `image_scan`, kinds, the provisional id and playlists of mixed kinds.

use crate::common::*;
use std::time::Instant;

fn meta(taken: Option<i64>) -> ImageMeta {
    ImageMeta {
        format: Some("jpeg".into()),
        width: 4000,
        height: 3000,
        taken_unix: taken,
        ..ImageMeta::default()
    }
}

fn entry(path: &str, size: u64, mtime_ns: i64, taken: Option<i64>) -> ImageEntry {
    ImageEntry {
        path: PathBuf::from(path),
        size,
        mtime_ns,
        meta: meta(taken),
        sort_key: 0,
    }
}

fn names(entries: &[ImageEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// A real file, so `record_view_image` can stat it.
fn photo(dir: &Path, name: &str, len: usize) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, vec![name.len() as u8; len]).unwrap();
    path
}

#[test]
fn scan_round_trip_and_validity() {
    let (_dir, lib) = open_temp();
    let mut e = entry("/p/a.jpg", 100, 5_000_000_000, Some(1_700_000_000));
    e.meta.orientation = 6;
    e.meta.taken_offset_min = Some(540);
    e.meta.make = Some("Canon".into());
    e.meta.exif_json = Some("{\"iso\":100}".into());
    e.meta.has_gps = true;
    e.meta.animated = true;
    e.meta.frame_count = Some(12);
    e.meta.content_identifier = Some("ABC-123".into());
    lib.upsert_image_scan(&e).unwrap();

    let got = lib
        .image_scan(Path::new("/p/a.jpg"), 100, 5_000_000_000)
        .unwrap();
    assert_eq!(got, Some(e.meta.clone()));
    // A changed size or modification time makes the row invalid, not gone.
    assert_eq!(
        lib.image_scan(Path::new("/p/a.jpg"), 101, 5_000_000_000)
            .unwrap(),
        None
    );
    assert_eq!(
        lib.image_scan(Path::new("/p/a.jpg"), 100, 5_000_000_001)
            .unwrap(),
        None
    );
    assert_eq!(
        lib.image_scan(Path::new("/p/other.jpg"), 100, 5_000_000_000)
            .unwrap(),
        None
    );
    let listed = lib
        .images_in_folder(Path::new("/p"), ImageOrder::NewestFirst)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].size, listed[0].mtime_ns), (100, 5_000_000_000));
    assert_eq!(listed[0].sort_key, 1_700_000_000);

    // Rescanning replaces the row.
    let mut again = entry("/p/a.jpg", 200, 6_000_000_000, None);
    again.meta.width = 10;
    lib.upsert_image_scan(&again).unwrap();
    assert_eq!(
        lib.image_scan(Path::new("/p/a.jpg"), 100, 5_000_000_000)
            .unwrap(),
        None
    );
    let now = lib
        .image_scan(Path::new("/p/a.jpg"), 200, 6_000_000_000)
        .unwrap()
        .unwrap();
    assert_eq!((now.width, now.taken_unix, now.has_gps), (10, None, false));
    assert_eq!(
        lib.images_in_folder(Path::new("/p"), ImageOrder::NewestFirst)
            .unwrap()
            .len(),
        1
    );

    lib.forget_image_scan(Path::new("/p/a.jpg")).unwrap();
    lib.forget_image_scan(Path::new("/p/a.jpg")).unwrap();
    assert!(
        lib.images_in_folder(Path::new("/p"), ImageOrder::NewestFirst)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn folder_facts_hold_what_a_listing_needs_and_only_for_that_folder() {
    let (_dir, lib) = open_temp();
    let mut a = entry("/p/a.jpg", 100, 5_000_000_000, Some(1_700_000_000));
    a.meta.width = 640;
    a.meta.height = 480;
    a.meta.animated = true;
    a.meta.make = Some("camera".into());
    lib.upsert_image_scans(&[
        a,
        entry("/p/b b.png", 7, 9, None),
        entry("/p/sub/deep.jpg", 1, 1, None),
        entry("/q/other.jpg", 1, 1, None),
    ])
    .unwrap();
    let mut facts = lib.image_facts_in_folder(Path::new("/p")).unwrap();
    facts.sort_by(|x, y| x.name.cmp(&y.name));
    let names: Vec<&str> = facts.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a.jpg", "b b.png"]);
    let a = &facts[0];
    assert_eq!((a.size, a.mtime_ns), (100, 5_000_000_000));
    assert_eq!((a.width, a.height), (640, 480));
    assert_eq!(a.taken_unix, Some(1_700_000_000));
    assert!(a.animated);
    assert!(
        lib.image_facts_in_folder(Path::new("/nowhere"))
            .unwrap()
            .is_empty()
    );

    // The rows of named files alone, however many are asked for.
    let some = lib
        .image_facts_of(&[
            PathBuf::from("/p/b b.png"),
            PathBuf::from("/q/other.jpg"),
            PathBuf::from("/p/missing.jpg"),
        ])
        .unwrap();
    let mut names: Vec<&str> = some.iter().map(|f| f.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["b b.png", "other.jpg"]);
    let many: Vec<PathBuf> = (0..1000)
        .map(|i| PathBuf::from(format!("/p/none{i}.jpg")))
        .collect();
    assert!(lib.image_facts_of(&many).unwrap().is_empty());
    assert!(lib.image_facts_of(&[]).unwrap().is_empty());
}

#[test]
fn bad_orientation_is_rejected_and_writes_nothing() {
    let (_dir, lib) = open_temp();
    let good = entry("/p/good.jpg", 1, 1, None);
    let mut bad = entry("/p/bad.jpg", 1, 1, None);
    bad.meta.orientation = 9;
    assert!(matches!(
        lib.upsert_image_scans(&[good, bad]),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(lib.image_count_in_folder(Path::new("/p")).unwrap(), 0);
}

#[test]
fn folder_listing_orders_by_date_with_missing_dates_by_mtime() {
    let (_dir, lib) = open_temp();
    let s = 1_000_000_000;
    lib.upsert_image_scans(&[
        entry("/p/old.jpg", 1, 1, Some(100)),
        entry("/p/new.jpg", 1, 1, Some(300)),
        // No date taken: placed by its modification time (200 s).
        entry("/p/nodate.png", 1, 200 * s, None),
        entry("/p/mid.jpg", 1, 1, Some(200)),
        // The same instant sorts by path.
        entry("/p/mid2.jpg", 1, 1, Some(200)),
        entry("/p/sub/deep.jpg", 1, 1, Some(999)),
        entry("/q/other.jpg", 1, 1, Some(999)),
    ])
    .unwrap();
    let newest = lib
        .images_in_folder(Path::new("/p/"), ImageOrder::NewestFirst)
        .unwrap();
    assert_eq!(
        names(&newest),
        ["new.jpg", "mid.jpg", "mid2.jpg", "nodate.png", "old.jpg"]
    );
    let oldest = lib
        .images_in_folder(Path::new("/p"), ImageOrder::OldestFirst)
        .unwrap();
    assert_eq!(
        names(&oldest),
        ["old.jpg", "mid.jpg", "mid2.jpg", "nodate.png", "new.jpg"]
    );
    assert_eq!(lib.image_count_in_folder(Path::new("/p")).unwrap(), 5);
    assert_eq!(lib.image_count_in_folder(Path::new("/p/sub")).unwrap(), 1);
    assert_eq!(lib.image_count_in_folder(Path::new("/none")).unwrap(), 0);
    let mut counts = lib.image_counts().unwrap();
    counts.sort();
    assert_eq!(
        counts,
        [
            (PathBuf::from("/p"), 5),
            (PathBuf::from("/p/sub"), 1),
            (PathBuf::from("/q"), 1)
        ]
    );
}

#[test]
fn search_images_by_file_name() {
    let (_dir, lib) = open_temp();
    lib.upsert_image_scans(&[
        entry("/Holiday/IMG_0001.JPG", 1, 1, Some(10)),
        entry("/Holiday/beach.png", 1, 1, Some(20)),
        entry("/img_folder/other.png", 1, 1, Some(30)),
    ])
    .unwrap();
    let hits = lib
        .search_images(" img_ ", ImageOrder::NewestFirst, 10)
        .unwrap();
    // The folder name does not match, only file names do.
    assert_eq!(names(&hits), ["IMG_0001.JPG"]);
    assert_eq!(
        names(
            &lib.search_images("PNG", ImageOrder::NewestFirst, 10)
                .unwrap()
        ),
        ["other.png", "beach.png"]
    );
    assert!(
        lib.search_images("  ", ImageOrder::NewestFirst, 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        lib.search_images("png", ImageOrder::OldestFirst, 1)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn live_photo_identifier_lookup() {
    let (_dir, lib) = open_temp();
    let mut a = entry("/p/a.heic", 1, 1, None);
    a.meta.content_identifier = Some("ID-1".into());
    lib.upsert_image_scans(&[a, entry("/p/b.jpg", 1, 1, None)])
        .unwrap();
    assert_eq!(
        names(&lib.images_with_content_identifier("ID-1").unwrap()),
        ["a.heic"]
    );
    assert!(lib.images_with_content_identifier("").unwrap().is_empty());
}

#[test]
fn rename_keeps_the_scan() {
    let (_dir, lib) = open_temp();
    lib.upsert_image_scan(&entry("/p/a.jpg", 7, 8, Some(5)))
        .unwrap();
    lib.rename_path(Path::new("/p/a.jpg"), Path::new("/q/b.jpg"))
        .unwrap();
    assert!(
        lib.image_scan(Path::new("/p/a.jpg"), 7, 8)
            .unwrap()
            .is_none()
    );
    assert!(
        lib.image_scan(Path::new("/q/b.jpg"), 7, 8)
            .unwrap()
            .is_some()
    );
    assert_eq!(lib.image_count_in_folder(Path::new("/q")).unwrap(), 1);
    assert_eq!(lib.image_count_in_folder(Path::new("/p")).unwrap(), 0);
}

#[test]
fn prune_drops_vanished_files_only() {
    let (dir, lib) = open_temp();
    let kept = photo(dir.path(), "kept.jpg", 10);
    let gone = dir.path().join("gone.jpg");
    lib.upsert_image_scans(&[
        entry(kept.to_str().unwrap(), 10, 1, None),
        entry(gone.to_str().unwrap(), 10, 1, None),
    ])
    .unwrap();
    // A provisional photo that nothing refers to goes too; one in the favorites stays.
    let orphan = photo(dir.path(), "orphan.jpg", 11);
    let loved = photo(dir.path(), "loved.jpg", 12);
    let orphan_id = lib.record_view_image(&orphan).unwrap();
    let loved_id = lib.record_view_image(&loved).unwrap();
    lib.set_favorite(&loved_id, true).unwrap();
    let hidden = photo(dir.path(), "hidden.jpg", 13);
    let hidden_id = lib.record_view_image(&hidden).unwrap();
    lib.set_not_interested(&hidden_id, true).unwrap();
    lib.remove_from_history(&hidden_id).unwrap();
    lib.remove_from_history(&orphan_id).unwrap();
    lib.remove_from_history(&loved_id).unwrap();

    assert_eq!(lib.prune_image_scans().unwrap(), 1);
    assert_eq!(
        names(
            &lib.images_in_folder(dir.path(), ImageOrder::NewestFirst)
                .unwrap()
        ),
        ["kept.jpg"]
    );
    assert!(!lib.is_provisional(&orphan_id).unwrap());
    assert!(lib.is_provisional(&loved_id).unwrap());
    // Marked not interested counts as a reference too.
    assert!(lib.is_provisional(&hidden_id).unwrap());
    assert_eq!(lib.pending_fingerprints(10).unwrap().len(), 2);
}

#[test]
fn kinds_filter_every_list_and_old_queries_stay_video_only() {
    let (dir, lib) = open_temp();
    let (v1, v2, _) = sample(&lib);
    let p = photo(dir.path(), "beach.jpg", 20);
    let pid = lib.record_view_image(&p).unwrap();
    lib.set_favorite(&v1, true).unwrap();
    lib.set_favorite(&pid, true).unwrap();

    // The plain queries know no photo.
    assert_eq!(lib.history(10, 0).unwrap().len(), 3);
    assert!(lib.history(10, 0).unwrap().iter().all(|h| h.media != pid));
    assert_eq!(
        media_of(&lib.favorites(10, 0).unwrap()),
        std::slice::from_ref(&v1)
    );
    assert!(lib.search("beach", 10).unwrap().is_empty());
    assert!(lib.search("", 10).unwrap().iter().all(|h| h.media != pid));
    let folders = lib.recent_folders(10).unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].path, Path::new("/videos"));

    // The photo shows up when asked for.
    let photos = lib.history_kinds(StoredKinds::IMAGE, 10, 0).unwrap();
    assert_eq!(media_of(&photos), std::slice::from_ref(&pid));
    assert_eq!(photos[0].kind, StoredKind::Image);
    assert_eq!(photos[0].path, p);
    assert_eq!(lib.history_kinds(StoredKinds::ALL, 10, 0).unwrap().len(), 4);
    assert_eq!(
        lib.history_kinds(StoredKinds::NONE, 10, 0).unwrap().len(),
        0
    );
    assert_eq!(
        media_of(&lib.search_kinds("BEACH", StoredKinds::IMAGE, 10).unwrap()),
        std::slice::from_ref(&pid)
    );
    assert!(
        lib.search_kinds("beach", StoredKinds::VIDEO, 10)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        lib.search_kinds("", StoredKinds::IMAGE, 10).unwrap(),
        photos
    );
    assert_eq!(
        media_of(&lib.favorites_kinds(StoredKinds::IMAGE, 10, 0).unwrap()),
        std::slice::from_ref(&pid)
    );
    assert_eq!(
        media_of(&lib.favorites_kinds(StoredKinds::ALL, 10, 0).unwrap()),
        [pid.clone(), v1.clone()]
    );
    assert_eq!(
        lib.recent_folders_kinds(StoredKinds::ALL, 10)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        lib.recent_folders_kinds(StoredKinds::IMAGE, 10).unwrap()[0].path,
        dir.path()
    );
    // Videos keep their kind.
    assert_eq!(lib.history(10, 0).unwrap()[0].kind, StoredKind::Video);
    let _ = v2;
}

#[test]
fn view_image_gives_a_stable_provisional_id_without_reading_the_file() {
    let (dir, lib) = open_temp();
    let p = photo(dir.path(), "a.jpg", 5000);
    let first = lib.record_view_image(&p).unwrap();
    assert!(lib.is_provisional(&first).unwrap());
    assert_eq!(first.size(), 5000);
    // Viewing again keeps the id and moves it to the top of the history.
    let q = photo(dir.path(), "b.jpg", 5000);
    let second = lib.record_view_image(&q).unwrap();
    assert_ne!(first, second);
    assert_eq!(lib.record_view_image(&p).unwrap(), first);
    assert_eq!(
        media_of(&lib.history_kinds(StoredKinds::IMAGE, 10, 0).unwrap()),
        [first.clone(), second]
    );
    assert_eq!(lib.paths(&first).unwrap(), std::slice::from_ref(&p));
    // A missing file is an error, a folder is not a photo.
    assert!(matches!(
        lib.record_view_image(&dir.path().join("none.jpg")),
        Err(Error::Io(_))
    ));
    assert!(matches!(
        lib.record_view_image(dir.path()),
        Err(Error::InvalidInput(_))
    ));
    // The size and dimensions of a valid scan reach the media row.
    let mtime = std::fs::metadata(&p)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    lib.upsert_image_scan(&entry(p.to_str().unwrap(), 5000, mtime, None))
        .unwrap();
    assert_eq!(lib.record_view_image(&p).unwrap(), first);
}

#[test]
fn a_replaced_file_gets_a_new_provisional_id() {
    let (dir, lib) = open_temp();
    let p = photo(dir.path(), "a.jpg", 100);
    let before = lib.record_view_image(&p).unwrap();
    std::fs::write(&p, vec![9u8; 200]).unwrap();
    let after = lib.record_view_image(&p).unwrap();
    assert_ne!(before, after);
    assert_eq!(lib.paths(&before).unwrap(), Vec::<PathBuf>::new());
    assert_eq!(lib.paths(&after).unwrap(), [p]);
}

#[test]
fn touching_a_photo_keeps_its_favorite_and_playlists() {
    let (dir, lib) = open_temp();
    let p = photo(dir.path(), "a.jpg", 100);
    let before = lib.record_view_image(&p).unwrap();
    let list = lib.create_playlist("Album").unwrap();
    lib.add_to_playlist(list, &before).unwrap();
    lib.set_favorite(&before, true).unwrap();

    // Same size, later modification time (an edit by another program, a restore from backup).
    let file = std::fs::File::options().write(true).open(&p).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
        .unwrap();
    drop(file);
    let after = lib.record_view_image(&p).unwrap();
    assert_ne!(before, after);
    assert!(lib.is_favorite(&after).unwrap());
    assert_eq!(lib.playlists_containing(&after).unwrap(), [list]);
    assert!(!lib.is_provisional(&before).unwrap());
    assert_eq!(lib.paths(&after).unwrap(), [p]);
    assert_eq!(lib.pending_fingerprints(10).unwrap().len(), 1);
}

#[test]
fn resolving_a_fingerprint_moves_everything_onto_the_real_id() {
    let (dir, lib) = open_temp();
    let p = photo(dir.path(), "a.jpg", 4000);
    let prov = lib.record_view_image(&p).unwrap();
    let list = lib.create_playlist("Album").unwrap();
    let other = lib.create_playlist("Other").unwrap();
    let filler = id(77);
    lib.record_open_kind(StoredKind::Image, &filler, Path::new("/f.jpg"), "", None)
        .unwrap();
    lib.add_to_playlist(list, &filler).unwrap();
    lib.add_to_playlist(list, &prov).unwrap();
    lib.add_to_playlist(other, &prov).unwrap();
    lib.set_favorite(&prov, true).unwrap();

    let pending = lib.pending_fingerprints(10).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!((&pending[0].media, &pending[0].path), (&prov, &p));

    assert_eq!(lib.fill_pending_fingerprints(10).unwrap(), 1);
    let real = vuna_library::fingerprint(&p).unwrap();
    assert!(!lib.is_provisional(&real).unwrap());
    assert!(!lib.is_provisional(&prov).unwrap());
    assert!(lib.pending_fingerprints(10).unwrap().is_empty());
    assert!(lib.is_favorite(&real).unwrap());
    assert!(!lib.is_favorite(&prov).unwrap());
    assert_eq!(lib.playlists_containing(&real).unwrap(), [list, other]);
    assert_eq!(lib.playlists_containing(&prov).unwrap(), Vec::<i64>::new());
    assert_eq!(lib.paths(&real).unwrap(), std::slice::from_ref(&p));
    let history = lib.history_kinds(StoredKinds::IMAGE, 10, 0).unwrap();
    let moved = history.iter().find(|h| h.media == real).unwrap();
    assert_eq!(moved.kind, StoredKind::Image);
    // The order in the playlist is kept: the filler came first.
    let items = lib.playlist_items_kinds(list, StoredKinds::IMAGE).unwrap();
    assert_eq!(media_of(&items), [filler, real.clone()]);
    // Resolving again, or something that was never provisional, is NotFound.
    assert!(matches!(
        lib.resolve_fingerprint(&prov, &real),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        lib.resolve_fingerprint(&real, &id(1)),
        Err(Error::NotFound)
    ));
    // Viewing the file now finds its real row: no new provisional id.
    assert_eq!(lib.record_view_image(&p).unwrap(), real);
}

#[test]
fn resolving_merges_into_an_existing_real_row() {
    let (dir, lib) = open_temp();
    let p = photo(dir.path(), "copy.jpg", 3000);
    let real = vuna_library::fingerprint(&p).unwrap();
    // The same content is already known under another path and in a playlist.
    lib.record_open_kind(
        StoredKind::Image,
        &real,
        Path::new("/elsewhere/orig.jpg"),
        "Orig",
        None,
    )
    .unwrap();
    let list = lib.create_playlist("A").unwrap();
    lib.add_to_playlist(list, &real).unwrap();

    let prov = lib.record_view_image(&p).unwrap();
    lib.add_to_playlist(list, &prov).unwrap();
    lib.set_favorite(&prov, true).unwrap();
    lib.resolve_fingerprint(&prov, &real).unwrap();

    let mut paths = lib.paths(&real).unwrap();
    paths.sort();
    assert_eq!(paths, [PathBuf::from("/elsewhere/orig.jpg"), p]);
    assert!(lib.is_favorite(&real).unwrap());
    // One item, not two.
    assert_eq!(
        media_of(&lib.playlist_items_kinds(list, StoredKinds::ALL).unwrap()),
        [real]
    );
}

#[test]
fn record_open_kind_sets_and_changes_the_kind() {
    let (_dir, lib) = open_temp();
    let a = id(1);
    // A favorite made before the path was known starts as a video.
    lib.set_favorite(&a, true).unwrap();
    lib.record_open_kind(StoredKind::Image, &a, Path::new("/p/a.jpg"), "", None)
        .unwrap();
    assert_eq!(lib.history(10, 0).unwrap().len(), 0);
    assert_eq!(
        media_of(&lib.history_kinds(StoredKinds::IMAGE, 10, 0).unwrap()),
        std::slice::from_ref(&a)
    );
    // The video path leaves the kind alone.
    lib.record_open(&a, Path::new("/p/a.jpg"), "T", None)
        .unwrap();
    assert_eq!(lib.history(10, 0).unwrap().len(), 0);
    // remember_path_kind does the same without the history.
    let b = id(2);
    lib.remember_path_kind(StoredKind::Image, &b, Path::new("/p/b.jpg"))
        .unwrap();
    lib.set_favorite(&b, true).unwrap();
    assert_eq!(
        media_of(&lib.favorites_kinds(StoredKinds::IMAGE, 10, 0).unwrap()),
        [b.clone(), a.clone()]
    );
    assert!(lib.favorites(10, 0).unwrap().is_empty());
}

#[test]
fn playlist_of_mixed_kinds() {
    let (_dir, lib) = open_temp();
    let (v, w) = (id(1), id(2));
    let (a, b) = (id(3), id(4));
    lib.record_open(&v, Path::new("/m/v.mp4"), "", None)
        .unwrap();
    lib.record_open(&w, Path::new("/m/w.mp4"), "", None)
        .unwrap();
    lib.remember_path_kind(StoredKind::Image, &a, Path::new("/m/a.jpg"))
        .unwrap();
    lib.remember_path_kind(StoredKind::Image, &b, Path::new("/m/b.jpg"))
        .unwrap();
    let list = lib.create_playlist("Trip").unwrap();
    let albums = lib.create_playlist("Album").unwrap();
    for m in [&v, &a, &w, &b] {
        lib.add_to_playlist(list, m).unwrap();
    }
    lib.add_to_playlist(albums, &a).unwrap();
    lib.add_to_playlist(albums, &b).unwrap();

    // Old queries show the videos only.
    assert_eq!(
        media_of(&lib.playlist_items(list).unwrap()),
        [v.clone(), w.clone()]
    );
    assert!(lib.playlist_items(albums).unwrap().is_empty());
    let by_id = |lib: &Library, kinds| -> Vec<(i64, usize, Option<MediaId>)> {
        let mut v: Vec<_> = lib
            .playlists_kinds(kinds)
            .unwrap()
            .into_iter()
            .map(|p| (p.id, p.count, p.cover))
            .collect();
        v.sort_by_key(|p| p.0);
        v
    };
    assert_eq!(
        by_id(&lib, StoredKinds::VIDEO),
        [(list, 2, Some(v.clone())), (albums, 0, None)]
    );
    assert_eq!(
        lib.playlists()
            .unwrap()
            .iter()
            .map(|p| p.count)
            .sum::<usize>(),
        2
    );
    assert_eq!(
        by_id(&lib, StoredKinds::IMAGE),
        [(list, 2, Some(a.clone())), (albums, 2, Some(a.clone()))]
    );
    assert_eq!(by_id(&lib, StoredKinds::ALL)[0], (list, 4, Some(v.clone())));

    // A mixed list keeps the playlist's order and tells the kinds apart.
    let all = lib.playlist_items_kinds(list, StoredKinds::ALL).unwrap();
    assert_eq!(media_of(&all), [v.clone(), a.clone(), w.clone(), b.clone()]);
    assert_eq!(
        all.iter().map(|m| m.kind).collect::<Vec<_>>(),
        [
            StoredKind::Video,
            StoredKind::Image,
            StoredKind::Video,
            StoredKind::Image
        ]
    );
    lib.move_in_playlist(list, &b, 0).unwrap();
    assert_eq!(
        media_of(&lib.playlist_items_kinds(list, StoredKinds::ALL).unwrap()),
        [b, v, a, w]
    );
}

#[test]
fn scale_20000_photos_list_a_folder_quickly() {
    let (_dir, lib) = open_temp();
    let mut entries = Vec::with_capacity(20_000);
    for folder in 0..4 {
        for i in 0..5_000u64 {
            // Every tenth photo has no date and sorts by its modification time.
            let taken = (i % 10 != 0).then(|| 1_600_000_000 + ((i * 7919) % 100_000) as i64);
            let mut e = entry(
                &format!("/photos/f{folder}/IMG_{i:05}.jpg"),
                1_000_000 + i,
                1_650_000_000_000_000_000 + (i as i64) * 1_000_000_000,
                taken,
            );
            e.meta.make = Some("Camera".into());
            e.meta.exif_json = Some("{\"iso\":200,\"f\":1.8,\"focal\":24}".into());
            entries.push(e);
        }
    }
    let t = Instant::now();
    lib.upsert_image_scans(&entries).unwrap();
    let write = t.elapsed();

    let mut best = std::time::Duration::MAX;
    let mut listed = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        listed = lib
            .images_in_folder(Path::new("/photos/f2"), ImageOrder::NewestFirst)
            .unwrap();
        best = best.min(t.elapsed());
    }
    assert_eq!(listed.len(), 5_000);
    assert!(listed.windows(2).all(|w| w[0].sort_key >= w[1].sort_key));
    let t = Instant::now();
    assert_eq!(
        lib.image_count_in_folder(Path::new("/photos/f3")).unwrap(),
        5_000
    );
    let count = t.elapsed();
    let t = Instant::now();
    let hits = lib
        .search_images("img_0001", ImageOrder::NewestFirst, 100)
        .unwrap();
    let search = t.elapsed();
    assert_eq!(hits.len(), 4 * 10);
    eprintln!(
        "20000 photos: write {write:?}, list 5000 {best:?}, count {count:?}, search {search:?}"
    );
    // Generous bounds (a loaded machine, a debug build); the measured values are far lower.
    assert!(best.as_millis() < 100, "listing took {best:?}");
    assert!(count.as_millis() < 100, "count took {count:?}");
    assert!(search.as_millis() < 1000, "search took {search:?}");
    assert!(write.as_secs() < 20, "write took {write:?}");
}

#[test]
fn concurrent_scans_views_and_listings() {
    let (dir, lib) = open_temp();
    let lib = Arc::new(lib);
    let files: Vec<PathBuf> = (0..20)
        .map(|i| photo(dir.path(), &format!("p{i}.jpg"), 100 + i))
        .collect();
    let writers: Vec<_> = (0..2)
        .map(|t| {
            let lib = Arc::clone(&lib);
            let files = files.clone();
            std::thread::spawn(move || {
                for round in 0..30 {
                    let batch: Vec<_> = files
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            entry(f.to_str().unwrap(), 100 + i as u64, round, Some(i as i64))
                        })
                        .collect();
                    lib.upsert_image_scans(&batch).unwrap();
                    lib.record_view_image(&files[(t + round as usize) % files.len()])
                        .unwrap();
                }
            })
        })
        .collect();
    let reader = {
        let lib = Arc::clone(&lib);
        let dir = dir.path().to_path_buf();
        std::thread::spawn(move || {
            for _ in 0..100 {
                let l = lib.images_in_folder(&dir, ImageOrder::NewestFirst).unwrap();
                assert!(l.len() <= 20);
                lib.history_kinds(StoredKinds::IMAGE, 5, 0).unwrap();
            }
        })
    };
    let worker = {
        let lib = Arc::clone(&lib);
        std::thread::spawn(move || {
            for _ in 0..10 {
                lib.fill_pending_fingerprints(5).unwrap();
            }
        })
    };
    for w in writers {
        w.join().unwrap();
    }
    reader.join().unwrap();
    worker.join().unwrap();
    assert_eq!(
        lib.images_in_folder(dir.path(), ImageOrder::NewestFirst)
            .unwrap()
            .len(),
        20
    );
}
