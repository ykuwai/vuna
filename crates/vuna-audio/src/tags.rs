//! What the tags of an audio file say, read with `lofty` (ID3v1 and v2, MP4 atoms, Vorbis
//! comments, APE, RIFF INFO and AIFF text chunks).
//!
//! A file can carry several tags (an MP3 with ID3v2 and ID3v1, say). Every field is taken from
//! the format's main tag first and from the others when it says nothing there.
//!
//! Lyrics come as one text: ID3 `USLT`, MP4 `©lyr`, Vorbis `LYRICS` or `UNSYNCEDLYRICS`, APE
//! `Lyrics`. An MP3 can also hold them in a synced `SYLT` frame (in milliseconds), whose lines
//! are turned into LRC text and preferred over lyrics without times, or in a `TXXX` frame named
//! `USLT` or `LYRICS` (what ffmpeg writes for `-metadata lyrics=`). A reader only ever deals
//! with LRC or plain text (see [`crate::lrc::parse`]).

use crate::{Error, Result, lrc};
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::id3::v2::{FrameId, SynchronizedTextFrame, TimestampFormat};
use lofty::picture::PictureType;
use lofty::prelude::{Accessor, ItemKey};
use lofty::probe::Probe;
use lofty::tag::Tag;
use std::borrow::Cow;
use std::path::Path;

/// A picture stored in the file.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    /// The encoded image, as stored (JPEG or PNG nearly always).
    pub data: Vec<u8>,
    /// `image/jpeg`, `image/png`, ...: from the bytes when they say, else from the tag.
    pub mime: String,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("mime", &self.mime)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// What the tags of one file say. Blank texts are `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<u32>,
    pub track_total: Option<u32>,
    pub disc_no: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    /// Seconds, from the stream headers.
    pub duration: Option<f64>,
    /// Plain text or LRC, as stored.
    pub lyrics: Option<String>,
    /// The front cover, else the first picture.
    pub cover: Option<Picture>,
}

/// Reads the tags of the audio file at `path`. The format is found from the content, not the
/// name. Blocking I/O: never call it on the UI thread.
pub fn read(path: &Path) -> Result<AudioTags> {
    let probe = Probe::open(path)
        .map_err(|e| Error::Tags(e.to_string()))?
        .options(options())
        .guess_file_type()?;
    // An MP3 is read as one, so the ID3v2 frames the generic tag leaves out (`SYLT`, `TXXX`)
    // come from the same parse.
    let (file, (synced, user)) = if probe.file_type() == Some(FileType::Mpeg) {
        let mut reader = probe.into_inner();
        let mpeg = lofty::mpeg::MpegFile::read_from(&mut reader, options())
            .map_err(|e| Error::Tags(e.to_string()))?;
        let lyrics = mpeg.id3v2().map(id3_lyrics).unwrap_or_default();
        (TaggedFile::from(mpeg), lyrics)
    } else {
        let file = probe.read().map_err(|e| Error::Tags(e.to_string()))?;
        (file, (None, None))
    };
    let mut tags: Vec<&Tag> = Vec::new();
    if let Some(t) = file.primary_tag() {
        tags.push(t);
    }
    for t in file.tags() {
        if !tags.iter().any(|seen| std::ptr::eq(*seen, t)) {
            tags.push(t);
        }
    }
    let text = |get: &dyn Fn(&Tag) -> Option<Cow<'_, str>>| {
        tags.iter().find_map(|t| clean(get(t).as_deref()))
    };
    let number = |get: &dyn Fn(&Tag) -> Option<u32>| tags.iter().find_map(|t| get(t));
    let duration = file.properties().duration().as_secs_f64();
    let mut out = AudioTags {
        title: text(&|t| t.title()),
        artist: text(&|t| t.artist()),
        album: text(&|t| t.album()),
        album_artist: text(&|t| t.get_string(&ItemKey::AlbumArtist).map(Cow::Borrowed)),
        track_no: number(&|t| t.track()).filter(|n| *n > 0),
        track_total: number(&|t| t.track_total()).filter(|n| *n > 0),
        disc_no: number(&|t| t.disk()).filter(|n| *n > 0),
        disc_total: number(&|t| t.disk_total()).filter(|n| *n > 0),
        year: number(&|t| t.year()).and_then(|y| i32::try_from(y).ok()),
        genre: text(&|t| t.genre()),
        duration: (duration > 0.0).then_some(duration),
        lyrics: tags.iter().find_map(|t| lyrics_of(t)),
        cover: cover_of(&tags),
    };
    let timed = |l: &Option<String>| l.as_deref().is_some_and(|l| lrc::parse(l).synced.is_some());
    if !timed(&out.lyrics) {
        out.lyrics = synced.or(out.lyrics).or(user);
    }
    Ok(out)
}

