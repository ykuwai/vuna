//! Music and spoken audio: the `audio_scan` rows and the songs, albums and artists listed from
//! them (D-083).

use super::common::*;
use vuna_library::{Album, Artist, AudioEntry, AudioMeta, AudioScope};

struct Song<'a> {
    path: &'a str,
    title: Option<&'a str>,
    artist: Option<&'a str>,
    album: Option<&'a str>,
    album_artist: Option<&'a str>,
    disc: Option<u32>,
    track: Option<u32>,
    cover: bool,
    spoken: bool,
}

const SONG: Song<'static> = Song {
    path: "",
    title: None,
    artist: None,
    album: None,
    album_artist: None,
    disc: None,
    track: None,
    cover: false,
    spoken: false,
};

fn entry(n: u128, s: Song<'_>) -> AudioEntry {
    AudioEntry {
        path: PathBuf::from(s.path),
        size: 100 + n as u64,
        mtime_ns: 5_000,
        meta: AudioMeta {
            title: s.title.map(str::to_owned),
            artist: s.artist.map(str::to_owned),
            album: s.album.map(str::to_owned),
            album_artist: s.album_artist.map(str::to_owned),
            disc_no: s.disc,
            track_no: s.track,
            track_total: s.track.map(|_| 12),
            year: Some(2000 + n as i32),
            genre: Some("Rock".into()),
            duration: Some(60.0),
            has_embedded_cover: s.cover,
            spoken: s.spoken,
            ..AudioMeta::new(id(n))
        },
    }
}

/// Two albums of one band (one with a guest on a track, grouped by the album artist), a
/// compilation, a loose song, a song without tags and a podcast episode.
fn library() -> (tempfile::TempDir, Library) {
    let (dir, lib) = open_temp();
    let rows = vec![
        entry(
            1,
            Song {
                path: "/m/Band/First/02 b.mp3",
                title: Some("Bee"),
                artist: Some("Band"),
                album: Some("First"),
                track: Some(2),
                ..SONG
            },
        ),
        entry(
            2,
            Song {
                path: "/m/Band/First/01 a.mp3",
                title: Some("Ay"),
                artist: Some("Band"),
                album: Some("First"),
                track: Some(1),
                cover: true,
                ..SONG
            },
        ),
        entry(
            3,
            Song {
                path: "/m/Band/First/10 guest.mp3",
                title: Some("Guest"),
                artist: Some("Band feat. Guest"),
                album_artist: Some("Band"),
                album: Some("First"),
                track: Some(10),
                ..SONG
            },
        ),
        entry(
            4,
            Song {
                path: "/m/Band/second/2-01.flac",
                title: Some("Disc two"),
                artist: Some("Band"),
                album: Some("second"),
                disc: Some(2),
                track: Some(1),
                cover: true,
                ..SONG
            },
        ),
        entry(
            5,
            Song {
                path: "/m/Band/second/1-05.flac",
                title: Some("Disc one"),
                artist: Some("Band"),
                album: Some("second"),
                disc: Some(1),
                track: Some(5),
                ..SONG
            },
        ),
        entry(
            6,
            Song {
                path: "/m/Hits/01.m4a",
                title: Some("Hit"),
                artist: Some("Someone"),
                album_artist: Some("Various Artists"),
                album: Some("Hits"),
                track: Some(1),
                ..SONG
            },
        ),
        entry(
            7,
            Song {
                path: "/m/loose.mp3",
                title: Some("Loose"),
                artist: Some("Band"),
                ..SONG
            },
        ),
        entry(
            8,
            Song {
                path: "/m/untagged song.ogg",
                // Blank tags count as none.
                artist: Some("  "),
                album: Some(""),
                ..SONG
            },
        ),
        entry(
            9,
            Song {
                path: "/p/Show/ep1.mp3",
                title: Some("Episode 1"),
                artist: Some("Host"),
                album: Some("Show"),
                spoken: true,
                ..SONG
            },
        ),
    ];
    lib.upsert_audio_scans(&rows).unwrap();
    (dir, lib)
}

fn titles(rows: &[AudioEntry]) -> Vec<String> {
    rows.iter().map(|r| r.title()).collect()
}

