//! Lyrics in the LRC format, and plain lyrics.
//!
//! An LRC line starts with one or more time tags (`[mm:ss.xx]`, `[mm:ss]`, `[mm:ss:xx]`) and
//! the text sung from that moment; several tags on one line repeat the text (a chorus). Tags
//! like `[ar:Artist]` or `[ti:Title]` describe the song and are ignored, except `[offset:ms]`,
//! which moves every line: a positive offset shows the lines that much earlier. Enhanced LRC
//! puts a time before each word (`<mm:ss.xx>`); those are taken out and the line kept.
//!
//! Text with no time tag at all is plain lyrics. The lyrics found next to a song are in a file of
//! the same name with the extension `.lrc` ([`sidecar`]).

use std::path::{Path, PathBuf};

/// The lyrics of a song.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    /// The timed lines, by time (seconds from the start), when the text had time tags. A line
    /// may be empty: a pause in the singing.
    pub synced: Option<Vec<(f64, String)>>,
    /// The words without times, line by line: the text itself for plain lyrics, the lines in
    /// order for synced ones.
    pub plain: Option<String>,
}

impl Lyrics {
    pub fn is_empty(&self) -> bool {
        self.synced.is_none() && self.plain.is_none()
    }
}

/// Reads lyrics text: LRC when any line has a time tag, plain text otherwise.
pub fn parse(text: &str) -> Lyrics {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Windows (`\r\n`) and old Mac (`\r`) line ends are lines too.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut offset = 0.0;
    let mut timed: Vec<(f64, String)> = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(inner) = rest.strip_prefix('[') {
            let Some(end) = inner.find(']') else { break };
            let tag = &inner[..end];
            if let Some(t) = time_of(tag) {
                times.push(t);
            } else if let Some(value) = tag_value(tag, "offset") {
                if let Ok(ms) = value.trim().parse::<f64>()
                    && ms.is_finite()
                {
                    offset = ms / 1000.0;
                }
            } else if !is_id_tag(tag) {
                // Not a tag after all: the text starts with a bracket.
                break;
            }
            rest = inner[end + 1..].trim_start();
        }
        if times.is_empty() {
            continue;
        }
        let words = strip_word_times(rest);
        for t in times {
            timed.push((t, words.clone()));
        }
    }
    if timed.is_empty() {
        let plain = text.trim();
        return Lyrics {
            synced: None,
            plain: (!plain.is_empty()).then(|| plain.to_owned()),
        };
    }
    for line in &mut timed {
        line.0 = (line.0 - offset).max(0.0);
    }
    // Stable: lines of the same time keep their order in the file.
    timed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let plain: Vec<&str> = timed
        .iter()
        .map(|(_, s)| s.as_str())
        .filter(|s| !s.is_empty())
        .collect();
    Lyrics {
        plain: (!plain.is_empty()).then(|| plain.join("\n")),
        synced: Some(timed),
    }
}

/// `mm:ss`, `mm:ss.x` to `mm:ss.xxx`, `mm:ss:xx`, or `h:mm:ss.xx`, in seconds.
fn time_of(tag: &str) -> Option<f64> {
    let parts: Vec<&str> = tag.trim().split(':').collect();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (hours, minutes, seconds, fraction) = match parts.as_slice() {
        [m, s] => {
            let (s, f) = s.split_once('.').map_or((*s, None), |(s, f)| (s, Some(f)));
            (None, *m, s, f)
        }
        // Either `mm:ss:xx` (hundredths after a colon) or `h:mm:ss.xx`.
        [a, b, c] if !c.contains('.') && c.len() <= 3 && b.len() == 2 && a.len() <= 3 => {
            (None, *a, *b, Some(*c))
        }
        [h, m, s] => {
            let (s, f) = s.split_once('.').map_or((*s, None), |(s, f)| (s, Some(f)));
            (Some(*h), *m, s, f)
        }
        _ => return None,
    };
    if !digits(minutes) || !digits(seconds) || hours.is_some_and(|h| !digits(h)) {
        return None;
    }
    let mut t = minutes.parse::<f64>().ok()? * 60.0 + seconds.parse::<f64>().ok()?;
    if let Some(h) = hours {
        t += h.parse::<f64>().ok()? * 3600.0;
    }
    if let Some(f) = fraction {
        if !digits(f) || f.len() > 3 {
            return None;
        }
        t += f.parse::<f64>().ok()? / 10f64.powi(f.len() as i32);
    }
    Some(t)
}

/// The value of an `[name:value]` tag, if this tag is `name` (in any case).
fn tag_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let (key, value) = tag.split_once(':')?;
    key.trim().eq_ignore_ascii_case(name).then_some(value)
}