/// Relaxed: a file with a damaged frame still gives what can be read of it.
fn options() -> ParseOptions {
    ParseOptions::new().parsing_mode(ParsingMode::Relaxed)
}

/// A trimmed text, or `None` for a blank one.
fn clean(s: Option<&str>) -> Option<String> {
    let s = s?.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!s.is_empty()).then(|| s.to_owned())
}

fn lyrics_of(tag: &Tag) -> Option<String> {
    let keys = [
        ItemKey::Lyrics,
        ItemKey::Unknown("UNSYNCEDLYRICS".into()),
        ItemKey::Unknown("UNSYNCED LYRICS".into()),
    ];
    keys.iter().find_map(|k| {
        let text = tag.get_string(k)?;
        (!text.trim().is_empty()).then(|| text.replace("\r\n", "\n").replace('\r', "\n"))
    })
}

fn cover_of(tags: &[&Tag]) -> Option<Picture> {
    let pictures = tags.iter().flat_map(|t| t.pictures());
    let front = pictures
        .clone()
        .find(|p| p.pic_type() == PictureType::CoverFront);
    let chosen = front.or_else(|| pictures.clone().next())?;
    let data = chosen.data();
    if data.is_empty() {
        return None;
    }
    let mime = crate::cover::sniff_mime(data)
        .map(str::to_owned)
        .or_else(|| chosen.mime_type().map(|m| m.as_str().to_owned()))
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    Some(Picture {
        data: data.to_vec(),
        mime,
    })
}

/// The lyrics of an MP3 that `lofty` keeps out of its generic tag: the `SYLT` lines in
/// milliseconds as LRC text, and the text of a `TXXX` frame named `USLT`, `LYRICS` or
/// `UNSYNCEDLYRICS`.
fn id3_lyrics(id3: &lofty::id3::v2::Id3v2Tag) -> (Option<String>, Option<String>) {
    let user = ["USLT", "LYRICS", "UNSYNCEDLYRICS"]
        .into_iter()
        .find_map(|d| clean(id3.get_user_text(d)));
    (synced_id3_lyrics(id3), user)
}

fn synced_id3_lyrics(id3: &lofty::id3::v2::Id3v2Tag) -> Option<String> {
    let sylt = FrameId::Valid(Cow::Borrowed("SYLT"));
    id3.into_iter()
        .filter(|frame| *frame.id() == sylt)
        .find_map(|frame| {
            let lofty::id3::v2::Frame::Binary(binary) = frame else {
                return None;
            };
            let parsed = SynchronizedTextFrame::parse(&binary.data, frame.flags()).ok()?;
            if parsed.timestamp_format != TimestampFormat::MS || parsed.content.is_empty() {
                return None;
            }
            let lines: Vec<(f64, String)> = parsed
                .content
                .into_iter()
                .map(|(ms, text)| (f64::from(ms) / 1000.0, text.trim().to_owned()))
                .collect();
            Some(lrc::to_lrc(&lines))
        })
}
