//! Cutting a transcript into subtitles.
//!
//! The recognizers give pieces of text with times (a word, a few characters). They are gathered
//! into cues the way subtitles are usually cut: a cue ends at the end of a sentence, at a pause,
//! or before it would need more than two lines or show for more than about seven seconds; when it
//! has to end in the middle of a sentence it ends after a comma if there is one late enough. A
//! cue of two lines is broken where the halves are most even, after a comma if one is near the
//! middle. Japanese has no spaces, so any place between two characters may end a cue or a line,
//! except before punctuation, a small kana or the long vowel mark.

use crate::Piece;

/// How large a cue may grow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Columns of one line: a Latin letter is one, a Japanese character two.
    pub line: usize,
    pub lines: usize,
    /// Seconds a cue may cover.
    pub max_secs: f64,
    /// A pause longer than this (seconds) always ends a cue.
    pub gap: f64,
}

impl Limits {
    /// The usual limits for subtitles in `language` (a code such as `ja` or `en`): 20 characters
    /// a line for Chinese, Japanese and Korean, 42 letters for the others.
    pub fn for_language(language: &str) -> Limits {
        let base = language.split(['-', '_']).next().unwrap_or("");
        let cjk = matches!(base, "ja" | "zh" | "ko" | "yue");
        Limits {
            line: if cjk { 40 } else { 42 },
            lines: 2,
            max_secs: 7.0,
            gap: 1.2,
        }
    }
}

/// One subtitle: its time on screen (seconds) and its text, lines separated by `\n`.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Shortest time a cue stays up when the next one leaves room.
const MIN_SECS: f64 = 1.0;
/// A cue stays this much longer than its last word, when the next one leaves room.
const TAIL: f64 = 0.3;
/// A sentence shorter than this (seconds) is joined to the next one.
const SHORT_SENTENCE: f64 = 0.6;