#[test]
fn songs_list_by_artist_album_disc_and_track() {
    let (_d, lib) = library();
    assert_eq!(
        titles(&lib.songs(AudioScope::Music).unwrap()),
        [
            // No artist sorts first, as "".
            "untagged song",
            "Ay",
            "Bee",
            "Guest",
            "Disc one",
            "Disc two",
            // Within an artist, the songs without an album come last.
            "Loose",
            "Hit",
        ]
    );
    assert_eq!(
        titles(&lib.songs(AudioScope::Spoken).unwrap()),
        ["Episode 1"]
    );
    assert_eq!(lib.songs(AudioScope::Both).unwrap().len(), 9);
    // Blank texts were stored as none.
    let untagged = &lib.songs(AudioScope::Music).unwrap()[0];
    assert_eq!(untagged.meta.artist, None);
    assert_eq!(untagged.meta.album, None);
    assert_eq!(untagged.group_artist(), "");
}

#[test]
fn songs_are_found_by_title_artist_album_or_file_name() {
    let (_d, lib) = library();
    let find = |q: &str, scope| titles(&lib.search_songs(q, scope, 50).unwrap());
    // Title, any case.
    assert_eq!(find("bee", AudioScope::Music), ["Bee"]);
    // The artist, and the album artist of a song by a guest.
    assert_eq!(find("guest", AudioScope::Music), ["Guest"]);
    assert_eq!(find("various", AudioScope::Music), ["Hit"]);
    // An album, in album order.
    assert_eq!(
        find(" SECOND ", AudioScope::Music),
        ["Disc one", "Disc two"]
    );
    // The file name of a song without tags.
    assert_eq!(find("untagged", AudioScope::Music), ["untagged song"]);
    // Spoken audio only in its own scope.
    assert!(find("episode", AudioScope::Music).is_empty());
    assert_eq!(find("show", AudioScope::Spoken), ["Episode 1"]);
    assert_eq!(
        find("band", AudioScope::Both),
        ["Ay", "Bee", "Guest", "Disc one", "Disc two", "Loose"]
    );
    // A blank query lists the scope, up to the limit.
    assert_eq!(lib.search_songs("", AudioScope::Music, 3).unwrap().len(), 3);
    assert_eq!(
        titles(&lib.search_songs("  ", AudioScope::Music, 50).unwrap()),
        titles(&lib.songs(AudioScope::Music).unwrap())
    );
}

#[test]
fn albums_group_by_the_album_artist_and_leave_out_spoken_audio() {
    let (_d, lib) = library();
    let albums = lib.albums().unwrap();
    let names: Vec<(&str, &str, usize)> = albums
        .iter()
        .map(|a| (a.artist.as_str(), a.title.as_str(), a.tracks))
        .collect();
    assert_eq!(
        names,
        [
            ("Band", "First", 3),
            ("Band", "second", 2),
            ("Various Artists", "Hits", 1)
        ]
    );
    let first: &Album = &albums[0];
    assert_eq!(first.first_path, Path::new("/m/Band/First/01 a.mp3"));
    assert_eq!(first.cover_media, Some(id(2)));
    assert_eq!(first.duration, 180.0);
    assert_eq!(first.year, Some(2003));
    assert_eq!(albums[1].first_path, Path::new("/m/Band/second/1-05.flac"));
    assert_eq!(albums[1].cover_media, Some(id(4)));
    assert_eq!(albums[2].cover_media, None);
    assert_eq!(
        titles(&lib.album_songs("Band", "First").unwrap()),
        ["Ay", "Bee", "Guest"]
    );
    assert_eq!(
        titles(&lib.album_songs("Band", "second").unwrap()),
        ["Disc one", "Disc two"]
    );
    assert!(lib.album_songs("Host", "Show").unwrap().is_empty());
}

#[test]
fn artists_count_their_albums_and_songs() {
    let (_d, lib) = library();
    let artists: Vec<Artist> = lib.artists().unwrap();
    let rows: Vec<(&str, usize, usize)> = artists
        .iter()
        .map(|a| (a.name.as_str(), a.albums, a.songs))
        .collect();
    assert_eq!(
        rows,
        [("", 0, 1), ("Band", 2, 6), ("Various Artists", 1, 1)]
    );
    assert_eq!(
        titles(&lib.artist_songs("Band").unwrap()),
        ["Ay", "Bee", "Guest", "Disc one", "Disc two", "Loose"]
    );
}

