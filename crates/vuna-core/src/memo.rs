//! The user's memo of a file (the play page's description panel) read as chapters and as text
//! with timestamp links. Pure functions: the memo text is stored by `vuna-library`.
//!
//! A *timestamp line* is a line that starts with a time, like YouTube's descriptions:
//!
//! - `m:ss`, `mm:ss` (minutes up to three digits, e.g. `75:30`) or `h:mm:ss`; the seconds (and
//!   the minutes of `h:mm:ss`) are two digits under 60;
//! - full-width digits and colons count (`１：２３`);
//! - before the time: optional spaces and list bullets (`-`, `*`, `•`, `・`, `–`, `—`, `▶`, ...);
//! - the time may be in brackets: `[0:00]`, `(0:00)`, `【0:00】`;
//! - after it, the title, optionally after a separator: `0:00 Title`, `0:00 - Title`,
//!   `0:00 | Title`, `0:00: Title`.
//!
//! [`choose_chapters`] is the play page's rule: a memo with two or more timestamp lines gives the
//! chapters (the user wrote them on purpose), otherwise the file's embedded chapters are used.

use crate::state::Chapter;

/// A timestamp line of a memo.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoTimestamp {
    /// 0-based line number in the memo.
    pub line: usize,
    /// Seconds from the start.
    pub time: f64,
    /// The rest of the line after the time and its separator, trimmed; may be empty.
    pub title: String,
}

/// Where the chapters shown for a file come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChapterSource {
    /// The chapters stored in the file (mpv's `chapter-list`). Also the source when there are
    /// none at all.
    Embedded,
    /// The timestamp lines of the user's memo.
    Memo,
}

impl ChapterSource {
    /// `embedded` or `memo`, for JSON answers.
    pub fn as_str(self) -> &'static str {
        match self {
            ChapterSource::Embedded => "embedded",
            ChapterSource::Memo => "memo",
        }
    }
}

/// The chapters to show and where they came from.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterChoice {
    /// Sorted by time, no two at the same time.
    pub chapters: Vec<Chapter>,
    pub source: ChapterSource,
}

/// A piece of a memo as the description panel draws it.
#[derive(Debug, Clone, PartialEq)]
pub enum MemoSegment {
    /// Plain text, newlines included.
    Text(String),
    /// The time at the start of a timestamp line: a link that seeks to `seconds`. `text` is
    /// the time as written (without brackets).
    Timestamp { text: String, seconds: f64 },
}

/// How many timestamp lines make the memo the source of the chapters.
pub const MIN_MEMO_CHAPTERS: usize = 2;

/// Every timestamp line of `memo`, in the memo's order (not sorted, not deduplicated).
pub fn memo_timestamps(memo: &str) -> Vec<MemoTimestamp> {
    memo.lines()
        .enumerate()
        .filter_map(|(line, text)| {
            let found = leading_time(text)?;
            Some(MemoTimestamp {
                line,
                time: found.seconds,
                title: title_after(&text[found.end..]).to_owned(),
            })
        })
        .collect()
}

/// The chapters the timestamp lines of `memo` give: sorted by time, the first line kept when two
/// name the same second (to the millisecond), and lines at or after the end of the file
/// (`duration`, when known and positive) left out. An empty title is `None`.
pub fn memo_chapters(memo: &str, duration: Option<f64>) -> Vec<Chapter> {
    let end = duration.filter(|d| d.is_finite() && *d > 0.0);
    let mut stamps: Vec<MemoTimestamp> = memo_timestamps(memo)
        .into_iter()
        .filter(|s| end.is_none_or(|end| s.time < end))
        .collect();
    // Stable: of two lines at the same time, the earlier line stays first.
    stamps.sort_by(|a, b| a.time.total_cmp(&b.time));
    stamps.dedup_by_key(|s| (s.time * 1000.0).round() as i64);
    stamps
        .into_iter()
        .map(|s| Chapter {
            time: s.time,
            title: (!s.title.is_empty()).then_some(s.title),
        })
        .collect()
}

