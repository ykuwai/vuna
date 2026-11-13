//! "Export subtitles": a subtitle track of a video written as SubRip (`.srt`), WebVTT (`.vtt`) or
//! plain text with no times (`.txt`).
//!
//! The track is read as cues first: a SubRip or WebVTT file directly ([`parse`]), anything else
//! ffmpeg reads (ASS, a text track inside the video) converted to SubRip by ffmpeg
//! ([`read_track`]). Picture subtitles (Blu-ray, DVD) have no text and are refused.
//!
//! The writers clean what they are given: Windows line ends, blank lines inside a cue (which
//! would end it early in both formats), empty cues, an end before the start. WebVTT escapes `&`,
//! `<` and `>` (so `-->` in a line cannot be read as a time) and keeps the `<i>`, `<b>` and `<u>`
//! that SubRip files carry; plain text drops every tag.

use crate::segment::Cue;
use std::ffi::OsString;
use std::fmt::Write;
use std::path::Path;
use vuna_videoedit::backend::{CancelFlag, ExportError};
use vuna_videoedit::ffmpeg::run_capture;

/// What the subtitles are written as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Srt,
    Vtt,
    Text,
}

impl Format {
    pub const ALL: [Format; 3] = [Format::Srt, Format::Vtt, Format::Text];

    /// The extension of its files, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Srt => "srt",
            Format::Vtt => "vtt",
            Format::Text => "txt",
        }
    }

    /// The format of a name (`srt`, `vtt`, `webvtt`, `txt`, `text`), any case.
    pub fn parse(name: &str) -> Option<Format> {
        match name
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "srt" | "subrip" => Some(Format::Srt),
            "vtt" | "webvtt" => Some(Format::Vtt),
            "txt" | "text" | "plain" => Some(Format::Text),
            _ => None,
        }
    }

    /// The format a file's extension names, if any.
    pub fn of_path(path: &Path) -> Option<Format> {
        path.extension()
            .and_then(|e| e.to_str())
            .and_then(Format::parse)
    }
}

/// `cues` written as `format`.
pub fn write(cues: &[Cue], format: Format) -> String {
    write_counted(cues, format).0
}

/// [`write`], with the number of cues the file holds (empty ones are left out).
pub fn write_counted(cues: &[Cue], format: Format) -> (String, usize) {
    let cues = tidy(cues);
    let count = match format {
        Format::Text => cues
            .iter()
            .filter(|c| !plain_text(&c.text).is_empty())
            .count(),
        _ => cues.len(),
    };
    let text = match format {
        Format::Srt => {
            let mut out = String::new();
            for (i, c) in cues.iter().enumerate() {
                let _ = write!(
                    out,
                    "{}\n{} --> {}\n{}\n\n",
                    i + 1,
                    stamp(c.start, ','),
                    stamp(c.end, ','),
                    c.text
                );
            }
            out
        }
        Format::Vtt => {
            let mut out = String::from("WEBVTT\n\n");
            for c in &cues {
                let _ = write!(
                    out,
                    "{} --> {}\n{}\n\n",
                    stamp(c.start, '.'),
                    stamp(c.end, '.'),
                    vtt_text(&c.text)
                );
            }
            out
        }
        Format::Text => {
            let mut out = String::new();
            for c in &cues {
                let plain = plain_text(&c.text);
                if !plain.is_empty() {
                    out.push_str(&plain);
                    out.push('\n');
                }
            }
            out
        }
    };
    (text, count)
}

/// The cues as they are written: text with `\n` line ends, no blank line inside, no space at the
/// ends of a line; empty ones left out; times that are numbers, from 0, the end not before the
/// start.
fn tidy(cues: &[Cue]) -> Vec<Cue> {
    cues.iter()
        .filter_map(|c| {
            let text: Vec<&str> = c
                .text
                .split('\n')
                .map(|l| l.trim_end_matches('\r').trim())
                .filter(|l| !l.is_empty())
                .collect();
            if text.is_empty() {
                return None;
            }
            let start = if c.start.is_finite() {
                c.start.max(0.0)
            } else {
                0.0
            };
            let end = if c.end.is_finite() {
                c.end.max(start)
            } else {
                start
            };
            Some(Cue {
                start,
                end,
                text: text.join("\n"),
            })
        })
        .collect()
}