#[test]
fn a_row_counts_only_while_the_file_is_unchanged_and_follows_renames() {
    let (_d, lib) = library();
    let path = Path::new("/m/Band/First/01 a.mp3");
    let row = lib.audio_scan(path, 102, 5_000).unwrap().unwrap();
    assert_eq!(row.meta.media, id(2));
    assert!(row.meta.has_embedded_cover);
    assert!(lib.audio_scan(path, 102, 6_000).unwrap().is_none());
    assert!(lib.audio_scan(path, 1, 5_000).unwrap().is_none());
    assert_eq!(lib.audio_of(&id(2)).unwrap().unwrap().path, path);
    assert!(lib.audio_of(&id(99)).unwrap().is_none());

    let folder = lib.audio_in_folder(Path::new("/m/Band/First")).unwrap();
    assert_eq!(titles(&folder), ["Ay", "Bee", "Guest"]);

    let renamed = Path::new("/m/Band/First/01 renamed.mp3");
    lib.rename_path(path, renamed).unwrap();
    assert!(lib.audio_scan(path, 102, 5_000).unwrap().is_none());
    assert!(lib.audio_scan(renamed, 102, 5_000).unwrap().is_some());

    lib.rename_folder(Path::new("/m/Band"), Path::new("/m/The Band"))
        .unwrap();
    assert_eq!(
        lib.audio_in_folder(Path::new("/m/The Band/First"))
            .unwrap()
            .len(),
        3
    );
    assert!(
        lib.audio_in_folder(Path::new("/m/Band/First"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn lyrics_and_numbers_are_kept_as_scanned() {
    let (_d, lib) = open_temp();
    let lyrics = "[00:01.00]one\n[00:02.50]two";
    let mut e = entry(1, SONG);
    e.path = PathBuf::from("/m/x.flac");
    e.meta.embedded_lyrics = Some(lyrics.into());
    e.meta.disc_total = Some(2);
    lib.upsert_audio_scans(&[e.clone()]).unwrap();
    let back = lib
        .audio_scan(&e.path, e.size, e.mtime_ns)
        .unwrap()
        .unwrap();
    assert_eq!(back, e);
    // A row for the same path is replaced.
    e.meta.embedded_lyrics = None;
    e.mtime_ns = 9;
    lib.upsert_audio_scans(&[e.clone()]).unwrap();
    assert_eq!(lib.songs(AudioScope::Both).unwrap(), [e]);
}

#[test]
fn songs_never_show_in_the_video_and_photo_lists() {
    let (_d, lib) = library();
    let (video, song) = (id(50), id(51));
    lib.record_open(&video, Path::new("/v/a.mp4"), "A", Some(60.0))
        .unwrap();
    lib.record_open_kind(
        StoredKind::Audio,
        &song,
        Path::new("/m/played.mp3"),
        "Played",
        Some(30.0),
    )
    .unwrap();
    lib.set_favorite(&song, true).unwrap();
    assert_eq!(
        media_of(&lib.history(10, 0).unwrap()),
        std::slice::from_ref(&video)
    );
    assert_eq!(
        media_of(&lib.history_kinds(StoredKinds::ALL, 10, 0).unwrap()),
        std::slice::from_ref(&video)
    );
    assert!(
        lib.favorites_kinds(StoredKinds::ALL, 10, 0)
            .unwrap()
            .is_empty()
    );
    assert!(
        lib.search_kinds("played", StoredKinds::ALL, 10)
            .unwrap()
            .is_empty()
    );
    // Asked for, a played song is listed, as audio.
    let audio = lib.history_kinds(StoredKinds::AUDIO, 10, 0).unwrap();
    assert_eq!(media_of(&audio), std::slice::from_ref(&song));
    assert_eq!(audio[0].kind, StoredKind::Audio);
    assert_eq!(
        lib.history_kinds(StoredKinds::ALL.with(StoredKind::Audio), 10, 0)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        media_of(&lib.favorites_kinds(StoredKinds::AUDIO, 10, 0).unwrap()),
        [song]
    );
}

#[test]
fn scans_of_files_that_are_gone_are_pruned() {
    let (dir, lib) = open_temp();
    let here = dir.path().join("here.mp3");
    std::fs::write(&here, b"x").unwrap();
    let gone = dir.path().join("gone.mp3");
    let mut a = entry(1, SONG);
    a.path = here.clone();
    let mut b = entry(2, SONG);
    b.path = gone;
    // A song of a drive that is not plugged in: not found either, but not below a root given.
    let mut c = entry(3, SONG);
    c.path = PathBuf::from("/Volumes/Unplugged/Music/song.mp3");
    lib.upsert_audio_scans(&[a, b, c]).unwrap();
    // Only what lies below the roots given is looked at.
    let other = dir.path().join("elsewhere");
    assert_eq!(lib.prune_audio_scans(&[other], || {}, |_| true).unwrap(), 0);
    // A root that is not there (as the caller says) is let alone.
    let root = dir.path().to_path_buf();
    assert_eq!(
        lib.prune_audio_scans(std::slice::from_ref(&root), || {}, |_| false)
            .unwrap(),
        0
    );
    let mut paced = 0;
    assert_eq!(
        lib.prune_audio_scans(std::slice::from_ref(&root), || paced += 1, |_| true)
            .unwrap(),
        1
    );
    assert_eq!(paced, 2);
    let left: Vec<PathBuf> = lib
        .songs(AudioScope::Both)
        .unwrap()
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&here));
}

/// A drive mounted on a folder (Linux) leaves that folder empty when it is unplugged, and the
/// songs of a drive that goes during the pass are not found either: none of them is dropped.
/// A removed album folder's songs are.
#[test]
fn scans_below_an_empty_or_vanished_mount_are_kept() {
    let (dir, lib) = open_temp();
    let music = dir.path().join("Music");
    let nas = music.join("nas");
    let deleted = music.join("Old Album");
    std::fs::create_dir_all(&nas).unwrap();
    std::fs::write(music.join("kept.mp3"), b"x").unwrap();
    let rows: Vec<AudioEntry> = [
        nas.join("song.mp3"),
        nas.join("Album/deep.mp3"),
        deleted.join("01.mp3"),
        deleted.join("CD1/02.mp3"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, p)| AudioEntry {
        path: p,
        ..entry(i as u128 + 1, SONG)
    })
    .collect();
    lib.upsert_audio_scans(&rows).unwrap();
    // The root itself an empty mount point: nothing goes.
    assert_eq!(
        lib.prune_audio_scans(std::slice::from_ref(&nas), || {}, |_| true)
            .unwrap(),
        0
    );
    // The root that goes during the pass (asked again before the delete): nothing goes.
    let asked = std::cell::Cell::new(0);
    let gone_midway = |_: &Path| {
        asked.set(asked.get() + 1);
        asked.get() == 1
    };
    assert_eq!(
        lib.prune_audio_scans(std::slice::from_ref(&music), || {}, gone_midway)
            .unwrap(),
        0
    );
    assert_eq!(asked.get(), 2);
    // Otherwise only the removed album's songs go.
    assert_eq!(
        lib.prune_audio_scans(std::slice::from_ref(&music), || {}, |_| true)
            .unwrap(),
        2
    );
    let left: Vec<PathBuf> = lib
        .songs(AudioScope::Both)
        .unwrap()
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|p| p.starts_with(&nas)), "{left:?}");
}

