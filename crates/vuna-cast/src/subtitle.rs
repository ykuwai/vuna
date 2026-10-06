//! The external subtitle that goes with a video: found by name, turned into WebVTT.
//!
//! The Default Media Receiver shows WebVTT (and TTML) only, so a `.srt` is converted when the
//! send starts. Anything else (`.ass` and the like) is not offered.

use std::fs;
use std::path::{Path, PathBuf};

/// A subtitle file is read whole; anything larger is not a subtitle.
const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// The WebVTT bytes of a subtitle and what to call it.
#[derive(Clone, Debug, PartialEq)]
pub struct Subtitle {
    pub vtt: Vec<u8>,
    /// BCP 47 from a `name.ja.srt` style name, else `und`.
    pub language: String,
}

/// The subtitle next to `video`: the same name with `.vtt` or `.srt` (then `.<lang>.vtt` or
/// `.<lang>.srt` where `<lang>` is two or three letters, the first one by sorted name).
pub fn find_sidecar(video: &Path) -> Option<PathBuf> {
    let dir = video.parent()?;
    let stem = video.file_stem()?.to_string_lossy().into_owned();
    for ext in ["vtt", "srt"] {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    let mut hits: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                return false;
            };
            lang_of(&name, &stem).is_some() && p.is_file()
        })
        .collect();
    hits.sort();
    hits.into_iter().next()
}

/// `stem.ja.srt` gives `ja`.
fn lang_of(name: &str, stem: &str) -> Option<String> {
    let rest = name.strip_prefix(stem)?.strip_prefix('.')?;
    let (lang, ext) = rest.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    let ok_lang = (2..=3).contains(&lang.len()) && lang.chars().all(|c| c.is_ascii_alphabetic());
    (ok_lang && (ext == "vtt" || ext == "srt")).then(|| lang.to_ascii_lowercase())
}

/// Reads `path` (`.vtt` or `.srt`) as WebVTT. `None` for another kind of file or one that cannot
/// be read.
pub fn load(path: &Path, video: &Path) -> Option<Subtitle> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if ext != "vtt" && ext != "srt" {
        return None;
    }
    if fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = decode(&bytes);
    let vtt = if ext == "vtt" {
        if text.trim_start().starts_with("WEBVTT") {
            text
        } else {
            format!("WEBVTT\n\n{text}")
        }
    } else {
        srt_to_vtt(&text)
    };
    let stem = video.file_stem()?.to_string_lossy().into_owned();
    let name = path.file_name()?.to_string_lossy().into_owned();
    let language = lang_of(&name, &stem).unwrap_or_else(|| "und".into());
    Some(Subtitle {
        vtt: vtt.into_bytes(),
        language,
    })
}