/// The cues for `pieces` (in any order; they are sorted by time).
pub fn cues(pieces: &[Piece], limits: &Limits) -> Vec<Cue> {
    let mut pieces: Vec<Piece> = pieces
        .iter()
        .filter(|p| !p.text.trim().is_empty() && p.start.is_finite() && p.end.is_finite())
        .cloned()
        .map(|mut p| {
            if p.end < p.start {
                p.end = p.start;
            }
            p
        })
        .collect();
    pieces.sort_by(|a, b| a.start.total_cmp(&b.start));

    let max_width = limits.line * limits.lines;
    let mut groups: Vec<Vec<Piece>> = Vec::new();
    let mut cur: Vec<Piece> = Vec::new();
    for (i, p) in pieces.iter().cloned().enumerate() {
        if let Some(last) = cur.last() {
            if p.start - last.end > limits.gap {
                groups.push(std::mem::take(&mut cur));
            } else if too_big(&cur, &p, max_width, limits.max_secs)
                && can_break_between(last, &p)
                && !sentence_ends_soon(&pieces[i..], &cur, max_width, limits.max_secs)
            {
                if let Some(k) = soft_break(&cur) {
                    let rest = cur.split_off(k);
                    groups.push(std::mem::replace(&mut cur, rest));
                    if too_big(&cur, &p, max_width, limits.max_secs) {
                        groups.push(std::mem::take(&mut cur));
                    }
                } else {
                    groups.push(std::mem::take(&mut cur));
                }
            }
        }
        let ends = ends_sentence(&p.text);
        cur.push(p);
        if ends {
            let secs = cur.last().unwrap().end - cur[0].start;
            if secs >= SHORT_SENTENCE || width(&joined(&cur)) >= limits.line / 3 {
                groups.push(std::mem::take(&mut cur));
            }
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }

    let mut out: Vec<Cue> = groups
        .into_iter()
        .filter_map(|g| {
            let text = tidy(&joined(&g));
            if !text.chars().any(char::is_alphanumeric) {
                return None;
            }
            Some(Cue {
                start: g[0].start,
                end: g.last().unwrap().end,
                text: wrap(&text, limits.line),
            })
        })
        .collect();
    drop_loops(&mut out);
    settle_times(&mut out);
    out
}

/// The sentence ends within the next few pieces, and taking them makes the cue only a little
/// too big: better than leaving "す。" alone at the start of the next cue.
fn sentence_ends_soon(next: &[Piece], cur: &[Piece], max_width: usize, max_secs: f64) -> bool {
    let Some(end) = next.iter().take(4).position(|p| ends_sentence(&p.text)) else {
        return false;
    };
    let mut text = joined(cur);
    for p in &next[..=end] {
        text.push_str(&p.text);
    }
    width(&tidy(&text)) <= max_width + max_width / 8
        && next[end].end - cur[0].start <= max_secs * 1.2
}

/// Adding `next` would make the cue too wide or too long.
fn too_big(cur: &[Piece], next: &Piece, max_width: usize, max_secs: f64) -> bool {
    let mut text = joined(cur);
    text.push_str(&next.text);
    width(tidy(&text).as_str()) > max_width || next.end - cur[0].start > max_secs
}

/// Where the cue would best end before it grows too big: after the last comma (or sentence end)
/// that leaves at least a third of it before. `None` without one.
fn soft_break(cur: &[Piece]) -> Option<usize> {
    let total = width(&joined(cur));
    (1..cur.len()).rev().find(|&k| {
        let t = cur[k - 1].text.trim_end();
        (ends_clause(t) || ends_sentence(t))
            && can_break_between(&cur[k - 1], &cur[k])
            && width(&joined(&cur[..k])) * 3 >= total
    })
}

fn joined(pieces: &[Piece]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect()
}

/// A cue may end between these two pieces: not in the middle of an English word, not before
/// punctuation or a small kana.
fn can_break_between(prev: &Piece, next: &Piece) -> bool {
    let (Some(a), Some(b)) = (prev.text.chars().last(), next.text.chars().next()) else {
        return true;
    };
    if a.is_whitespace() || b.is_whitespace() {
        return true;
    }
    if no_line_start(b) {
        return false;
    }
    is_wide(a) || is_wide(b)
}

fn ends_sentence(text: &str) -> bool {
    let t = text
        .trim_end()
        .trim_end_matches(['」', '』', ')', '）', '"', '\'', '”']);
    t.ends_with(['。', '．', '！', '？', '!', '?', '.', '…'])
}

fn ends_clause(text: &str) -> bool {
    text.trim_end()
        .ends_with(['、', '，', ',', ';', '；', ':', '：'])
}

/// Characters a line (or a cue) must not start with.
fn no_line_start(c: char) -> bool {
    matches!(
        c,
        '。' | '、'
            | '，'
            | '．'
            | '！'
            | '？'
            | '」'
            | '』'
            | '）'
            | 'ー'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | '・'
            | '…'
            | ','
            | '.'
            | '!'
            | '?'
            | ':'
            | ';'
            | ')'
            | '%'
    )
}

/// A character that takes two columns: Chinese, Japanese and Korean script and full-width forms.
pub fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x20000..=0x3FFFD)
}

/// Columns `text` takes.
pub fn width(text: &str) -> usize {
    text.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

/// One space between words, none between two Japanese characters, none at the ends.
fn tidy(text: &str) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let before = out.chars().last();
            let after = chars.get(j).copied();
            let keep = !matches!((before, after), (Some(a), Some(b)) if is_wide(a) && is_wide(b));
            if keep && after.is_some_and(|b| !no_line_start(b)) {
                out.push(' ');
            }
            i = j;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// `text` on one line, or on two broken where the halves are most even.
fn wrap(text: &str, line: usize) -> String {
    if width(text) <= line {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let total = width(text) as i64;
    let mut best: Option<(i64, usize)> = None;
    let mut left = 0i64;
    for i in 1..chars.len() {
        left += if is_wide(chars[i - 1]) { 2 } else { 1 };
        let (a, b) = (chars[i - 1], chars[i]);
        let allowed = a.is_whitespace()
            || (!b.is_whitespace() && !no_line_start(b) && (is_wide(a) || is_wide(b)));
        if !allowed {
            continue;
        }
        let right = total - left;
        let mut score = (left - right).abs();
        if ends_clause(&a.to_string()) || ends_sentence(&a.to_string()) {
            score -= 12;
        } else if is_wide(a) && is_wide(b) {
            // Between Japanese words where it can be seen: after a kana (often a particle) before
            // a kanji or katakana. Inside a run of kanji or of katakana is a word cut in two.
            let (ka, kb) = (kind(a), kind(b));
            if ka == Kind::Hiragana && kb != Kind::Hiragana {
                score -= 6;
            } else if ka == kb && ka != Kind::Hiragana {
                score += 10;
            }
        }
        if left > line as i64 || right > line as i64 {
            score += 1000;
        }
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, i));
        }
    }
    let at = best.map_or(chars.len() / 2, |(_, i)| i);
    let first: String = chars[..at].iter().collect();
    let second: String = chars[at..].iter().collect();
    format!("{}\n{}", first.trim_end(), second.trim_start())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Hiragana,
    Katakana,
    Kanji,
    Other,
}