/// What the file watcher saw go: only the rows at or below those paths are looked at, a folder
/// takes everything below it, and the rule of the full prune still keeps what may be unplugged.
#[test]
fn scans_at_the_paths_seen_to_go_are_pruned_and_no_others() {
    let (dir, lib) = open_temp();
    let music = dir.path().join("Music");
    let nas = music.join("nas");
    std::fs::create_dir_all(&nas).unwrap();
    std::fs::write(music.join("kept.mp3"), b"x").unwrap();
    let rows: Vec<AudioEntry> = [
        music.join("deleted.mp3"),
        music.join("also gone.mp3"),
        music.join("Album/01.mp3"),
        music.join("Album/CD1/02.mp3"),
        // A sibling whose name starts like the removed folder's.
        music.join("Album 2/03.mp3"),
        nas.join("song.mp3"),
        music.join("kept.mp3"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, p)| AudioEntry {
        path: p,
        ..entry(i as u128 + 1, SONG)
    })
    .collect();
    lib.upsert_audio_scans(&rows).unwrap();
    let roots = std::slice::from_ref(&music);
    // Nothing named: nothing looked at.
    assert_eq!(lib.prune_audio_scans_at(roots, &[], |_| true).unwrap(), 0);
    // A file that is still there, and a song below an empty mount point: kept.
    assert_eq!(
        lib.prune_audio_scans_at(roots, &[music.join("kept.mp3"), nas.clone()], |_| true)
            .unwrap(),
        0
    );
    // A root that is not there now: kept.
    assert_eq!(
        lib.prune_audio_scans_at(roots, &[music.join("deleted.mp3")], |_| false)
            .unwrap(),
        0
    );
    // A file, and a folder with everything below it; "also gone.mp3" was not named.
    assert_eq!(
        lib.prune_audio_scans_at(
            roots,
            &[music.join("deleted.mp3"), music.join("Album")],
            |_| true
        )
        .unwrap(),
        3
    );
    let mut left: Vec<PathBuf> = lib
        .songs(AudioScope::Both)
        .unwrap()
        .into_iter()
        .map(|s| s.path)
        .collect();
    left.sort();
    let mut want = vec![
        music.join("Album 2/03.mp3"),
        music.join("also gone.mp3"),
        music.join("kept.mp3"),
        nas.join("song.mp3"),
    ];
    want.sort();
    assert_eq!(left, want);
}