/// An ID tag (`[ar:...]`, `[ti:...]`, `[length:...]`, ...): a word of letters, a colon.
fn is_id_tag(tag: &str) -> bool {
    tag.split_once(':').is_some_and(|(key, _)| {
        let key = key.trim();
        !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic() || c == '#')
    })
}

/// The text with the enhanced LRC word times (`<mm:ss.xx>`) taken out and the spaces tidied.
fn strip_word_times(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('>') {
            Some(end) if time_of(&after[..end]).is_some() => rest = &after[end + 1..],
            _ => {
                out.push('<');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The index of the line being sung at `position` seconds: the last line that starts at or
/// before it. `None` before the first line.
pub fn line_at(lines: &[(f64, String)], position: f64) -> Option<usize> {
    lines
        .partition_point(|(t, _)| *t <= position)
        .checked_sub(1)
}

/// Timed lines as LRC text, one `[mm:ss.xx]` line each.
pub fn to_lrc(lines: &[(f64, String)]) -> String {
    lines
        .iter()
        .map(|(t, text)| {
            let cs = (t.max(0.0) * 100.0).round() as u64;
            format!(
                "[{:02}:{:02}.{:02}]{text}",
                cs / 6000,
                cs / 100 % 60,
                cs % 100
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `.lrc` file next to `audio` (same name, another extension; `.lrc` or `.LRC`), if there is
/// one.
pub fn sidecar(audio: &Path) -> Option<PathBuf> {
    ["lrc", "LRC", "Lrc"]
        .into_iter()
        .map(|ext| audio.with_extension(ext))
        .find(|p| p.is_file())
}

/// The largest `.lrc` file read: lyrics are a few kilobytes, a bigger file is something else.
pub const MAX_SIDECAR_BYTES: u64 = 1024 * 1024;

/// The lyrics of the `.lrc` file next to `audio`, if there is one with any text and at most
/// [`MAX_SIDECAR_BYTES`]. UTF-8 (with or without a byte order mark) and UTF-16 with a byte order
/// mark are read; anything else is read as UTF-8 with the bad bytes replaced.
pub fn read_sidecar(audio: &Path) -> Option<Lyrics> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(sidecar(audio)?)
        .ok()?
        .take(MAX_SIDECAR_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SIDECAR_BYTES {
        return None;
    }
    let lyrics = parse(&decode(&bytes));
    (!lyrics.is_empty()).then_some(lyrics)
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |le: bool| {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => utf16(true),
        [0xFE, 0xFF, ..] => utf16(false),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(l: &Lyrics) -> Vec<(f64, &str)> {
        l.synced
            .as_ref()
            .unwrap()
            .iter()
            .map(|(t, s)| ((t * 1000.0).round() / 1000.0, s.as_str()))
            .collect()
    }

    #[test]
    fn timed_lines_are_read_and_sorted() {
        let l = parse(
            "[ar:Someone]\n[ti:A Song]\n[length: 03:20]\n\
             [00:12.00]Second\n[00:01.50]First\n[01:02.345]Third\n[00:20]\n",
        );
        assert_eq!(
            lines(&l),
            [
                (1.5, "First"),
                (12.0, "Second"),
                (20.0, ""),
                (62.345, "Third")
            ]
        );
        assert_eq!(l.plain.as_deref(), Some("First\nSecond\nThird"));
    }

    #[test]
    fn several_times_on_a_line_repeat_it() {
        let l = parse("[00:10.00][00:30.00]Chorus\n[00:20.00]Verse");
        assert_eq!(
            lines(&l),
            [(10.0, "Chorus"), (20.0, "Verse"), (30.0, "Chorus")]
        );
    }

    #[test]
    fn the_offset_moves_every_line() {
        // Positive: the lines come earlier. Never before the start.
        let l = parse("[offset:+500]\n[00:00.20]a\n[00:02.00]b");
        assert_eq!(lines(&l), [(0.0, "a"), (1.5, "b")]);
        let l = parse("[00:01.00]a\n[offset:-1000]");
        assert_eq!(lines(&l), [(2.0, "a")]);
        // An offset that is no number is not used.
        for bad in ["nan", "inf", "-inf", "infinity", "NaN"] {
            let l = parse(&format!("[offset:{bad}]\n[00:01.00]a\n[00:02.00]b"));
            assert_eq!(lines(&l), [(1.0, "a"), (2.0, "b")], "{bad}");
        }
    }

    #[test]
    fn every_kind_of_line_end_separates_lines() {
        let l = parse("[00:01.00]a\r\n[00:02.00]b\r[00:03.00]c\n[00:04.00]d");
        assert_eq!(lines(&l), [(1.0, "a"), (2.0, "b"), (3.0, "c"), (4.0, "d")]);
        let l = parse("one\rtwo\r\nthree");
        assert_eq!(l.plain.as_deref(), Some("one\ntwo\nthree"));
    }

    #[test]
    fn word_times_are_taken_out() {
        let l = parse("[00:01.00]<00:01.00>Hel <00:01.40>lo  <00:02.00>world\n[00:03.00]a <b> c");
        assert_eq!(lines(&l), [(1.0, "Hel lo world"), (3.0, "a <b> c")]);
    }

    #[test]
    fn other_time_spellings_are_read() {
        let l = parse("[00:01:50]colon\n[1:02:03.5]hours\n[00:04.5]one digit");
        assert_eq!(
            lines(&l),
            [(1.5, "colon"), (4.5, "one digit"), (3723.5, "hours")]
        );
    }

    #[test]
    fn text_without_times_is_plain() {
        let l = parse("\u{feff}Line one\r\nLine two\n\n");
        assert_eq!(l.synced, None);
        assert_eq!(l.plain.as_deref(), Some("Line one\nLine two"));
        // A line that only looks like a tag stays text.
        let l = parse("[Chorus]\nsing");
        assert_eq!(l.synced, None);
        assert_eq!(l.plain.as_deref(), Some("[Chorus]\nsing"));
        assert!(parse("  \n").is_empty());
        assert!(parse("").is_empty());
    }

    #[test]
    fn the_line_at_a_moment_is_the_last_one_begun() {
        let l = parse("[00:01.00]a\n[00:02.00]b\n[00:02.00]c\n[00:05.00]d")
            .synced
            .unwrap();
        assert_eq!(line_at(&l, 0.0), None);
        assert_eq!(line_at(&l, 0.99), None);
        assert_eq!(line_at(&l, 1.0), Some(0));
        assert_eq!(line_at(&l, 1.5), Some(0));
        assert_eq!(line_at(&l, 2.0), Some(2));
        assert_eq!(line_at(&l, 4.0), Some(2));
        assert_eq!(line_at(&l, 600.0), Some(3));
        assert_eq!(line_at(&[], 3.0), None);
    }

    #[test]
    fn timed_lines_round_trip_through_lrc_text() {
        let lines_in = vec![
            (0.0, "a".to_owned()),
            (61.25, "b".to_owned()),
            (3600.5, String::new()),
        ];
        let text = to_lrc(&lines_in);
        assert_eq!(text, "[00:00.00]a\n[01:01.25]b\n[60:00.50]");
        assert_eq!(parse(&text).synced.unwrap(), lines_in);
    }

    #[test]
    fn the_lrc_beside_a_song_is_found_and_read() {
        let tmp = tempfile::tempdir().unwrap();
        let song = tmp.path().join("01 Song.mp3");
        std::fs::write(&song, b"x").unwrap();
        assert_eq!(sidecar(&song), None);
        assert_eq!(read_sidecar(&song), None);
        std::fs::write(tmp.path().join("01 Song.lrc"), "[00:01.00]hi").unwrap();
        assert_eq!(sidecar(&song), Some(tmp.path().join("01 Song.lrc")));
        assert_eq!(lines(&read_sidecar(&song).unwrap()), [(1.0, "hi")]);
        // UTF-16 with a byte order mark, as some Windows tools save it.
        let other = tmp.path().join("b.flac");
        let mut bytes = vec![0xFF, 0xFE];
        for u in "[00:02.00]こんにちは".encode_utf16() {
            bytes.extend(u.to_le_bytes());
        }
        std::fs::write(tmp.path().join("b.lrc"), bytes).unwrap();
        assert_eq!(lines(&read_sidecar(&other).unwrap()), [(2.0, "こんにちは")]);
        // An empty file is no lyrics.
        std::fs::write(tmp.path().join("c.lrc"), "").unwrap();
        assert_eq!(read_sidecar(&tmp.path().join("c.ogg")), None);
        // A file too big to be lyrics is not read; one just at the limit is.
        let mut big = b"[00:01.00]hi\n".to_vec();
        big.resize(MAX_SIDECAR_BYTES as usize, b' ');
        std::fs::write(tmp.path().join("d.lrc"), &big).unwrap();
        assert!(read_sidecar(&tmp.path().join("d.mp3")).is_some());
        big.push(b' ');
        std::fs::write(tmp.path().join("d.lrc"), &big).unwrap();
        assert_eq!(read_sidecar(&tmp.path().join("d.mp3")), None);
    }
}
