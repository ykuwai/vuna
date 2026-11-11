//! What a tab playing a song or spoken audio knows of it (D-083): the names from its tags, its
//! cover, its lyrics and the mood of the picture drawn when it has no cover. Gathered once per
//! open on the open worker ([`gather`]), which reads the library's scan of the file or, for a
//! file no scan has seen, its tags.

use std::path::{Path, PathBuf};
use vuna_audio::Lyrics;
use vuna_audio::mood::Mood;
use vuna_core::{AudioRole, AudioStatus, MediaId};
use vuna_library::Library;

/// Where a song's lyrics came from, in the order they are looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsSource {
    /// A `.lrc` file of the same name beside the song.
    Sidecar,
    /// The lyrics stored in the file's tags.
    Embedded,
    /// Looked up on the internet (LRCLIB). Not looked up yet: a later step fills this in from
    /// [`Track::wants_online_lyrics`], off the UI thread, and hands the result to the tab the
    /// same way the open does.
    #[allow(dead_code)]
    Online,
}

/// A song's lyrics and where they came from.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundLyrics {
    pub source: LyricsSource,
    pub lyrics: Lyrics,
}

/// One song, as the now-playing view shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// From the tags; `None` when they do not say (the view shows the file name).
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// A podcast, an audiobook: it resumes where it stopped.
    pub spoken: bool,
    /// The picture to show: the song's own cover (from the cache) or its folder's.
    pub cover: Option<PathBuf>,
    pub lyrics: Option<FoundLyrics>,
    /// The generated picture's look, when there is no cover.
    pub mood: Mood,
}

impl Track {
    pub fn role(&self) -> AudioRole {
        if self.spoken {
            AudioRole::Spoken
        } else {
            AudioRole::Music
        }
    }

    /// What the MCP status says of it.
    pub fn status(&self) -> AudioStatus {
        AudioStatus {
            artist: self.artist.clone(),
            album: self.album.clone(),
            spoken: self.spoken,
        }
    }

    /// No lyrics were found in the file or beside it: the place where an online lookup (a
    /// later step, with its own setting) comes in.
    #[allow(dead_code)]
    pub fn wants_online_lyrics(&self) -> bool {
        self.lyrics.is_none()
    }
}

/// The lyrics found without the network: the `.lrc` beside the song first (it is what the user
/// put there, usually synced), then the ones in the file.
pub fn local_lyrics(path: &Path, embedded: Option<&str>) -> Option<FoundLyrics> {
    if let Some(lyrics) = vuna_audio::lrc::read_sidecar(path) {
        return Some(FoundLyrics {
            source: LyricsSource::Sidecar,
            lyrics,
        });
    }
    let lyrics = vuna_audio::lrc::parse(embedded?);
    (!lyrics.is_empty()).then_some(FoundLyrics {
        source: LyricsSource::Embedded,
        lyrics,
    })
}