/// The songs of a folder taken out of the sidebar go, plugged in or not; the others stay.
#[test]
fn scans_outside_the_saved_folders_are_dropped() {
    let (_dir, lib) = open_temp();
    let rows: Vec<AudioEntry> = ["/m/a.mp3", "/m/sub/b.mp3", "/mx/c.mp3", "/other/d.mp3"]
        .into_iter()
        .enumerate()
        .map(|(i, p)| AudioEntry {
            path: PathBuf::from(p),
            ..entry(i as u128 + 1, SONG)
        })
        .collect();
    lib.upsert_audio_scans(&rows).unwrap();
    assert_eq!(lib.audio_scan_media().unwrap().len(), 4);
    assert_eq!(
        lib.drop_audio_scans_outside(&[PathBuf::from("/m/")])
            .unwrap(),
        2
    );
    let mut left: Vec<PathBuf> = lib
        .songs(AudioScope::Both)
        .unwrap()
        .into_iter()
        .map(|s| s.path)
        .collect();
    left.sort();
    assert_eq!(
        left,
        [PathBuf::from("/m/a.mp3"), PathBuf::from("/m/sub/b.mp3")]
    );
    let mut media = lib.audio_scan_media().unwrap();
    media.sort();
    let mut expected = vec![id(1), id(2)];
    expected.sort();
    assert_eq!(media, expected);
    // No saved folder at all: nothing is left.
    assert_eq!(lib.drop_audio_scans_outside(&[]).unwrap(), 2);
    assert!(lib.audio_scan_media().unwrap().is_empty());
}

/// A song opened in a tab is an audio row from its first write on, and stays out of every list
/// of the video pages: the history, search, next-up's finished videos and the duplicate
/// finder's known paths (D-083).
#[test]
fn an_opened_song_stays_out_of_the_video_lists() {
    let (_dir, lib) = open_temp();
    let song = id(1);
    let video = id(2);
    let photo = id(3);
    let song_path = Path::new("/m/song.mp3");
    // The open: details first (not watched yet), then the history once played long enough.
    lib.remember_details_kind(StoredKind::Audio, &song, song_path, "Song", None)
        .unwrap();
    // The later writes name no kind and keep it.
    lib.remember_details(&song, song_path, "Song", Some(200.0))
        .unwrap();
    lib.save_position(&song, 199.0, Some(200.0), true).unwrap();
    lib.record_open_kind(StoredKind::Audio, &song, song_path, "Song", Some(200.0))
        .unwrap();
    lib.record_open(&video, Path::new("/v/clip.mkv"), "Clip", Some(200.0))
        .unwrap();
    lib.save_position(&video, 199.0, Some(200.0), true).unwrap();
    lib.remember_path_kind(StoredKind::Image, &photo, Path::new("/p/a.jpg"))
        .unwrap();

    assert_eq!(
        media_of(&lib.history(10, 0).unwrap()),
        std::slice::from_ref(&video)
    );
    assert_eq!(
        media_of(&lib.search("", 10).unwrap()),
        std::slice::from_ref(&video)
    );
    assert!(media_of(&lib.search("Song", 10).unwrap()).is_empty());
    let finished: Vec<PathBuf> = lib
        .finished_paths(0.9, 10)
        .unwrap()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(finished, [PathBuf::from("/v/clip.mkv")]);
    let mut known = lib.known_paths().unwrap();
    known.sort();
    assert_eq!(
        known,
        [PathBuf::from("/p/a.jpg"), PathBuf::from("/v/clip.mkv")]
    );
    // The song is still there for the music side.
    assert_eq!(
        media_of(&lib.history_kinds(StoredKinds::AUDIO, 10, 0).unwrap()),
        [song]
    );
}