/// `HH:MM:SS,mmm` (SubRip) or `HH:MM:SS.mmm` (WebVTT), rounded to the millisecond.
fn stamp(secs: f64, sep: char) -> String {
    let ms = (secs.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02}{sep}{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// The tags WebVTT and SubRip share, kept as they are.
const KEPT_TAGS: [&str; 6] = ["<i>", "</i>", "<b>", "</b>", "<u>", "</u>"];

/// A line of a cue as WebVTT text: `&`, `<` and `>` escaped, except in the tags both formats
/// know; other tags (`<font color=...>`) dropped.
fn vtt_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(tag) = KEPT_TAGS.iter().find(|t| {
                rest.get(..t.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(t))
            }) {
                out.push_str(tag);
                rest = &rest[tag.len()..];
                continue;
            }
            if let Some(len) = tag_len(rest) {
                rest = &rest[len..];
                continue;
            }
        }
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The markup tags of SubRip and WebVTT cues, by name.
const TAG_NAMES: [&str; 10] = ["i", "b", "u", "s", "font", "v", "c", "lang", "ruby", "rt"];

/// The length of a markup tag at the start of `s`: one of [`TAG_NAMES`] (`<font color="red">`,
/// `</font>`, `<v Joe>`, `<c.yellow>`) or a WebVTT time (`<00:00:01.500>`), up to its `>` on the
/// same line. Other text between `<` and `>` (`x<y and z>w`) is text.
fn tag_len(s: &str) -> Option<usize> {
    let body = s.strip_prefix('<')?;
    let end = s.find('>')?;
    if s[..end].contains('\n') {
        return None;
    }
    let inner = &s[1..end];
    if inner.contains(':')
        && inner
            .chars()
            .all(|c| c.is_ascii_digit() || c == ':' || c == '.')
    {
        return Some(end + 1);
    }
    let name_part = body.strip_prefix('/').unwrap_or(body);
    let name: String = name_part
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    let after = name_part[name.len()..].chars().next();
    let known = TAG_NAMES.iter().any(|t| t.eq_ignore_ascii_case(&name));
    (known && matches!(after, Some('>' | ' ' | '.' | '\t'))).then_some(end + 1)
}

/// A cue's text as WebVTT wrote it, made plain SubRip-style text: the tags the two formats share
/// kept (`<i>`), the others (voices, classes, times) taken out, and the entities read back.
fn from_vtt(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(len) = tag_len(rest)
        {
            if let Some(tag) = KEPT_TAGS
                .iter()
                .find(|t| rest[..len].eq_ignore_ascii_case(t))
            {
                out.push_str(tag);
            }
            rest = &rest[len..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    unescape(&out)
}

/// The entities of WebVTT (and of some SubRip files) read back.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&lrm;", "\u{200e}")
        .replace("&rlm;", "\u{200f}")
        .replace("&amp;", "&")
}

/// A cue's text with its tags (`<i>`, `<font ...>`) and ASS overrides (`{\an8}`) taken out and
/// the common entities read back.
fn plain_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(len) = tag_len(rest)
        {
            rest = &rest[len..];
            continue;
        }
        if c == '{'
            && rest.starts_with("{\\")
            && let Some(end) = rest.find('}')
        {
            rest = &rest[end + 1..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    let out = unescape(&out).replace('\u{a0}', " ");
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The cues of a SubRip or WebVTT text: blocks of a time line (`00:00:01,000 --> 00:00:02,500`,
/// a `.` instead of the `,`, hours left out, WebVTT's cue settings after it) and the lines after
/// it up to a blank one. A number or a cue name before the time line, WebVTT's header, `NOTE` and
/// `STYLE` blocks are skipped. A line of spaces ends a cue as an empty one does. WebVTT text is
/// read as SubRip text ([`from_vtt`]): its entities read back, its voices and inner times taken
/// out.
pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.trim_start_matches('\u{feff}');
    let vtt = text.trim_start().starts_with("WEBVTT");
    let mut cues = Vec::new();
    let mut current: Option<(f64, f64, Vec<&str>)> = None;
    let done = |c: Option<(f64, f64, Vec<&str>)>, cues: &mut Vec<Cue>| {
        if let Some((start, end, body)) = c {
            let text = body.join("\n");
            cues.push(Cue {
                start,
                end,
                text: if vtt { from_vtt(&text) } else { text },
            });
        }
    };
    for line in text.lines().flat_map(|l| l.split('\r')) {
        if line.trim().is_empty() {
            done(current.take(), &mut cues);
        } else if let Some((start, end)) = time_line(line) {
            done(current.take(), &mut cues);
            current = Some((start, end, Vec::new()));
        } else if let Some((_, _, body)) = current.as_mut() {
            body.push(line);
        }
    }
    done(current.take(), &mut cues);
    cues
}

/// The text of a subtitle file: UTF-8 or UTF-16 with its byte order mark, UTF-8, else Shift_JIS
/// (Japanese subtitles often are), else Windows-1252.
pub fn decode(bytes: &[u8]) -> String {
    if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom..])
            .0
            .into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    if let Some(text) =
        encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(bytes)
    {
        return text.into_owned();
    }
    encoding_rs::WINDOWS_1252
        .decode_without_bom_handling(bytes)
        .0
        .into_owned()
}

/// Why a place to export to is refused.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum DestError {
    #[error("the place must be a full path")]
    NotAbsolute,
    #[error("the file must end in .srt, .vtt or .txt")]
    NotSubtitles,
    #[error("that is the video, or the subtitles being exported, itself")]
    Protected,
}

/// Checks `dest`, a place to write subtitles to: a full path, a subtitle file's name, and when a
/// file is there, not one of `protected` (the video, the subtitle file read) under another name
/// (another case, `..`, a link). Returns the format its name says.
pub fn check_dest(dest: &Path, protected: &[&Path]) -> Result<Format, DestError> {
    if !dest.is_absolute() {
        return Err(DestError::NotAbsolute);
    }
    let format = Format::of_path(dest).ok_or(DestError::NotSubtitles)?;
    if dest.exists() && protected.iter().any(|p| same_file(dest, p)) {
        return Err(DestError::Protected);
    }
    Ok(format)
}

/// `dest` with `format`'s extension added when its name ends otherwise (`clip` and `clip.mp4`
/// become `clip.srt` and `clip.mp4.srt`).
pub fn with_extension(dest: &Path, format: Format) -> std::path::PathBuf {
    if Format::of_path(dest).is_some() {
        return dest.to_path_buf();
    }
    let mut name = dest.as_os_str().to_owned();
    name.push(".");
    name.push(format.extension());
    name.into()
}

/// The two paths name one file (the same device and inode on Unix).
fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => {
                x.to_string_lossy().to_lowercase() == y.to_string_lossy().to_lowercase()
            }
            _ => false,
        }
    }
}