/// UTF-8 with or without a BOM, UTF-16 with a BOM; anything else is read as UTF-8 with
/// replacement characters (a Shift_JIS file shows wrong, it does not fail).
fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if le {
                    u16::from_le_bytes(*c)
                } else {
                    u16::from_be_bytes(*c)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// SubRip to WebVTT: a `WEBVTT` header, and the comma of every timing line becomes a dot. Cue
/// numbers stay (they are valid cue identifiers). `&`, `<` and `>` in the text are left alone:
/// SubRip's `<i>`, `<b>` and `<u>` are WebVTT tags too.
pub fn srt_to_vtt(srt: &str) -> String {
    let mut out = String::with_capacity(srt.len() + 16);
    out.push_str("WEBVTT\n\n");
    for line in srt.replace("\r\n", "\n").replace('\r', "\n").lines() {
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

impl Subtitle {
    /// The same cues as SubRip, for renderers that read `.srt` (DLNA has no WebVTT).
    pub fn srt(&self) -> Vec<u8> {
        vtt_to_srt(&String::from_utf8_lossy(&self.vtt)).into_bytes()
    }
}

/// WebVTT to SubRip: cues are numbered again, timing lines get commas and hours, cue settings
/// and `NOTE`, `STYLE` and `REGION` blocks are dropped, and markup other than `<i>`, `<b>` and
/// `<u>` is stripped.
pub fn vtt_to_srt(vtt: &str) -> String {
    let text = vtt.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(text.len());
    let mut n = 0;
    for block in text.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(at) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let Some((from, rest)) = lines[at].split_once("-->") else {
            continue;
        };
        let to = rest.split_whitespace().next().unwrap_or("");
        let (Some(from), Some(to)) = (srt_time(from.trim()), srt_time(to)) else {
            continue;
        };
        n += 1;
        out.push_str(&format!("{n}\n{from} --> {to}\n"));
        for l in &lines[at + 1..] {
            out.push_str(&strip_markup(l));
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// `MM:SS.mmm` or `HH:MM:SS.mmm` as `HH:MM:SS,mmm`.
fn srt_time(t: &str) -> Option<String> {
    let t = t.replace('.', ",");
    let colons = t.matches(':').count();
    let t = match colons {
        1 => format!("00:{t}"),
        2 => t,
        _ => return None,
    };
    t.chars()
        .all(|c| c.is_ascii_digit() || c == ':' || c == ',')
        .then_some(t)
}

fn strip_markup(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        match rest[i..].find('>') {
            Some(j) => {
                let tag = &rest[i..=i + j];
                if matches!(tag, "<i>" | "</i>" | "<b>" | "</b>" | "<u>" | "</u>") {
                    out.push_str(tag);
                }
                rest = &rest[i + j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vtt_goes_back_to_srt_with_numbers_commas_and_hours() {
        let vtt = "WEBVTT\n\nNOTE a note\n\n1\n00:00:01.000 --> 00:00:02.500 align:start\nHello, <c.x>world</c>\n<i>Hi</i>\n\nintro\n01:02.000 --> 01:03.000\n日本語\n";
        let srt = vtt_to_srt(vtt);
        assert_eq!(
            srt,
            "1\n00:00:01,000 --> 00:00:02,500\nHello, world\n<i>Hi</i>\n\n2\n00:01:02,000 --> 00:01:03,000\n日本語\n\n"
        );
        assert!(vtt_to_srt("WEBVTT\n").is_empty());
        let s = Subtitle {
            vtt: vtt.as_bytes().to_vec(),
            language: "ja".into(),
        };
        assert!(s.srt().starts_with(b"1\n00:00:01,000"));
    }

    #[test]
    fn converts_timing_commas_only_on_timing_lines() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\nHello, world\r\n\r\n2\r\n00:00:03,000 --> 00:00:04,000\r\n<i>Hi</i>\r\n";
        let vtt = srt_to_vtt(srt);
        assert!(vtt.starts_with("WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.500\nHello, world\n"));
        assert!(vtt.contains("00:00:03.000 --> 00:00:04.000\n<i>Hi</i>"));
        assert!(!vtt.contains('\r'));
    }

    #[test]
    fn decodes_bom_and_utf16() {
        assert_eq!(decode(&[0xEF, 0xBB, 0xBF, b'a']), "a");
        assert_eq!(decode(&[0xFF, 0xFE, b'a', 0]), "a");
        assert_eq!(decode(&[0xFE, 0xFF, 0, b'a']), "a");
        assert_eq!(decode("日本".as_bytes()), "日本");
    }

    #[test]
    fn finds_by_name_and_language() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("clip.mp4");
        fs::write(&video, b"x").unwrap();
        assert_eq!(find_sidecar(&video), None);
        fs::write(dir.path().join("other.srt"), b"x").unwrap();
        assert_eq!(find_sidecar(&video), None);
        let ja = dir.path().join("clip.ja.srt");
        fs::write(&ja, "1\n00:00:01,000 --> 00:00:02,000\nこんにちは\n").unwrap();
        assert_eq!(find_sidecar(&video), Some(ja.clone()));
        let plain = dir.path().join("clip.srt");
        fs::write(&plain, b"1\n00:00:01,000 --> 00:00:02,000\nx\n").unwrap();
        assert_eq!(find_sidecar(&video), Some(plain.clone()));
        let sub = load(&ja, &video).unwrap();
        assert_eq!(sub.language, "ja");
        assert!(String::from_utf8(sub.vtt).unwrap().contains("00:00:01.000"));
        assert_eq!(load(&plain, &video).unwrap().language, "und");
        let ass = dir.path().join("clip.ass");
        fs::write(&ass, b"x").unwrap();
        assert!(load(&ass, &video).is_none());
    }

    #[test]
    fn a_vtt_without_a_header_gets_one() {
        let dir = tempfile::tempdir().unwrap();
        let video = dir.path().join("a.mp4");
        let vtt = dir.path().join("a.vtt");
        fs::write(&vtt, "00:00:01.000 --> 00:00:02.000\nx\n").unwrap();
        let sub = load(&vtt, &video).unwrap();
        assert!(sub.vtt.starts_with(b"WEBVTT\n\n"));
    }
}