/// What the tags of the song at `path` say, from the library's scan when it has one, else read
/// from the file (and its cover kept in the cache, so the next open and the music pages find
/// it). Blocking: call it on a worker.
pub fn gather(lib: Option<&Library>, media: Option<&MediaId>, path: &Path) -> Track {
    let scanned = match (lib, media) {
        (Some(lib), Some(media)) => lib.audio_of(media).ok().flatten(),
        _ => None,
    };
    let (title, artist, album, genre, year, spoken, lyrics_text) = match scanned {
        Some(row) => {
            let m = row.meta;
            (
                m.title,
                m.artist.or(m.album_artist),
                m.album,
                m.genre,
                m.year,
                m.spoken,
                m.embedded_lyrics,
            )
        }
        None => {
            let tags = vuna_audio::tags::read(path).unwrap_or_else(|e| {
                tracing::debug!("tags of {}: {e}", path.display());
                vuna_audio::AudioTags::default()
            });
            if let (Some(picture), Some(media), Some(dir)) =
                (&tags.cover, media, super::covers::dir())
            {
                super::covers::save_in(&dir, media, picture);
            }
            let spoken = vuna_audio::spoken::is_spoken(&tags, path, tags.duration);
            (
                tags.title,
                tags.artist.or(tags.album_artist),
                tags.album,
                tags.genre,
                tags.year,
                spoken,
                tags.lyrics,
            )
        }
    };
    let cover = match media {
        Some(media) => super::covers::cover_for(media, path),
        None => path.parent().and_then(vuna_audio::cover::find_folder_cover),
    };
    let clean = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let (title, artist, album) = (clean(title), clean(artist), clean(album));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mood = Mood::from_tags(
        title.as_deref().unwrap_or(&stem),
        artist.as_deref().unwrap_or(""),
        album.as_deref().unwrap_or(""),
        genre.as_deref().unwrap_or(""),
        year,
        spoken,
    );
    Track {
        lyrics: local_lyrics(path, lyrics_text.as_deref()),
        title,
        artist,
        album,
        spoken,
        cover,
        mood,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn testdata(name: &str) -> Option<PathBuf> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/audio")
            .join(name);
        p.is_file().then_some(p)
    }

    #[test]
    fn the_lrc_beside_the_song_comes_before_the_lyrics_in_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let song = tmp.path().join("song.mp3");
        std::fs::write(&song, b"x").unwrap();
        // Only the file's own.
        let found = local_lyrics(&song, Some("[00:01.00]From the tags")).unwrap();
        assert_eq!(found.source, LyricsSource::Embedded);
        assert_eq!(
            found.lyrics.synced,
            Some(vec![(1.0, "From the tags".to_owned())])
        );
        // Plain text in the file is plain lyrics.
        let plain = local_lyrics(&song, Some("Just words\nand more")).unwrap();
        assert_eq!(plain.lyrics.synced, None);
        assert!(plain.lyrics.plain.unwrap().contains("and more"));
        // A sidecar wins.
        std::fs::write(tmp.path().join("song.lrc"), "[00:02.50]From the sidecar\n").unwrap();
        let found = local_lyrics(&song, Some("[00:01.00]From the tags")).unwrap();
        assert_eq!(found.source, LyricsSource::Sidecar);
        assert_eq!(
            found.lyrics.synced,
            Some(vec![(2.5, "From the sidecar".to_owned())])
        );
        // Nothing anywhere, or only blank text: none.
        std::fs::remove_file(tmp.path().join("song.lrc")).unwrap();
        assert_eq!(local_lyrics(&song, None), None);
        assert_eq!(local_lyrics(&song, Some("  \n ")), None);
    }

    #[test]
    fn an_unscanned_song_is_read_from_its_tags() {
        let (Some(mp3), Some(podcast)) = (testdata("tagged.mp3"), testdata("podcast.mp3")) else {
            eprintln!("skipping: testdata/audio missing (run `cargo xtask testdata-audio`)");
            return;
        };
        let track = gather(None, None, &mp3);
        assert!(track.title.is_some());
        assert_eq!(track.album.as_deref(), Some("Test Album"));
        assert!(!track.spoken);
        assert_eq!(track.role(), AudioRole::Music);
        assert!(track.lyrics.is_some(), "the tagged song has lyrics");
        let talk = gather(None, None, &podcast);
        assert!(talk.spoken);
        assert_eq!(talk.role(), AudioRole::Spoken);
        assert_eq!(talk.mood.style, vuna_audio::mood::STYLE_VOICE);
        // Not a song at all: the file name stands in, nothing breaks.
        let tmp = tempfile::tempdir().unwrap();
        let junk = tmp.path().join("noise.mp3");
        std::fs::write(&junk, b"not audio").unwrap();
        let none = gather(None, None, &junk);
        assert_eq!(none.title, None);
        assert_eq!(none.lyrics, None);
    }
}
