//! Telling spoken audio (podcasts, audiobooks, lectures) from music. The two behave differently:
//! a song starts at 0 every time, an episode or a book always resumes where it was left.

use crate::AudioTags;
use std::path::Path;

/// From this length on, a file without album track numbers counts as spoken: a song is rarely
/// that long, and a long track of an album (a symphony, a live set) has its number.
pub const LONG_SECONDS: f64 = 20.0 * 60.0;

/// Genre words that mean spoken audio, compared without case.
const SPOKEN_GENRES: &[&str] = &[
    "podcast",
    "podcasts",
    "audiobook",
    "audiobooks",
    "audio book",
    "speech",
    "spoken",
    "spoken word",
    "spoken & audio",
    "talk",
    "lecture",
    "ポッドキャスト",
    "オーディオブック",
    "朗読",
];

/// Whether the file at `path` with these tags is spoken audio. `duration` (seconds) is what the
/// caller knows of the length; without it the tags' duration is used.
///
/// Spoken when any of these holds:
/// - the genre is one of the podcast, audiobook or speech genres (any case, also as one part of a
///   genre list like `Podcast; News`);
/// - the file is an audiobook by its extension (`.m4b`);
/// - it lasts at least [`LONG_SECONDS`] and has no track number.
pub fn is_spoken(tags: &AudioTags, path: &Path, duration: Option<f64>) -> bool {
    if tags.genre.as_deref().is_some_and(spoken_genre) {
        return true;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if vuna_core::kinds::SPOKEN_EXTENSIONS
        .iter()
        .any(|e| e.eq_ignore_ascii_case(ext))
    {
        return true;
    }
    let length = duration.or(tags.duration).unwrap_or(0.0);
    length >= LONG_SECONDS && tags.track_no.is_none()
}

fn spoken_genre(genre: &str) -> bool {
    genre
        .split([';', '/', ',', '\0'])
        .map(|g| g.trim().to_lowercase())
        .any(|g| SPOKEN_GENRES.contains(&g.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(genre: Option<&str>, track: Option<u32>, duration: Option<f64>) -> AudioTags {
        AudioTags {
            genre: genre.map(str::to_owned),
            track_no: track,
            duration,
            ..AudioTags::default()
        }
    }

    const SONG: &str = "/m/a.mp3";

    #[test]
    fn the_genre_names_spoken_audio_in_any_case_and_list() {
        for g in [
            "Podcast",
            "PODCAST",
            " podcasts ",
            "Audiobook",
            "Audio Book",
            "Speech",
            "Spoken Word",
            "News; Podcast",
            "Podcast/Comedy",
            "ポッドキャスト",
            "オーディオブック",
        ] {
            assert!(
                is_spoken(&tags(Some(g), Some(1), Some(60.0)), Path::new(SONG), None),
                "{g}"
            );
        }
        for g in [
            "Rock",
            "Pop",
            "Speed Metal",
            "Spokane Jazz",
            "",
            "Classical",
        ] {
            assert!(
                !is_spoken(&tags(Some(g), None, Some(60.0)), Path::new(SONG), None),
                "{g}"
            );
        }
    }

    #[test]
    fn an_m4b_is_a_book_whatever_its_tags() {
        let t = tags(Some("Rock"), Some(1), Some(30.0));
        assert!(is_spoken(&t, Path::new("/b/Book.M4B"), None));
        assert!(!is_spoken(&t, Path::new("/b/Book.m4a"), None));
    }

    #[test]
    fn a_long_file_without_a_track_number_is_spoken() {
        let p = Path::new(SONG);
        assert!(is_spoken(&tags(None, None, Some(LONG_SECONDS)), p, None));
        assert!(is_spoken(&tags(None, None, Some(3600.0)), p, None));
        // Shorter, or numbered as part of an album: music.
        assert!(!is_spoken(
            &tags(None, None, Some(LONG_SECONDS - 1.0)),
            p,
            None
        ));
        assert!(!is_spoken(&tags(None, Some(3), Some(3600.0)), p, None));
        assert!(!is_spoken(&tags(None, None, None), p, None));
        // The caller's duration counts over the tags'.
        assert!(is_spoken(&tags(None, None, None), p, Some(1500.0)));
        assert!(!is_spoken(&tags(None, None, Some(3600.0)), p, Some(200.0)));
    }
}