/// A song an older build stored as a video becomes audio again when it is opened.
#[test]
fn opening_a_song_repairs_a_video_row() {
    let (_dir, lib) = open_temp();
    let song = id(1);
    let path = Path::new("/m/old.mp3");
    lib.record_open(&song, path, "Old", Some(100.0)).unwrap();
    assert_eq!(
        media_of(&lib.history(10, 0).unwrap()),
        std::slice::from_ref(&song)
    );
    lib.remember_details_kind(StoredKind::Audio, &song, path, "Old", None)
        .unwrap();
    assert!(lib.history(10, 0).unwrap().is_empty());
}

#[test]
fn spoken_positions_are_read_in_one_go_for_spoken_files_only() {
    let (_d, lib) = library();
    assert!(lib.spoken_positions().unwrap().is_empty());
    // The podcast episode and a song were both left part-way.
    lib.save_position(&id(9), 125.0, Some(600.0), true).unwrap();
    lib.save_position(&id(1), 30.0, Some(60.0), true).unwrap();
    let at = lib.spoken_positions().unwrap();
    assert_eq!(at.len(), 1);
    assert_eq!(at.get(&id(9)), Some(&125.0));
}

#[test]
fn clearing_the_history_keeps_where_spoken_audio_was_left() {
    let (_dir, lib) = open_temp();
    let (book, song, video) = (id(1), id(2), id(3));
    let book_path = Path::new("/m/book.m4b");
    lib.record_open_kind(StoredKind::Audio, &book, book_path, "Book", Some(9000.0))
        .unwrap();
    lib.save_position(&book, 4321.0, Some(9000.0), true)
        .unwrap();
    lib.record_open_kind(
        StoredKind::Audio,
        &song,
        Path::new("/m/song.mp3"),
        "Song",
        None,
    )
    .unwrap();
    lib.record_open(&video, Path::new("/v/clip.mkv"), "Clip", Some(200.0))
        .unwrap();
    lib.save_position(&video, 50.0, Some(200.0), true).unwrap();

    lib.clear_history().unwrap();
    // The video goes, as the History page shows.
    assert!(lib.history(10, 0).unwrap().is_empty());
    assert_eq!(lib.playback(&video).unwrap(), None);
    assert_eq!(lib.paths(&video).unwrap(), Vec::<PathBuf>::new());
    // The audiobook keeps its place and its path; the song its path.
    assert_eq!(lib.playback(&book).unwrap().unwrap().position, 4321.0);
    assert_eq!(lib.paths(&book).unwrap(), [PathBuf::from(book_path)]);
    assert_eq!(lib.paths(&song).unwrap(), [PathBuf::from("/m/song.mp3")]);
    assert_eq!(
        media_of(&lib.history_kinds(StoredKinds::AUDIO, 10, 0).unwrap()),
        [song.clone(), book.clone()]
    );
}