/// `00:00:01,000 --> 00:00:02,500` (and what may follow it) as seconds.
fn time_line(line: &str) -> Option<(f64, f64)> {
    let (a, b) = line.split_once("-->")?;
    let start = time(a.trim())?;
    let end = time(b.split_whitespace().next()?)?;
    Some((start, end))
}

/// `01:02:03,456`, `01:02:03.456` or `02:03.456` as seconds.
fn time(s: &str) -> Option<f64> {
    let s = s.replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, sec] => (h.parse::<f64>().ok()?, m.parse::<f64>().ok()?, *sec),
        [m, sec] => (0.0, m.parse::<f64>().ok()?, *sec),
        _ => return None,
    };
    let sec: f64 = sec.parse().ok()?;
    let t = h * 3600.0 + m * 60.0 + sec;
    t.is_finite().then_some(t)
}

/// Why a track could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("subtitles drawn as pictures have no text to export")]
    Picture,
    #[error("the subtitles have no text")]
    Empty,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Ffmpeg(#[from] ExportError),
}

/// Where a track is.
#[derive(Clone, Debug, PartialEq)]
pub enum Track<'a> {
    /// A file of its own (`movie.ja.srt`, `movie.ass`).
    File(&'a Path),
    /// A subtitle stream of the video, by its place among the video's subtitle streams
    /// (ffmpeg's `-map 0:s:<index>`), with its codec when known.
    Stream {
        video: &'a Path,
        index: i64,
        codec: Option<&'a str>,
    },
}

/// The subtitle codecs that are pictures, as ffmpeg and mpv name them.
pub fn is_picture_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "hdmv_pgs_subtitle"
            | "pgssub"
            | "dvd_subtitle"
            | "dvdsub"
            | "dvb_subtitle"
            | "dvbsub"
            | "xsub"
            | "hdmv_text_subtitle"
    )
}