/// The play page's chapters rule: the memo's chapters ([`memo_chapters`]) when there are at least
/// [`MIN_MEMO_CHAPTERS`] of them (counted after dropping duplicates and lines past the end), else
/// the file's `embedded` chapters (sorted by time; may be empty).
pub fn choose_chapters(
    memo: Option<&str>,
    embedded: &[Chapter],
    duration: Option<f64>,
) -> ChapterChoice {
    let from_memo = memo.map(|m| memo_chapters(m, duration)).unwrap_or_default();
    if from_memo.len() >= MIN_MEMO_CHAPTERS {
        return ChapterChoice {
            chapters: from_memo,
            source: ChapterSource::Memo,
        };
    }
    let mut chapters = embedded.to_vec();
    chapters.sort_by(|a, b| a.time.total_cmp(&b.time));
    ChapterChoice {
        chapters,
        source: ChapterSource::Embedded,
    }
}

/// `memo` cut into text and the timestamp links that start its lines. Joining the texts of the
/// segments (a timestamp's `text` for a link) gives back the memo, except for the brackets
/// around a bracketed time, which stay in the text segments around it.
pub fn memo_segments(memo: &str) -> Vec<MemoSegment> {
    let mut out: Vec<MemoSegment> = Vec::new();
    let mut text = String::new();
    for line in memo.split_inclusive('\n') {
        match leading_time(line) {
            Some(found) => {
                text.push_str(&line[..found.start]);
                if !text.is_empty() {
                    out.push(MemoSegment::Text(std::mem::take(&mut text)));
                }
                out.push(MemoSegment::Timestamp {
                    text: line[found.start..found.time_end].to_owned(),
                    seconds: found.seconds,
                });
                text.push_str(&line[found.time_end..]);
            }
            None => text.push_str(line),
        }
    }
    if !text.is_empty() {
        out.push(MemoSegment::Text(text));
    }
    out
}

/// Parses a time as written alone (`1:23`, `１：２３`, `1:02:03`): seconds, or `None`.
pub fn parse_timestamp(text: &str) -> Option<f64> {
    let text = text.trim();
    let (seconds, len) = time_at(text)?;
    (len == text.len()).then_some(seconds)
}

