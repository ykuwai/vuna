//! Reading the tagged files `cargo xtask testdata-audio` makes (see
//! `xtask/src/testdata/audio.rs`, which says what they hold). Each test skips when the files
//! were not made.

use std::path::{Path, PathBuf};
use vuna_audio::{lrc, spoken, tags};

/// `testdata/audio/<name>`, or `None` (with a note) when it was not made.
fn testdata(name: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/audio")
        .join(name);
    if path.is_file() {
        Some(path)
    } else {
        eprintln!(
            "skipping: {} missing (run `cargo xtask testdata-audio`)",
            path.display()
        );
        None
    }
}

fn near(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() < 0.2)
}

#[test]
fn an_mp3_gives_every_field_its_cover_and_synced_lyrics() {
    let Some(path) = testdata("tagged.mp3") else {
        return;
    };
    let t = tags::read(&path).unwrap();
    assert_eq!(t.title.as_deref(), Some("Ichi 一"));
    assert_eq!(t.artist.as_deref(), Some("テスト Artist"));
    assert_eq!(t.album.as_deref(), Some("Test Album"));
    assert_eq!(t.album_artist.as_deref(), Some("Test Album Artist"));
    assert_eq!((t.track_no, t.track_total), (Some(3), Some(12)));
    assert_eq!((t.disc_no, t.disc_total), (Some(1), Some(2)));
    assert_eq!(t.year, Some(2021));
    assert_eq!(t.genre.as_deref(), Some("Rock"));
    assert!(near(t.duration, 3.0), "{:?}", t.duration);
    let cover = t.cover.as_ref().expect("a cover");
    assert_eq!(cover.mime, "image/jpeg");
    assert!(cover.data.starts_with(&[0xFF, 0xD8]));
    let lyrics = lrc::parse(t.lyrics.as_deref().expect("lyrics"));
    assert_eq!(
        lyrics.synced.unwrap(),
        [
            (0.5, "first line".to_owned()),
            (1.5, "second line".to_owned())
        ]
    );
    assert!(!spoken::is_spoken(&t, &path, None));
}

#[test]
fn an_m4a_gives_its_atoms_its_png_cover_and_plain_lyrics() {
    let Some(path) = testdata("tagged.m4a") else {
        return;
    };
    let t = tags::read(&path).unwrap();
    assert_eq!(t.title.as_deref(), Some("M4A Song"));
    assert_eq!(t.artist.as_deref(), Some("M4A Artist"));
    assert_eq!(t.album.as_deref(), Some("M4A Album"));
    assert_eq!(t.album_artist.as_deref(), Some("M4A Album Artist"));
    assert_eq!((t.track_no, t.track_total), (Some(5), Some(9)));
    assert_eq!((t.disc_no, t.disc_total), (Some(2), Some(2)));
    assert_eq!(t.year, Some(2019));
    assert_eq!(t.genre.as_deref(), Some("Pop"));
    assert!(near(t.duration, 2.0), "{:?}", t.duration);
    assert_eq!(t.cover.as_ref().map(|c| c.mime.as_str()), Some("image/png"));
    let lyrics = lrc::parse(t.lyrics.as_deref().expect("lyrics"));
    assert_eq!(lyrics.synced, None);
    assert_eq!(
        lyrics.plain.as_deref(),
        Some("plain words\nsecond plain line")
    );
}

#[test]
fn a_flac_gives_its_vorbis_comments_and_lyrics() {
    let Some(path) = testdata("tagged.flac") else {
        return;
    };
    let t = tags::read(&path).unwrap();
    assert_eq!(t.title.as_deref(), Some("FLAC Song"));
    assert_eq!(t.artist.as_deref(), Some("FLAC Artist"));
    assert_eq!(t.album.as_deref(), Some("FLAC Album"));
    assert_eq!(t.album_artist, None);
    assert_eq!(t.track_no, Some(1));
    assert_eq!(t.genre.as_deref(), Some("Jazz"));
    assert!(t.cover.is_none());
    let lyrics = lrc::parse(t.lyrics.as_deref().expect("lyrics"));
    assert_eq!(lyrics.synced.unwrap(), [(0.5, "flac line".to_owned())]);
}

#[test]
fn a_file_without_tags_has_its_lyrics_beside_it() {
    let Some(path) = testdata("sidecar.opus") else {
        return;
    };
    let t = tags::read(&path).unwrap();
    assert_eq!(t.title, None);
    assert_eq!(t.lyrics, None);
    assert!(t.cover.is_none());
    assert!(near(t.duration, 2.0), "{:?}", t.duration);
    let Some(_) = testdata("sidecar.lrc") else {
        return;
    };
    let lyrics = lrc::read_sidecar(&path).unwrap();
    assert_eq!(
        lyrics.synced.unwrap(),
        [
            (0.2, "from the side".to_owned()),
            (1.0, "word by word".to_owned())
        ]
    );
}

#[test]
fn podcasts_and_audiobooks_are_spoken() {
    for name in ["podcast.mp3", "book.m4b"] {
        let Some(path) = testdata(name) else {
            return;
        };
        let t = tags::read(&path).unwrap();
        assert!(spoken::is_spoken(&t, &path, None), "{name}");
    }
    let Some(path) = testdata("book.m4b") else {
        return;
    };
    assert_eq!(
        tags::read(&path).unwrap().title.as_deref(),
        Some("Chapter One")
    );
}