fn kind(c: char) -> Kind {
    match c as u32 {
        0x3041..=0x309F => Kind::Hiragana,
        0x30A0..=0x30FF | 0xFF66..=0xFF9F => Kind::Katakana,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => Kind::Kanji,
        _ => Kind::Other,
    }
}

/// A recognizer that loses its way repeats the same line again and again: only the first of
/// three or more in a row stays.
fn drop_loops(cues: &mut Vec<Cue>) {
    let mut keep = vec![true; cues.len()];
    let mut i = 0;
    while i < cues.len() {
        let mut j = i + 1;
        while j < cues.len() && cues[j].text == cues[i].text {
            j += 1;
        }
        if j - i >= 3 {
            for k in keep.iter_mut().take(j).skip(i + 1) {
                *k = false;
            }
        }
        i = j;
    }
    let mut n = 0;
    cues.retain(|_| {
        n += 1;
        keep[n - 1]
    });
}

/// No cue overlaps the next; each stays up a little after its last word and at least
/// [`MIN_SECS`] when the next leaves room.
fn settle_times(cues: &mut [Cue]) {
    for i in 0..cues.len() {
        if i > 0 && cues[i].start < cues[i - 1].end {
            cues[i].start = cues[i - 1].end;
        }
        let next = cues.get(i + 1).map_or(f64::INFINITY, |c| c.start);
        let c = &mut cues[i];
        let wanted = (c.end + TAIL).max(c.start + MIN_SECS);
        c.end = wanted.min(next).max(c.end.min(next));
        if c.end <= c.start {
            c.end = c.start + 0.1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str, start: f64, end: f64) -> Piece {
        Piece {
            text: text.into(),
            start,
            end,
        }
    }

    /// One piece per character, `per` seconds each, from `start`.
    fn chars(text: &str, start: f64, per: f64) -> Vec<Piece> {
        text.chars()
            .enumerate()
            .map(|(i, c)| {
                p(
                    &c.to_string(),
                    start + i as f64 * per,
                    start + (i + 1) as f64 * per,
                )
            })
            .collect()
    }

    /// One piece per word with its leading space, `per` seconds each.
    fn words(text: &str, start: f64, per: f64) -> Vec<Piece> {
        text.split(' ')
            .enumerate()
            .map(|(i, w)| {
                let t = if i == 0 {
                    w.to_owned()
                } else {
                    format!(" {w}")
                };
                p(&t, start + i as f64 * per, start + (i + 1) as f64 * per)
            })
            .collect()
    }

    #[test]
    fn sentences_become_cues() {
        let mut s = words("Hello and welcome.", 0.0, 0.4);
        s.extend(words(" Today we test subtitles.", 1.3, 0.4));
        let c = cues(&s, &Limits::for_language("en"));
        assert_eq!(c.len(), 2, "{c:?}");
        assert_eq!(c[0].text, "Hello and welcome.");
        assert_eq!(c[1].text, "Today we test subtitles.");
        assert!(c[0].end <= c[1].start);
    }

    #[test]
    fn japanese_sentences_and_long_ones_are_split_within_two_lines() {
        let text = "こんにちは。少し長めの文も入れておきます、句読点で区切られた文章が、二行以内に収まるかどうかを確認するためです。";
        let c = cues(&chars(text, 0.0, 0.12), &Limits::for_language("ja"));
        assert_eq!(c[0].text, "こんにちは。");
        for cue in &c {
            let lines: Vec<&str> = cue.text.lines().collect();
            assert!(lines.len() <= 2, "{cue:?}");
            for l in lines {
                assert!(width(l) <= 40, "{l}");
                assert!(!l.starts_with(['、', '。']), "{l}");
            }
            assert!(cue.end - cue.start <= 7.5, "{cue:?}");
        }
        // Nothing lost or doubled.
        let all: String = c.iter().map(|c| c.text.replace('\n', "")).collect();
        assert_eq!(all, text);
        // The long sentence ends a cue after one of its commas.
        assert!(c.iter().any(|c| c.text.ends_with('、')), "{c:?}");
    }

    #[test]
    fn a_pause_ends_a_cue() {
        let mut s = words("one two three", 0.0, 0.3);
        s.extend(words(" four five six", 5.0, 0.3));
        let c = cues(&s, &Limits::for_language("en"));
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].text, "four five six");
    }

    #[test]
    fn english_words_are_not_cut_in_two() {
        // Sub-word pieces as Whisper gives them: " auto" "matic".
        let mut s = Vec::new();
        let mut t = 0.0;
        for _ in 0..12 {
            for w in [" auto", "matic", " subtitles"] {
                s.push(p(w, t, t + 0.2));
                t += 0.2;
            }
        }
        let c = cues(&s, &Limits::for_language("en"));
        assert!(c.len() > 1);
        for cue in &c {
            assert!(!cue.text.starts_with("matic"), "{cue:?}");
            assert!(!cue.text.contains("auto\nmatic"), "{cue:?}");
            for l in cue.text.lines() {
                assert!(!l.starts_with("matic"));
            }
        }
    }

    #[test]
    fn long_lines_are_wrapped_evenly() {
        let w = wrap(
            "The speech in this video becomes English subtitles today",
            42,
        );
        let lines: Vec<&str> = w.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.len() <= 42));
        assert!(
            (lines[0].len() as i64 - lines[1].len() as i64).abs() < 12,
            "{w}"
        );
    }

    #[test]
    fn spaces_between_japanese_characters_go() {
        assert_eq!(tidy(" 今日 は  いい天気 。"), "今日はいい天気。");
        assert_eq!(tidy(" Hello  world ."), "Hello world.");
        assert_eq!(tidy("vuna の 字幕"), "vuna の字幕");
    }

    #[test]
    fn repeated_lines_are_dropped() {
        let mut s = Vec::new();
        for i in 0..5 {
            s.push(p(
                "ご視聴ありがとうございました。",
                i as f64 * 3.0,
                i as f64 * 3.0 + 2.0,
            ));
        }
        let c = cues(&s, &Limits::for_language("ja"));
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn short_cues_stay_up_a_second_without_overlapping() {
        let s = vec![
            p("Yes.", 0.0, 0.2),
            p(" No.", 2.0, 2.1),
            p(" Maybe.", 2.5, 2.7),
        ];
        let c = cues(&s, &Limits::for_language("en"));
        assert!(c[0].end >= 1.0, "{c:?}");
        for w in c.windows(2) {
            assert!(w[0].end <= w[1].start, "{c:?}");
        }
    }

    #[test]
    fn noise_only_cues_are_dropped() {
        let c = cues(
            &[p("…", 0.0, 1.0), p(" ♪", 3.0, 4.0)],
            &Limits::for_language("en"),
        );
        assert!(c.is_empty(), "{c:?}");
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    #[test]
    fn japanese_lines_break_between_words() {
        let w = wrap(
            "句読点で区切られた文章が二行以内に収まるかどうかを確認するためです。",
            40,
        );
        let first = w.lines().next().unwrap();
        let last = first.chars().last().unwrap();
        // After a kana or a comma, not inside 確認 or 文章.
        assert_eq!(kind(last), Kind::Hiragana, "{w}");
    }

    #[test]
    fn a_sentence_end_is_not_left_alone() {
        let text = "句読点で区切られた文章が二行以内に収まるかどうかを確認するためです。";
        let pieces: Vec<Piece> = text
            .chars()
            .enumerate()
            .map(|(i, c)| Piece {
                text: c.to_string(),
                start: i as f64 * 0.21,
                end: (i + 1) as f64 * 0.21,
            })
            .collect();
        let c = cues(&pieces, &Limits::for_language("ja"));
        assert!(
            c.iter()
                .all(|c| c.text.replace('\n', "").chars().count() > 3),
            "{c:?}"
        );
    }
}
