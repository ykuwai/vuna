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
    let cues = tidy(cues);
    match format {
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
    }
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

/// The length of a markup tag (`<font color="red">`, `</font>`) at the start of `s`: a `<`, an
/// optional `/`, a letter, and the rest up to the `>` on the same line.
fn tag_len(s: &str) -> Option<usize> {
    let body = s.strip_prefix('<')?;
    let name = body.strip_prefix('/').unwrap_or(body);
    if !name.chars().next()?.is_ascii_alphabetic() {
        return None;
    }
    let end = s.find('>')?;
    (!s[..end].contains('\n')).then_some(end + 1)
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
    let out = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The cues of a SubRip or WebVTT text: blocks of a time line (`00:00:01,000 --> 00:00:02,500`,
/// a `.` instead of the `,`, hours left out, WebVTT's cue settings after it) and the lines after
/// it up to a blank one. A number or a cue name before the time line, WebVTT's header, `NOTE` and
/// `STYLE` blocks are skipped.
pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut cues = Vec::new();
    for block in text.replace('\r', "\n").split("\n\n") {
        let mut lines = block.lines().skip_while(|l| l.trim().is_empty());
        let mut times = None;
        for line in lines.by_ref() {
            if let Some(t) = time_line(line) {
                times = Some(t);
                break;
            }
        }
        let Some((start, end)) = times else {
            continue;
        };
        let body: Vec<&str> = lines.collect();
        cues.push(Cue {
            start,
            end,
            text: body.join("\n"),
        });
    }
    cues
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
    /// A stream of the video, by its index among all the streams of the file (mpv's
    /// `ff-index`), with its codec when known.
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

/// The cues of `track`. SubRip and WebVTT files are read here; anything else is converted by
/// `ffmpeg` (the path of the program).
pub fn read_track(
    track: &Track<'_>,
    ffmpeg: Option<&Path>,
    cancel: &CancelFlag,
) -> Result<Vec<Cue>, ReadError> {
    let cues = match track {
        Track::File(path) if matches!(Format::of_path(path), Some(Format::Srt | Format::Vtt)) => {
            let bytes = std::fs::read(path)?;
            parse(&String::from_utf8_lossy(&bytes))
        }
        Track::File(path) => {
            let ffmpeg = ffmpeg.ok_or(ExportError::ToolMissing)?;
            let args = to_srt_args(path, None);
            parse(&run_capture(ffmpeg, &args, cancel)?)
        }
        Track::Stream {
            video,
            index,
            codec,
        } => {
            if codec.is_some_and(is_picture_codec) {
                return Err(ReadError::Picture);
            }
            let ffmpeg = ffmpeg.ok_or(ExportError::ToolMissing)?;
            let args = to_srt_args(video, Some(*index));
            parse(&run_capture(ffmpeg, &args, cancel)?)
        }
    };
    if tidy(&cues).is_empty() {
        return Err(ReadError::Empty);
    }
    Ok(cues)
}

/// ffmpeg's arguments to write the subtitles of `input` (its stream `index`, else its first
/// subtitle stream) as SubRip to its standard output.
fn to_srt_args(input: &Path, index: Option<i64>) -> Vec<OsString> {
    let map = match index {
        Some(i) => format!("0:{i}"),
        None => "0:s:0".to_owned(),
    };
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