/// `h:mm:ss` or `m:ss` for a time in seconds, as a memo line would start (e.g. for "insert the
/// current time" in the memo editor).
pub fn format_timestamp(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Two chapter lines closer than this (seconds) are the same chapter.
const SAME_CHAPTER: f64 = 1.0;

/// `memo` with a chapter at `seconds` called `title` (the play page's "Add a chapter here"): a
/// timestamp line put among the others in the order of their times, or at the end of the memo
/// when it has none. A memo makes chapters from two lines on ([`MIN_MEMO_CHAPTERS`]), so a memo
/// without any gets a first line at 0:00 called `first_title` too (unless the new one is at the
/// start). Where a line within a second is there already, the memo is returned as it is. Also
/// returns the time the chapter's line has (the second it starts at).
pub fn add_chapter_line(memo: &str, seconds: f64, title: &str, first_title: &str) -> (String, f64) {
    let seconds = if seconds.is_finite() {
        seconds.max(0.0).floor()
    } else {
        0.0
    };
    let stamps = memo_timestamps(memo);
    if stamps
        .iter()
        .any(|s| (s.time - seconds).abs() < SAME_CHAPTER)
    {
        return (memo.to_owned(), seconds);
    }
    let line = format!("{} {}", format_timestamp(seconds), title.trim());
    let eol = line_end(memo);
    let mut lines = split_lines(memo);
    let trailing = memo.ends_with('\n');
    if stamps.is_empty() {
        // The chapters go after what is written, a blank line between.
        while lines.last().is_some_and(|l| l.0.trim().is_empty()) {
            lines.pop();
        }
        let mut texts: Vec<String> = lines.into_iter().map(|l| l.0).collect();
        if !texts.is_empty() {
            texts.push(String::new());
        }
        if seconds >= SAME_CHAPTER {
            texts.push(format!("{} {}", format_timestamp(0.0), first_title.trim()));
        }
        texts.push(line);
        let mut out = texts.join(eol);
        if trailing {
            out.push_str(eol);
        }
        return (out, seconds);
    }
    // After the last line of an earlier time, else before the first one.
    let at = stamps
        .iter()
        .filter(|s| s.time < seconds)
        .map(|s| s.line + 1)
        .max()
        .unwrap_or_else(|| stamps.iter().map(|s| s.line).min().unwrap_or(0))
        .min(lines.len());
    if at == lines.len() {
        // The new last line: the one before it gets a line end, and the new one ends as the
        // memo did.
        if let Some(last) = lines.last_mut()
            && last.1.is_empty()
        {
            last.1 = eol.to_owned();
        }
        lines.push((
            line,
            if trailing {
                eol.to_owned()
            } else {
                String::new()
            },
        ));
    } else {
        lines.insert(at, (line, eol.to_owned()));
    }
    (join_lines(&lines), seconds)
}

/// `memo` with the title of its chapter line at `seconds` (within a second) changed to `title`:
/// the time as it is written stays, and so do the line ends. `None` when there is no such line.
pub fn rename_chapter_line(memo: &str, seconds: f64, title: &str) -> Option<String> {
    let mut lines = split_lines(memo);
    let line = lines.iter_mut().find(|(text, _)| {
        leading_time(text).is_some_and(|found| (found.seconds - seconds).abs() < SAME_CHAPTER)
    })?;
    let found = leading_time(&line.0)?;
    line.0 = format!("{} {}", &line.0[..found.end], title.trim())
        .trim_end()
        .to_owned();
    Some(join_lines(&lines))
}

/// The line end `memo` uses: Windows' when it has one, else `\n`.
fn line_end(memo: &str) -> &'static str {
    if memo.contains("\r\n") { "\r\n" } else { "\n" }
}

/// The lines of `memo` with the end each had (`\n`, `\r\n`, or none for a last line without).
fn split_lines(memo: &str) -> Vec<(String, String)> {
    memo.split_inclusive('\n')
        .map(|l| {
            let text = l.trim_end_matches(['\n', '\r']);
            (text.to_owned(), l[text.len()..].to_owned())
        })
        .collect()
}

fn join_lines(lines: &[(String, String)]) -> String {
    lines.iter().map(|(t, e)| format!("{t}{e}")).collect()
}

/// Where the time of a timestamp line is (byte offsets into the line).
struct Found {
    /// Start of the time (after the bullets and an opening bracket).
    start: usize,
    /// End of the time itself.
    time_end: usize,
    /// End of the time and its closing bracket: the title starts after it.
    end: usize,
    seconds: f64,
}

/// The time at the start of `line`, after spaces, bullets and an opening bracket.
fn leading_time(line: &str) -> Option<Found> {
    let mut start = 0;
    let mut close = None;
    for (i, c) in line.char_indices() {
        if c.is_whitespace() || is_bullet(c) {
            start = i + c.len_utf8();
            continue;
        }
        if let Some(closing) = closing_bracket(c) {
            start = i + c.len_utf8();
            close = Some(closing);
        }
        break;
    }
    let (seconds, len) = time_at(&line[start..])?;
    let time_end = start + len;
    let rest = &line[time_end..];
    let end = match close {
        Some(closing) => {
            let c = rest.chars().next()?;
            if c != closing {
                return None;
            }
            time_end + c.len_utf8()
        }
        None => time_end,
    };
    // The time must stand alone: `1:23abc` or `1:234` is not a timestamp.
    match line[end..].chars().next() {
        None => {}
        Some(c) if c.is_whitespace() || is_separator(c) => {}
        Some(_) => return None,
    }
    Some(Found {
        start,
        time_end,
        end,
        seconds,
    })
}

