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
    /// Looked up on the internet (LRCLIB), for a song that has none of its own (see
    /// [`Track::wants_online_lyrics`] and `music::online`).
    Online,
}

/// A song's lyrics and where they came from.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundLyrics {
    pub source: LyricsSource,
    pub lyrics: Lyrics,
}

/// The largest side of a cover as the view holds it: sharp on the largest artwork the view
/// draws (a 4K window shows it at about 1000 px), and no 3000 px scan kept in memory per tab.
pub const COVER_MAX: u32 = 1024;

/// A cover decoded on the open worker, for the view to show without reading or decoding
/// anything on the UI thread: its pixels (at most [`COVER_MAX`] a side) and the light behind it.
#[derive(Clone)]
pub struct CoverPixels {
    pub pixels: slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    /// See `nowplaying::tint_of`.
    pub tint: (u8, u8, u8),
}

impl CoverPixels {
    /// Decodes and shrinks the picture at `path`; `None` when it cannot be read. Blocking.
    pub fn decode(path: &Path) -> Option<CoverPixels> {
        let options = vuna_image::DecodeOptions {
            max_size: Some((COVER_MAX, COVER_MAX)),
            prefer_scaled: true,
            ..Default::default()
        };
        let image = vuna_image::decode(path, &options)
            .map_err(|e| tracing::debug!("cover {}: {e}", path.display()))
            .ok()?;
        let (rgba, _) = image.rgba.as_chunks::<4>();
        let tint = super::nowplaying::tint_of(rgba.iter().map(|&[r, g, b, _]| (r, g, b)));
        let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &image.rgba,
            image.width,
            image.height,
        );
        Some(CoverPixels { pixels, tint })
    }
}

impl std::fmt::Debug for CoverPixels {
    /// The size, not megabytes of pixels.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "CoverPixels({}x{})",
            self.pixels.width(),
            self.pixels.height()
        )
    }
}

impl PartialEq for CoverPixels {
    fn eq(&self, other: &Self) -> bool {
        self.tint == other.tint
            && self.pixels.width() == other.pixels.width()
            && self.pixels.height() == other.pixels.height()
            && self.pixels.as_bytes() == other.pixels.as_bytes()
    }
}

/// One song, as the now-playing view shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// From the tags; `None` when they do not say (the view shows the file name).
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Whom the Music page lists the song under: the album artist, else the artist.
    pub group: Option<String>,
    /// A podcast, an audiobook: it resumes where it stopped.
    pub spoken: bool,
    /// The length in seconds, from the scan or the tags, when they know it.
    pub duration: Option<f64>,
    /// The picture to show: the song's own cover (from the cache) or its folder's. The system's
    /// media controls take it by its path.
    pub cover: Option<PathBuf>,
    /// That picture decoded, for the view; `None` when there is none or it cannot be read
    /// (then the view draws the generated picture).
    pub cover_pixels: Option<CoverPixels>,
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

    /// No lyrics were found in the file or beside it, and it is a song LRCLIB can be asked
    /// about: one with a title and an artist, not a podcast or an audiobook. The setting is the
    /// caller's (see `music::online::query_for`).
    pub fn wants_online_lyrics(&self) -> bool {
        self.lyrics.is_none() && !self.spoken && self.title.is_some() && self.artist.is_some()
    }

    /// What LRCLIB is asked about this song: its title, artist, album and length, nothing else.
    pub fn lyrics_query(&self) -> Option<vuna_audio::lrclib::Query> {
        vuna_audio::lrclib::Query::new(
            self.title.as_deref()?,
            self.artist.as_deref()?,
            self.album.as_deref(),
            self.duration,
        )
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
    let (title, artist, group, album, genre, year, spoken, lyrics_text, duration) = match scanned {
        Some(row) => {
            let m = row.meta;
            (
                m.title,
                m.artist.clone().or(m.album_artist.clone()),
                m.album_artist.or(m.artist),
                m.album,
                m.genre,
                m.year,
                m.spoken,
                m.embedded_lyrics,
                m.duration,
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
                tags.artist.clone().or(tags.album_artist.clone()),
                tags.album_artist.or(tags.artist),
                tags.album,
                tags.genre,
                tags.year,
                spoken,
                tags.lyrics,
                tags.duration,
            )
        }
    };
    let cover = match media {
        Some(media) => super::covers::cover_for(media, path),
        None => path.parent().and_then(vuna_audio::cover::find_folder_cover),
    };
    let cover_pixels = cover.as_deref().and_then(CoverPixels::decode);
    let clean = |s: Option<String>| s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let (title, artist, album, group) = (clean(title), clean(artist), clean(album), clean(group));
    let stem = crate::folder::stem_title(path);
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
        group,
        spoken,
        duration: duration.filter(|d| d.is_finite() && *d > 0.0),
        cover,
        cover_pixels,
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

    /// The folder's cover is decoded on the worker, shrunk for the view, with its light.
    #[test]
    fn a_cover_is_decoded_and_shrunk_off_the_ui_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let song = tmp.path().join("song.mp3");
        std::fs::write(&song, b"not audio").unwrap();
        let (w, h) = (2000u32, 1500u32);
        let mut px = image::RgbaImage::new(w, h);
        for p in px.pixels_mut() {
            *p = image::Rgba([200, 20, 20, 255]);
        }
        px.save(tmp.path().join("cover.png")).unwrap();
        let track = gather(None, None, &song);
        assert_eq!(track.cover, Some(tmp.path().join("cover.png")));
        let cover = track.cover_pixels.expect("decoded");
        assert_eq!(cover.pixels.width(), COVER_MAX);
        assert_eq!(cover.pixels.height(), COVER_MAX * h / w);
        let (r, g, b) = cover.tint;
        assert!(r > g + 40 && r > b + 40, "{:?}", cover.tint);
        assert!(format!("{cover:?}").len() < 40);
        // A cover that is not a picture: none, and the view draws its own.
        std::fs::write(tmp.path().join("cover.png"), b"junk").unwrap();
        assert_eq!(gather(None, None, &song).cover_pixels, None);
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