/// A copy of the podcast (no lyrics) in `tmp`, with `frames` added to its ID3v2 tag by lofty.
fn podcast_with(tmp: &Path, frames: Vec<lofty::id3::v2::Frame<'static>>) -> Option<PathBuf> {
    use lofty::config::{ParseOptions, WriteOptions};
    use lofty::file::AudioFile;
    use lofty::tag::TagExt;

    let source = testdata("podcast.mp3")?;
    let copy = tmp.join("copy.mp3");
    std::fs::copy(&source, &copy).unwrap();
    let mut f = std::fs::File::open(&copy).unwrap();
    let mpeg = lofty::mpeg::MpegFile::read_from(&mut f, ParseOptions::new()).unwrap();
    drop(f);
    let mut id3 = mpeg.id3v2().cloned().unwrap_or_default();
    for frame in frames {
        id3.insert(frame);
    }
    id3.save_to_path(&copy, WriteOptions::default()).unwrap();
    Some(copy)
}

fn uslt(text: &str) -> lofty::id3::v2::Frame<'static> {
    lofty::id3::v2::Frame::UnsynchronizedText(lofty::id3::v2::UnsynchronizedTextFrame::new(
        lofty::TextEncoding::UTF8,
        *b"eng",
        String::new(),
        text.to_owned(),
    ))
}

#[test]
fn id3_uslt_lyrics_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(copy) = podcast_with(tmp.path(), vec![uslt("words\nmore words")]) else {
        return;
    };
    let t = tags::read(&copy).unwrap();
    assert_eq!(t.lyrics.as_deref(), Some("words\nmore words"));
}

#[test]
fn synced_id3_lyrics_are_read_as_lrc() {
    use lofty::id3::v2::{
        BinaryFrame, Frame, FrameId, SyncTextContentType, SynchronizedTextFrame, TimestampFormat,
    };

    let sylt = SynchronizedTextFrame::new(
        lofty::TextEncoding::UTF8,
        *b"eng",
        TimestampFormat::MS,
        SyncTextContentType::Lyrics,
        None,
        vec![(500, "one".into()), (2250, "two".into())],
    );
    let sylt = Frame::Binary(BinaryFrame::new(
        FrameId::Valid("SYLT".into()),
        sylt.as_bytes().unwrap(),
    ));
    // Plain lyrics beside the timed ones: the timed ones win.
    let tmp = tempfile::tempdir().unwrap();
    let Some(copy) = podcast_with(tmp.path(), vec![uslt("no times"), sylt]) else {
        return;
    };
    let t = tags::read(&copy).unwrap();
    assert_eq!(t.genre.as_deref(), Some("Podcast"));
    let lyrics = lrc::parse(t.lyrics.as_deref().expect("the SYLT lines"));
    assert_eq!(
        lyrics.synced.unwrap(),
        [(0.5, "one".to_owned()), (2.25, "two".to_owned())]
    );
}

#[test]
fn what_is_not_audio_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let text = tmp.path().join("notes.mp3");
    std::fs::write(&text, b"this is not an mp3 at all").unwrap();
    assert!(tags::read(&text).is_err());
    assert!(tags::read(&tmp.path().join("missing.mp3")).is_err());
}

/// A copy of `testdata/audio/<name>` in `dir`, to be written to.
fn copy_of(name: &str, dir: &Path) -> Option<PathBuf> {
    let from = testdata(name)?;
    let to = dir.join(name);
    std::fs::copy(&from, &to).unwrap();
    Some(to)
}

#[test]
fn an_edit_sets_and_clears_fields_and_keeps_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["tagged.mp3", "tagged.m4a", "tagged.flac"] {
        let Some(path) = copy_of(name, tmp.path()) else {
            return;
        };
        let before = tags::read(&path).unwrap();
        let edit = tags::TagEdit {
            title: Some("New Title 新".to_owned()),
            artist: Some("New Artist".to_owned()),
            album_artist: Some(String::new()),
            track_no: Some(Some(7)),
            year: Some(Some(1999)),
            genre: Some("Ambient".to_owned()),
            ..Default::default()
        };
        tags::write(&path, &edit).unwrap();
        let after = tags::read(&path).unwrap();
        assert_eq!(after.title.as_deref(), Some("New Title 新"), "{name}");
        assert_eq!(after.artist.as_deref(), Some("New Artist"), "{name}");
        assert_eq!(after.album_artist, None, "{name}");
        assert_eq!(after.track_no, Some(7), "{name}");
        assert_eq!(after.year, Some(1999), "{name}");
        assert_eq!(after.genre.as_deref(), Some("Ambient"), "{name}");
        // What was not edited stays: the album, the lyrics, the cover, the sound.
        assert_eq!(after.album, before.album, "{name}");
        assert_eq!(after.lyrics, before.lyrics, "{name}");
        assert_eq!(after.cover, before.cover, "{name}");
        assert!(near(after.duration, before.duration.unwrap()), "{name}");
        // Nothing is left beside it.
        let left: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("vuna-tags"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

#[test]
fn an_edit_replaces_the_front_cover() {
    let tmp = tempfile::tempdir().unwrap();
    let (Some(path), Some(m4a)) = (copy_of("tagged.mp3", tmp.path()), testdata("tagged.m4a"))
    else {
        return;
    };
    let png = tags::read(&m4a).unwrap().cover.expect("the m4a's cover");
    let edit = tags::TagEdit {
        cover: Some(png.clone()),
        ..Default::default()
    };
    tags::write(&path, &edit).unwrap();
    let cover = tags::read(&path).unwrap().cover.expect("a cover");
    assert_eq!(cover.mime, "image/png");
    assert_eq!(cover.data, png.data);
}

#[test]
fn a_file_that_cannot_be_written_is_left_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let text = tmp.path().join("notes.mp3");
    std::fs::write(&text, b"this is not an mp3 at all").unwrap();
    let edit = tags::TagEdit {
        title: Some("x".to_owned()),
        ..Default::default()
    };
    assert!(tags::write(&text, &edit).is_err());
    assert_eq!(std::fs::read(&text).unwrap(), b"this is not an mp3 at all");
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}