/// A time at the start of `text` and its length in bytes. The digits run as far as they go, so
/// `1:234` is not read as `1:23`.
fn time_at(text: &str) -> Option<(f64, usize)> {
    let mut groups: Vec<(u64, usize)> = Vec::new(); // (value, digit count)
    let mut value = 0u64;
    let mut digits = 0usize;
    let mut end = 0usize;
    for (i, c) in text.char_indices() {
        if let Some(d) = digit(c) {
            value = value.checked_mul(10)?.checked_add(u64::from(d))?;
            digits += 1;
            end = i + c.len_utf8();
        } else if is_colon(c) && digits > 0 && groups.len() < 2 {
            groups.push((value, digits));
            value = 0;
            digits = 0;
        } else {
            break;
        }
    }
    if digits > 0 {
        groups.push((value, digits));
    }
    // Otherwise the text ended on a colon (`3:45: Title`): that colon is a separator, and
    // `end` is still after the last digit.
    let secs = |(v, n): (u64, usize)| (n == 2 && v < 60).then_some(v);
    let total = match groups.as_slice() {
        [m, s] if m.1 <= 3 => m.0 * 60 + secs(*s)?,
        [h, m, s] if h.1 <= 2 => h.0 * 3600 + secs(*m)? * 60 + secs(*s)?,
        _ => return None,
    };
    Some((total as f64, end))
}

/// The title after a time: leading separators and spaces removed, trailing spaces removed.
fn title_after(rest: &str) -> &str {
    rest.trim_start_matches(|c: char| c.is_whitespace() || is_separator(c))
        .trim_end()
}

fn digit(c: char) -> Option<u32> {
    match c {
        '0'..='9' => c.to_digit(10),
        '０'..='９' => Some(c as u32 - '０' as u32),
        _ => None,
    }
}

fn is_colon(c: char) -> bool {
    matches!(c, ':' | '：')
}

fn is_bullet(c: char) -> bool {
    matches!(
        c,
        '-' | '*'
            | '+'
            | '•'
            | '・'
            | '･'
            | '·'
            | '–'
            | '—'
            | '‐'
            | '−'
            | 'ー'
            | '▶'
            | '►'
            | '▸'
            | '>'
            | '＊'
            | '－'
    )
}

/// What may follow a time before its title.
fn is_separator(c: char) -> bool {
    matches!(
        c,
        '-' | '–' | '—' | '‐' | '−' | '－' | ':' | '：' | '|' | '｜' | '・' | '.' | '、' | ','
    )
}