/// A song starred, playlisted or marked from a folder list before it was ever opened is
/// remembered as audio (the app's `remember_path` names the kind) and so stays off the video
/// pages; a row a video write made first is repaired by it.
#[test]
fn a_song_remembered_from_a_list_never_becomes_a_video() {
    let (_dir, lib) = open_temp();
    let (fav, listed, wrong) = (id(1), id(2), id(3));
    lib.remember_path_kind(StoredKind::Audio, &fav, Path::new("/m/a.mp3"))
        .unwrap();
    lib.set_favorite(&fav, true).unwrap();
    lib.remember_path_kind(StoredKind::Audio, &listed, Path::new("/m/b.flac"))
        .unwrap();
    let list = lib.create_playlist("Mix").unwrap();
    lib.add_to_playlist(list, &listed).unwrap();
    // A row made a video by an older build, starred, then remembered again as audio.
    lib.remember_path(&wrong, Path::new("/m/c.ogg")).unwrap();
    lib.set_favorite(&wrong, true).unwrap();
    assert_eq!(
        media_of(&lib.favorites(10, 0).unwrap()),
        std::slice::from_ref(&wrong)
    );
    lib.remember_path_kind(StoredKind::Audio, &wrong, Path::new("/m/c.ogg"))
        .unwrap();

    assert!(lib.favorites(10, 0).unwrap().is_empty());
    assert!(
        lib.favorites_kinds(StoredKinds::ALL, 10, 0)
            .unwrap()
            .is_empty()
    );
    assert!(lib.playlist_items(list).unwrap().is_empty());
    assert!(lib.history(10, 0).unwrap().is_empty());
    assert!(lib.search("", 10).unwrap().is_empty());
    let mut starred = media_of(&lib.favorites_kinds(StoredKinds::AUDIO, 10, 0).unwrap());
    starred.sort();
    assert_eq!(starred, [fav, wrong]);
    assert_eq!(
        media_of(&lib.playlist_items_kinds(list, StoredKinds::AUDIO).unwrap()),
        [listed]
    );
}

#[test]
fn what_listening_found_is_kept_with_the_spoken_answer_until_the_file_changes() {
    let (_dir, lib) = library();
    // Every row starts not listened to, and is listed for it.
    let unheard = lib.audio_unheard(None, 100).unwrap();
    assert_eq!(unheard.len(), lib.songs(AudioScope::Both).unwrap().len());
    assert!(unheard.iter().all(|e| e.meta.content.is_none()));
    let first = lib.audio_unheard(None, 2).unwrap();
    assert_eq!(first.len(), 2);
    let rest = lib.audio_unheard(Some(&first[1].path), 100).unwrap();
    assert_eq!(rest.len(), unheard.len() - 2);
    assert!(rest.iter().all(|e| first.iter().all(|f| f.path != e.path)));
    let loose = unheard
        .iter()
        .find(|e| !e.meta.spoken)
        .cloned()
        .expect("a song");
    // Speech: the row is spoken now, and is not listed again.
    assert_eq!(
        lib.set_audio_content(&[(loose.clone(), 2, true)]).unwrap(),
        1
    );
    let row = lib
        .audio_scan(&loose.path, loose.size, loose.mtime_ns)
        .unwrap()
        .unwrap();
    assert_eq!((row.meta.content, row.meta.spoken), (Some(2), true));
    assert!(
        lib.audio_unheard(None, 100)
            .unwrap()
            .iter()
            .all(|e| e.path != loose.path)
    );
    // The same answer again changes nothing; a file rewritten meanwhile keeps its new row.
    assert_eq!(
        lib.set_audio_content(&[(loose.clone(), 2, true)]).unwrap(),
        0
    );
    let changed = AudioEntry {
        mtime_ns: loose.mtime_ns + 1,
        ..loose.clone()
    };
    assert_eq!(lib.set_audio_content(&[(changed, 1, false)]).unwrap(), 0);
    // A rescan of a changed file is listened to again.
    let rescanned = AudioEntry {
        mtime_ns: loose.mtime_ns + 1,
        meta: AudioMeta {
            content: None,
            ..row.meta.clone()
        },
        ..loose.clone()
    };
    lib.upsert_audio_scans(&[rescanned]).unwrap();
    assert!(
        lib.audio_unheard(None, 100)
            .unwrap()
            .iter()
            .any(|e| e.path == loose.path)
    );
    // A row written with what the tags settled is not listed.
    let settled = AudioEntry {
        meta: AudioMeta {
            content: Some(vuna_library::CONTENT_BY_TAGS),
            ..loose.meta.clone()
        },
        ..loose
    };
    lib.upsert_audio_scans(std::slice::from_ref(&settled))
        .unwrap();
    assert!(
        lib.audio_unheard(None, 100)
            .unwrap()
            .iter()
            .all(|e| e.path != settled.path)
    );
}

