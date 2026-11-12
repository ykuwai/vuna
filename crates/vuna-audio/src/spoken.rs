//! Telling spoken audio (podcasts, audiobooks, lectures) from music. The two behave differently:
//! a song starts at 0 every time, an episode or a book always resumes where it was left.

use crate::AudioTags;
use crate::content::Content;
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

/// Genres that say nothing either way: a comedy album or a talk show, the news set to music, a
/// file tagged by a tool that names no genre.
const UNDECIDED_GENRES: &[&str] = &[
    "comedy",
    "other",
    "others",
    "unknown",
    "misc",
    "miscellaneous",
    "none",
    "genre",
    "news",
    "education",
    "educational",
    "documentary",
    "radio",
    "religion",
    "religion & spirituality",
    "spirituality",
    "self-help",
    "society & culture",
    "books",
    "kids & family",
    "children's",
    "children",
    "その他",
];

/// Whether the tags (and the name) settle what the file is, so that listening to it is not
/// needed ([`crate::content`]): a spoken genre or an audiobook's `.m4b`, a genre of music
/// (any other than the ones that say nothing, see `UNDECIDED_GENRES`), or a numbered track of
/// an album. Only the files left are listened to: those without a genre that says something
/// and outside an album, where [`is_spoken`] has only the length to go by.
pub fn tags_decide(tags: &AudioTags, path: &Path) -> bool {
    if tags.track_no.is_some() && tags.album.as_deref().is_some_and(|a| !a.trim().is_empty()) {
        return true;
    }
    if is_spoken(tags, path, Some(0.0)) {
        // A spoken genre or `.m4b` (the length was left out).
        return true;
    }
    tags.genre.as_deref().is_some_and(|g| {
        g.split([';', '/', ',', '\0'])
            .map(|g| g.trim().to_lowercase())
            .any(|g| !g.is_empty() && !UNDECIDED_GENRES.contains(&g.as_str()))
    })
}

/// Whether the file is spoken audio, from its tags and, when they do not settle it
/// ([`tags_decide`]), from what listening to it found. A clear answer from listening decides;
/// with [`Content::Unknown`] (nothing heard clearly, or not listened to yet) the answer is
/// [`is_spoken`]'s, as before listening existed.
pub fn decide(tags: &AudioTags, path: &Path, duration: Option<f64>, content: Content) -> bool {
    if tags_decide(tags, path) {
        return is_spoken(tags, path, duration);
    }
    match content {
        Content::Speech => true,
        Content::Music => false,
        Content::Unknown => is_spoken(tags, path, duration),
    }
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

    fn album_track(genre: Option<&str>) -> AudioTags {
        AudioTags {
            album: Some("An album".into()),
            ..tags(genre, Some(4), Some(3000.0))
        }
    }

    #[test]
    fn decisive_tags_are_not_listened_to() {
        let p = Path::new(SONG);
        // A spoken genre, an audiobook, a genre of music, a numbered track of an album.
        assert!(tags_decide(&tags(Some("Podcast"), None, None), p));
        assert!(tags_decide(&tags(None, None, None), Path::new("/b/a.m4b")));
        assert!(tags_decide(&tags(Some("Jazz"), None, None), p));
        assert!(tags_decide(&tags(Some("Comedy; Rock"), None, None), p));
        assert!(tags_decide(&album_track(None), p));
        // No genre, or one that says nothing, and no album track: listened to.
        assert!(!tags_decide(&tags(None, None, Some(3000.0)), p));
        assert!(!tags_decide(&tags(Some("Comedy"), None, None), p));
        assert!(!tags_decide(&tags(Some(" "), Some(2), None), p));
        assert!(
            !tags_decide(&tags(None, Some(2), None), p),
            "a number without an album"
        );
    }

    #[test]
    fn listening_decides_only_what_the_tags_leave_open_and_unknown_changes_nothing() {
        let p = Path::new(SONG);
        let long = tags(None, None, Some(3000.0));
        let short = tags(None, None, Some(200.0));
        for t in [&long, &short] {
            // Unknown: exactly the rule of the tags.
            assert_eq!(decide(t, p, None, Content::Unknown), is_spoken(t, p, None));
        }
        // A short recording of a voice is spoken; a long mix without tags is music.
        assert!(decide(&short, p, None, Content::Speech));
        assert!(!decide(&long, p, None, Content::Music));
        // Decisive tags win over what was heard.
        let pod = tags(Some("Podcast"), None, Some(200.0));
        assert!(decide(&pod, p, None, Content::Music));
        let rock = tags(Some("Rock"), None, Some(200.0));
        assert!(!decide(&rock, p, None, Content::Speech));
        // An interlude of an album that is only talk stays with its album.
        assert!(!decide(&album_track(None), p, None, Content::Speech));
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