fn closing_bracket(c: char) -> Option<char> {
    match c {
        '[' => Some(']'),
        '(' => Some(')'),
        '【' => Some('】'),
        '（' => Some('）'),
        '［' => Some('］'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(memo: &str) -> Vec<f64> {
        memo_timestamps(memo).iter().map(|s| s.time).collect()
    }

    fn chapter(time: f64, title: &str) -> Chapter {
        Chapter {
            time,
            title: Some(title.to_owned()),
        }
    }

    #[test]
    fn the_usual_shapes_are_read() {
        assert_eq!(parse_timestamp("0:00"), Some(0.0));
        assert_eq!(parse_timestamp("1:23"), Some(83.0));
        assert_eq!(parse_timestamp("12:34"), Some(754.0));
        assert_eq!(parse_timestamp("75:30"), Some(4530.0));
        assert_eq!(parse_timestamp("1:02:03"), Some(3723.0));
        assert_eq!(parse_timestamp("01:02:03"), Some(3723.0));
        assert_eq!(parse_timestamp("１：２３"), Some(83.0));
        assert_eq!(parse_timestamp("１:０２:０３"), Some(3723.0));
    }

    #[test]
    fn malformed_times_are_not_timestamps() {
        for bad in [
            "1:2",
            "1:60",
            "1:234",
            "1:60:00",
            "123:45:00",
            "1234:00",
            ":12",
            "1:",
            "1:2:3",
            "1:02:03:04",
            "abc",
            "",
        ] {
            assert_eq!(parse_timestamp(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn lines_with_bullets_brackets_and_separators() {
        let memo = "Intro text\n\
                    0:00 Opening\n\
                    - 1:23 - The verse\n\
                    • 2:34 | Chorus\n\
                    ・３：４５：Bridge\n\
                    [4:56] Outro\n\
                    【1:00:00】 Encore\n\
                    10:00\n\
                    Not 1:23 at the start\n\
                    1:23abc is not one\n\
                    (5:00 unclosed";
        let got: Vec<(usize, f64, String)> = memo_timestamps(memo)
            .into_iter()
            .map(|s| (s.line, s.time, s.title))
            .collect();
        assert_eq!(
            got,
            [
                (1, 0.0, "Opening".to_owned()),
                (2, 83.0, "The verse".to_owned()),
                (3, 154.0, "Chorus".to_owned()),
                (4, 225.0, "Bridge".to_owned()),
                (5, 296.0, "Outro".to_owned()),
                (6, 3600.0, "Encore".to_owned()),
                (7, 600.0, String::new()),
            ]
        );
    }

    #[test]
    fn chapters_are_sorted_deduplicated_and_kept_inside_the_file() {
        let memo = "2:00 Second\n0:00 First\n2:00 Again\n9:59 Late\n10:00 At the end\n11:00 After";
        assert_eq!(
            memo_chapters(memo, Some(600.0)),
            [
                chapter(0.0, "First"),
                chapter(120.0, "Second"),
                chapter(599.0, "Late")
            ]
        );
        // Without a known length every line counts.
        assert_eq!(memo_chapters(memo, None).len(), 5);
        assert_eq!(memo_chapters(memo, Some(0.0)).len(), 5);
        // No title is `None`.
        assert_eq!(
            memo_chapters("0:00\n1:00 x", None)[0],
            Chapter {
                time: 0.0,
                title: None
            }
        );
    }

    #[test]
    fn the_memo_wins_with_two_lines_or_more() {
        let embedded = [chapter(30.0, "B"), chapter(0.0, "A")];
        let two = "0:00 Start\n1:00 Middle";
        let choice = choose_chapters(Some(two), &embedded, Some(600.0));
        assert_eq!(choice.source, ChapterSource::Memo);
        assert_eq!(choice.chapters.len(), 2);

        // One line is a note, not a chapter list.
        let one = "1:00 a moment I liked";
        let choice = choose_chapters(Some(one), &embedded, Some(600.0));
        assert_eq!(choice.source, ChapterSource::Embedded);
        assert_eq!(choice.chapters, [chapter(0.0, "A"), chapter(30.0, "B")]);

        // Two lines at the same time, or past the end, count once / not at all.
        let dup = "1:00 a\n1:00 b\n20:00 c";
        let choice = choose_chapters(Some(dup), &embedded, Some(600.0));
        assert_eq!(choice.source, ChapterSource::Embedded);

        let none = choose_chapters(None, &[], None);
        assert_eq!(
            (none.source, none.chapters.len()),
            (ChapterSource::Embedded, 0)
        );
        assert_eq!(ChapterSource::Memo.as_str(), "memo");
    }

    #[test]
    fn segments_link_the_leading_times_and_keep_the_text() {
        let memo = "Notes\n- 1:23 - Verse\n[0:05] Intro\nmid 2:00 line\n";
        let segs = memo_segments(memo);
        assert_eq!(
            segs,
            [
                MemoSegment::Text("Notes\n- ".into()),
                MemoSegment::Timestamp {
                    text: "1:23".into(),
                    seconds: 83.0
                },
                MemoSegment::Text(" - Verse\n[".into()),
                MemoSegment::Timestamp {
                    text: "0:05".into(),
                    seconds: 5.0
                },
                MemoSegment::Text("] Intro\nmid 2:00 line\n".into()),
            ]
        );
        let joined: String = segs
            .iter()
            .map(|s| match s {
                MemoSegment::Text(t) | MemoSegment::Timestamp { text: t, .. } => t.as_str(),
            })
            .collect();
        assert_eq!(joined, memo);
        assert_eq!(
            memo_segments("0:00"),
            [MemoSegment::Timestamp {
                text: "0:00".into(),
                seconds: 0.0
            }]
        );
        assert!(memo_segments("").is_empty());
    }

    #[test]
    fn full_width_lines_and_windows_newlines() {
        assert_eq!(times("０：００　始まり\r\n１：３０　次"), [0.0, 90.0]);
        let titles: Vec<String> = memo_timestamps("0:00 A\r\n0:30 B\r\n")
            .into_iter()
            .map(|s| s.title)
            .collect();
        assert_eq!(titles, ["A", "B"]);
    }

    #[test]
    fn times_format_like_memo_lines() {
        assert_eq!(format_timestamp(0.0), "0:00");
        assert_eq!(format_timestamp(83.9), "1:23");
        assert_eq!(format_timestamp(3723.0), "1:02:03");
        assert_eq!(format_timestamp(f64::NAN), "0:00");
        assert_eq!(parse_timestamp(&format_timestamp(4530.0)), Some(4530.0));
    }

    #[test]
    fn a_chapter_is_added_among_the_others_in_time_order() {
        let memo = "Intro text\n0:00 Start\n2:00 End\nthanks";
        let (out, at) = add_chapter_line(memo, 61.7, "Middle", "Start");
        assert_eq!(at, 61.0);
        assert_eq!(out, "Intro text\n0:00 Start\n1:01 Middle\n2:00 End\nthanks");
        // Before every other one.
        let (out, _) = add_chapter_line("1:00 A\n2:00 B", 5.0, "First", "x");
        assert_eq!(out, "0:05 First\n1:00 A\n2:00 B");
        // At the time of one that is there: nothing changes.
        let (same, _) = add_chapter_line(memo, 0.4, "Again", "x");
        assert_eq!(same, memo);
    }

    #[test]
    fn a_memo_without_chapters_gets_two_lines_so_they_count() {
        let (out, _) = add_chapter_line("My notes\n\n", 90.0, "Chapter 2", "Chapter 1");
        assert_eq!(out, "My notes\n\n0:00 Chapter 1\n1:30 Chapter 2\n");
        assert_eq!(memo_chapters(&out, None).len(), MIN_MEMO_CHAPTERS);
        // At the very start, one line only (a second one comes with the next).
        let (out, _) = add_chapter_line("", 0.2, "Opening", "x");
        assert_eq!(out, "0:00 Opening");
    }

    #[test]
    fn line_ends_and_the_last_newline_are_kept() {
        let memo = "Notes\r\n0:00 Start\r\n2:00 End\r\n";
        let (out, _) = add_chapter_line(memo, 61.0, "Middle", "x");
        assert_eq!(out, "Notes\r\n0:00 Start\r\n1:01 Middle\r\n2:00 End\r\n");
        let (out, _) = add_chapter_line("0:00 A\n1:00 B", 90.0, "C", "x");
        assert_eq!(out, "0:00 A\n1:00 B\n1:30 C");
        let (out, _) = add_chapter_line("0:00 A\n1:00 B\n", 90.0, "C", "x");
        assert_eq!(out, "0:00 A\n1:00 B\n1:30 C\n");
        let (out, _) = add_chapter_line("Notes\r\n", 90.0, "Two", "One");
        assert_eq!(out, "Notes\r\n\r\n0:00 One\r\n1:30 Two\r\n");
        assert_eq!(
            rename_chapter_line("0:00 A\r\n1:00 B\r\n", 60.0, "Bee").as_deref(),
            Some("0:00 A\r\n1:00 Bee\r\n")
        );
    }

    #[test]
    fn a_chapter_line_is_renamed_and_keeps_its_time_as_written() {
        let memo = "- [1:01] Middle\n0:00 Start";
        assert_eq!(
            rename_chapter_line(memo, 61.0, " The talk ").as_deref(),
            Some("- [1:01] The talk\n0:00 Start")
        );
        assert_eq!(rename_chapter_line(memo, 300.0, "x"), None);
        assert_eq!(
            rename_chapter_line("0:00 Start", 0.0, "").as_deref(),
            Some("0:00")
        );
    }
}