#[test]
fn a_song_whose_tags_were_edited_keeps_what_was_attached_to_it() {
    let (_dir, lib) = open_temp();
    let path = Path::new("/music/a.mp3");
    let (old, new) = (id(1), id(2));
    lib.upsert_audio_scans(&[entry(
        1,
        Song {
            path: "/music/a.mp3",
            title: Some("Old"),
            ..SONG
        },
    )])
    .unwrap();
    lib.record_open_kind(StoredKind::Audio, &old, path, "Old", Some(60.0))
        .unwrap();
    lib.set_favorite(&old, true).unwrap();
    lib.save_position(&old, 12.0, Some(60.0), false).unwrap();
    lib.set_memo(StoredKind::Audio, &old, path, "a memo")
        .unwrap();
    lib.add_tag(StoredKind::Audio, &old, path, "road").unwrap();
    let list = lib.create_playlist("Mix").unwrap();
    lib.add_to_playlist(list, &old).unwrap();

    lib.carry_edited_audio(&old, &new, path).unwrap();
    assert!(lib.is_favorite(&new).unwrap());
    assert_eq!(lib.playback(&new).unwrap().map(|p| p.position), Some(12.0));
    assert_eq!(
        lib.memo(&new).unwrap().map(|m| m.text).as_deref(),
        Some("a memo")
    );
    assert_eq!(lib.tags_of(&new).unwrap().len(), 1);
    assert_eq!(lib.paths(&new).unwrap(), [path.to_path_buf()]);
    assert_eq!(lib.media_at(path).unwrap(), Some(new.clone()));
    assert_eq!(
        lib.audio_scan(path, 101, 5_000)
            .unwrap()
            .map(|e| e.meta.media),
        Some(new.clone())
    );
    // Nothing else held the old content: it is gone, with what hung on it.
    assert!(!lib.is_favorite(&old).unwrap());
    assert!(lib.memo(&old).unwrap().is_none());
    assert!(lib.paths(&old).unwrap().is_empty());
    // Doing it again (the same edit reported twice) changes nothing.
    lib.carry_edited_audio(&old, &new, path).unwrap();
    assert!(lib.is_favorite(&new).unwrap());
}

#[test]
fn a_copy_elsewhere_keeps_its_own_marks_when_one_is_edited() {
    let (dir, lib) = open_temp();
    let (a, b) = (dir.path().join("a.mp3"), dir.path().join("b.mp3"));
    let (old, new) = (id(1), id(2));
    // The copy at b still holds the old content (its size says so).
    std::fs::write(&b, vec![0u8; old.size() as usize]).unwrap();
    std::fs::write(&a, b"edited").unwrap();
    lib.record_open_kind(StoredKind::Audio, &old, &a, "Song", None)
        .unwrap();
    lib.record_open_kind(StoredKind::Audio, &old, &b, "Song", None)
        .unwrap();
    lib.set_favorite(&old, true).unwrap();
    lib.carry_edited_audio(&old, &new, &a).unwrap();
    assert!(lib.is_favorite(&new).unwrap());
    assert!(lib.is_favorite(&old).unwrap());
    assert_eq!(lib.paths(&old).unwrap(), [b]);
    assert_eq!(lib.paths(&new).unwrap(), [a]);
}

#[test]
fn a_song_moved_in_the_file_manager_then_edited_takes_its_marks_along() {
    let (dir, lib) = open_temp();
    let (was, now) = (dir.path().join("old/a.mp3"), dir.path().join("new/a.mp3"));
    let (old, new) = (id(1), id(2));
    // Played at `was`, moved to `now` behind vuna's back: the row of `was` is stale.
    lib.record_open_kind(StoredKind::Audio, &old, &was, "Song", None)
        .unwrap();
    lib.set_favorite(&old, true).unwrap();
    lib.set_memo(StoredKind::Audio, &old, &was, "kept").unwrap();
    std::fs::create_dir_all(now.parent().unwrap()).unwrap();
    std::fs::write(&now, b"edited").unwrap();
    // A copy of another size at the old place is not the old content either.
    std::fs::create_dir_all(was.parent().unwrap()).unwrap();
    std::fs::write(&was, b"something else").unwrap();
    lib.carry_edited_audio(&old, &new, &now).unwrap();
    assert!(lib.is_favorite(&new).unwrap());
    assert_eq!(
        lib.memo(&new).unwrap().map(|m| m.text).as_deref(),
        Some("kept")
    );
    assert_eq!(lib.media_at(&now).unwrap(), Some(new.clone()));
    // Moved, not copied: the old content is gone with its stale row.
    assert!(!lib.is_favorite(&old).unwrap());
    assert!(lib.paths(&old).unwrap().is_empty());
}