/// A subtitle file whose subtitles are pictures (`.sup`, VobSub's `.idx` and its `.sub`).
pub fn is_picture_file(path: &Path) -> bool {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("sup" | "idx") => true,
        Some("sub") => path.with_extension("idx").exists(),
        _ => false,
    }
}

/// The cues of `track`. SubRip and WebVTT files are read here; anything else is converted by
/// `ffmpeg` (the path of the program).
pub fn read_track(
    track: &Track<'_>,
    ffmpeg: Option<&Path>,
    cancel: &CancelFlag,
) -> Result<Vec<Cue>, ReadError> {
    // ffmpeg cannot write picture subtitles as text.
    let run = |args: &[OsString]| -> Result<String, ReadError> {
        let ffmpeg = ffmpeg.ok_or(ExportError::ToolMissing)?;
        run_capture(ffmpeg, args, cancel).map_err(|e| match e {
            ExportError::Ffmpeg { ref log, .. } if log.contains("bitmap") => ReadError::Picture,
            other => ReadError::Ffmpeg(other),
        })
    };
    let cues = match track {
        Track::File(path) if is_picture_file(path) => return Err(ReadError::Picture),
        Track::File(path) if matches!(Format::of_path(path), Some(Format::Srt | Format::Vtt)) => {
            parse(&decode(&std::fs::read(path)?))
        }
        Track::File(path) => parse(&run(&to_srt_args(path, None))?),
        Track::Stream {
            video,
            index,
            codec,
        } => {
            if codec.is_some_and(is_picture_codec) {
                return Err(ReadError::Picture);
            }
            parse(&run(&to_srt_args(video, Some(*index)))?)
        }
    };
    if tidy(&cues).is_empty() {
        return Err(ReadError::Empty);
    }
    Ok(cues)
}

/// ffmpeg's arguments to write the subtitles of `input` (its subtitle stream `index`, else its
/// first) as SubRip to its standard output.
fn to_srt_args(input: &Path, index: Option<i64>) -> Vec<OsString> {
    let map = format!("0:s:{}", index.unwrap_or(0));
    let mut args: Vec<OsString> = ["-nostdin", "-v", "error", "-i"]
        .iter()
        .map(OsString::from)
        .collect();
    args.push(input.as_os_str().to_owned());
    for a in ["-map", map.as_str(), "-c:s", "srt", "-f", "srt", "-"] {
        args.push(a.into());
    }
    args
}

/// The name an export of `video`'s subtitles gets by default: the video's name with the
/// format's extension (`movie.srt`).
pub fn default_name(video: &Path, format: Format) -> String {
    let stem = video
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "subtitles".into());
    format!("{stem}.{}", format.extension())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start: f64, end: f64, text: &str) -> Cue {
        Cue {
            start,
            end,
            text: text.into(),
        }
    }

    #[test]
    fn srt_numbers_and_times_the_cues() {
        let s = write(
            &[
                cue(0.5, 2.0, "こんにちは。"),
                cue(3661.2345, 3662.0, "one\ntwo"),
            ],
            Format::Srt,
        );
        assert_eq!(
            s,
            "1\n00:00:00,500 --> 00:00:02,000\nこんにちは。\n\n\
             2\n01:01:01,235 --> 01:01:02,000\none\ntwo\n\n"
        );
    }

    #[test]
    fn vtt_has_its_header_and_a_dot_before_the_milliseconds() {
        let s = write(&[cue(1.0, 2.5, "Hi")], Format::Vtt);
        assert_eq!(s, "WEBVTT\n\n00:00:01.000 --> 00:00:02.500\nHi\n\n");
    }

    #[test]
    fn times_carry_over_and_are_held_in_range() {
        assert_eq!(stamp(3599.9996, ','), "01:00:00,000");
        assert_eq!(stamp(59.9996, '.'), "00:01:00.000");
        assert_eq!(stamp(-3.0, ','), "00:00:00,000");
        assert_eq!(stamp(360_000.0, ','), "100:00:00,000");
        // An end before the start becomes the start; a time that is not a number, zero.
        let s = write(&[cue(5.0, 4.0, "x"), cue(f64::NAN, 1.0, "y")], Format::Srt);
        assert!(s.contains("00:00:05,000 --> 00:00:05,000"), "{s}");
        assert!(s.contains("00:00:00,000 --> 00:00:01,000"), "{s}");
    }

    #[test]
    fn a_blank_line_inside_a_cue_cannot_end_it() {
        let cues = [
            cue(1.0, 2.0, "first\r\n\n  \nsecond  "),
            cue(3.0, 4.0, " \n "),
        ];
        let srt = write(&cues, Format::Srt);
        assert_eq!(srt, "1\n00:00:01,000 --> 00:00:02,000\nfirst\nsecond\n\n");
        let vtt = write(&cues, Format::Vtt);
        assert_eq!(
            vtt,
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nfirst\nsecond\n\n"
        );
        // Read back, it is still one cue of two lines.
        assert_eq!(parse(&srt), vec![cue(1.0, 2.0, "first\nsecond")]);
        assert_eq!(parse(&vtt), vec![cue(1.0, 2.0, "first\nsecond")]);
    }

    #[test]
    fn vtt_escapes_what_would_be_markup_and_keeps_the_styles_both_know() {
        let s = write(
            &[cue(
                0.0,
                1.0,
                "Tom & Jerry --> <i>run</i>\n<font color=\"red\">a < b</font>",
            )],
            Format::Vtt,
        );
        assert_eq!(
            s,
            "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\n\
             Tom &amp; Jerry --&gt; <i>run</i>\na &lt; b\n\n"
        );
        // The escaped arrow is not taken for a time line.
        assert_eq!(parse(&s).len(), 1);
    }

    #[test]
    fn plain_text_has_no_times_and_no_tags() {
        let s = write(
            &[
                cue(0.0, 1.0, "<i>Hello</i>,\n{\\an8}world"),
                cue(1.0, 2.0, "<font color=\"#fff\">Tom &amp; Jerry</font>"),
                cue(2.0, 3.0, "<b></b>"),
                cue(3.0, 4.0, "2 < 3"),
            ],
            Format::Text,
        );
        assert_eq!(s, "Hello,\nworld\nTom & Jerry\n2 < 3\n");
    }

    #[test]
    fn webvtt_text_is_read_back_as_plain_text() {
        let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n\
                   <v Joe>Tom &amp; <c.yellow>Jerry</c></v> <00:00:01.500><i>run</i> &lt;3\n";
        let cues = parse(vtt);
        assert_eq!(cues, vec![cue(1.0, 2.0, "Tom & Jerry <i>run</i> <3")]);
        // Written again as WebVTT, it is escaped once; as SubRip, not at all.
        assert_eq!(
            write(&cues, Format::Vtt),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nTom &amp; Jerry <i>run</i> &lt;3\n\n"
        );
        assert_eq!(
            write(&cues, Format::Srt),
            "1\n00:00:01,000 --> 00:00:02,000\nTom & Jerry <i>run</i> <3\n\n"
        );
    }

    #[test]
    fn a_line_of_spaces_ends_a_cue_and_text_in_angle_brackets_stays() {
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nA\n   \n2\n00:00:03,000 --> 00:00:04,000\nx<y and z>w\n";
        let cues = parse(srt);
        assert_eq!(cues, vec![cue(1.0, 2.0, "A"), cue(3.0, 4.0, "x<y and z>w")]);
        assert_eq!(write(&cues, Format::Text), "A\nx<y and z>w\n");
        assert_eq!(write_counted(&cues, Format::Srt).1, 2);
    }

    #[test]
    fn files_in_other_encodings_are_read() {
        let (sjis, _, _) =
            encoding_rs::SHIFT_JIS.encode("1\r\n00:00:01,000 --> 00:00:02,000\r\nこんにちは\r\n");
        assert_eq!(parse(&decode(&sjis)), vec![cue(1.0, 2.0, "こんにちは")]);
        let mut utf16: Vec<u8> = vec![0xff, 0xfe];
        for u in "1\n00:00:01,000 --> 00:00:02,000\n字幕\n".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(parse(&decode(&utf16)), vec![cue(1.0, 2.0, "字幕")]);
        let mut bom8 = vec![0xef, 0xbb, 0xbf];
        bom8.extend_from_slice("x".as_bytes());
        assert_eq!(decode(&bom8), "x");
    }

    #[test]
    fn the_place_to_export_to_is_checked() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("Movie.mkv");
        std::fs::write(&video, "video").unwrap();
        let subs = dir.path().join("movie.ja.srt");
        std::fs::write(&subs, "subs").unwrap();
        let protected = [video.as_path(), subs.as_path()];
        assert_eq!(
            check_dest(Path::new("out.srt"), &protected),
            Err(DestError::NotAbsolute)
        );
        assert_eq!(check_dest(&video, &protected), Err(DestError::NotSubtitles));
        assert_eq!(
            check_dest(&dir.path().join(".zshrc"), &protected),
            Err(DestError::NotSubtitles)
        );
        assert_eq!(check_dest(&subs, &protected), Err(DestError::Protected));
        // The same file by another way there.
        let dotted = dir.path().join("x").join("..").join("movie.ja.srt");
        std::fs::create_dir(dir.path().join("x")).unwrap();
        assert_eq!(check_dest(&dotted, &protected), Err(DestError::Protected));
        #[cfg(unix)]
        {
            let link = dir.path().join("link.srt");
            std::os::unix::fs::symlink(&subs, &link).unwrap();
            assert_eq!(check_dest(&link, &protected), Err(DestError::Protected));
            let hard = dir.path().join("hard.vtt");
            std::fs::hard_link(&subs, &hard).unwrap();
            assert_eq!(check_dest(&hard, &protected), Err(DestError::Protected));
        }
        assert_eq!(
            check_dest(&dir.path().join("new.vtt"), &protected),
            Ok(Format::Vtt)
        );
        assert_eq!(
            with_extension(&dir.path().join("clip.mp4"), Format::Srt),
            dir.path().join("clip.mp4.srt")
        );
        assert_eq!(
            with_extension(&dir.path().join("clip.txt"), Format::Srt),
            dir.path().join("clip.txt")
        );
    }

    #[test]
    fn picture_subtitle_files_are_told() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("a.sub");
        std::fs::write(&sub, "x").unwrap();
        assert!(!is_picture_file(&sub), "MicroDVD text");
        std::fs::write(dir.path().join("a.idx"), "x").unwrap();
        assert!(is_picture_file(&sub), "VobSub");
        assert!(is_picture_file(Path::new("/x/b.SUP")));
        assert!(matches!(
            read_track(
                &Track::File(Path::new("/x/b.sup")),
                None,
                &CancelFlag::new()
            ),
            Err(ReadError::Picture)
        ));
    }

    #[test]
    fn subrip_and_webvtt_are_read() {
        let srt = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nA\r\nB\r\n\r\n\
                   2\r\n00:01:00,250 --> 00:01:01,000\r\nC\r\n";
        assert_eq!(
            parse(srt),
            vec![cue(1.0, 2.5, "A\nB"), cue(60.25, 61.0, "C")]
        );
        let vtt = "WEBVTT - a title\n\nNOTE made by hand\n\nintro\n\
                   00:01.000 --> 00:02.000 align:start position:10%\nHi\n";
        assert_eq!(parse(vtt), vec![cue(1.0, 2.0, "Hi")]);
    }

    #[test]
    fn formats_are_named_and_files_are_named_after_the_video() {
        assert_eq!(Format::parse("WebVTT"), Some(Format::Vtt));
        assert_eq!(Format::parse(".srt"), Some(Format::Srt));
        assert_eq!(Format::parse("text"), Some(Format::Text));
        assert_eq!(Format::parse("ass"), None);
        assert_eq!(Format::of_path(Path::new("/a/b.VTT")), Some(Format::Vtt));
        assert_eq!(
            default_name(Path::new("/v/My movie.mkv"), Format::Vtt),
            "My movie.vtt"
        );
        assert!(is_picture_codec("hdmv_pgs_subtitle"));
        assert!(!is_picture_codec("subrip"));
    }

    #[test]
    fn a_subrip_file_is_read_without_ffmpeg_and_an_empty_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.srt");
        std::fs::write(&file, "1\n00:00:01,000 --> 00:00:02,000\nHi\n").unwrap();
        let cues = read_track(&Track::File(&file), None, &CancelFlag::new()).unwrap();
        assert_eq!(cues, vec![cue(1.0, 2.0, "Hi")]);
        std::fs::write(&file, "WEBVTT\n").unwrap();
        assert!(matches!(
            read_track(&Track::File(&file), None, &CancelFlag::new()),
            Err(ReadError::Empty)
        ));
        let pgs = Track::Stream {
            video: &file,
            index: 2,
            codec: Some("hdmv_pgs_subtitle"),
        };
        assert!(matches!(
            read_track(&pgs, None, &CancelFlag::new()),
            Err(ReadError::Picture)
        ));
    }
}
