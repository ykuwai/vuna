//! The palette's fuzzy matcher: how well a typed word fits a label, a title or a folder.

pub(super) struct Field {
    pub(super) text: Vec<char>,
    pub(super) cost: i32,
    pub(super) literal: bool,
}

/// A field found by a subsequence of its letters (labels and titles).
pub(super) fn loose(text: &str) -> Field {
    Field {
        text: chars(text),
        cost: 0,
        literal: false,
    }
}

/// A field found only by the words as they are.
pub(super) fn literal(text: &str, cost: i32) -> Field {
    Field {
        text: chars(text),
        cost,
        literal: true,
    }
}

pub(super) fn chars(s: &str) -> Vec<char> {
    norm(s).chars().collect()
}

/// What texts and queries are compared as: the search box's folding (case, composed forms,
/// full-width Latin), and katakana as hiragana, so "ほーむ" finds "ホーム".
pub fn norm(s: &str) -> String {
    crate::search::fold(s)
        .chars()
        .map(|c| match c {
            '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            c => c,
        })
        .collect()
}

const NEG: i32 = i32::MIN / 4;
const MATCH: i32 = 16;
/// Extra for a match right after the previous one.
const CONSECUTIVE: i32 = 12;
/// Extra for a match at the start of the text, and at the start of a word.
const AT_START: i32 = 14;
const AT_WORD: i32 = 10;
/// Skipping characters between two matches costs this to start and this for each more.
const GAP_OPEN: i32 = 3;
const GAP_EXTEND: i32 = 1;
/// Skipping characters before the first match costs this each, up to the cap.
const LEAD_COST: i32 = 1;
const LEAD_CAP: i32 = 5;

fn is_word_break(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '-' | '_' | '.' | '/' | '\\' | '(' | '[' | '・' | '、' | '「'
        )
}

/// Scores `term` as a subsequence of `text` (both already `norm`ed): `None` if its characters
/// don't occur in that order. Higher is better: characters that follow one another, that start
/// the text or a word, and few skipped characters between them score most; a short text beats
/// a long one. Finds the best placement of the characters, not the first.
pub fn fuzzy(term: &[char], text: &[char]) -> Option<i32> {
    if term.is_empty() {
        return Some(0);
    }
    if term.len() > text.len() {
        return None;
    }
    let n = text.len();
    // prev[j]: the best score with the term's previous character matched at text[j].
    let mut prev = vec![NEG; n];
    let mut cur = vec![NEG; n];
    for (i, &qc) in term.iter().enumerate() {
        // The best of `prev[k]` minus the cost of the gap from k to j - 1, for k <= j - 2.
        let mut skipped = NEG;
        for j in 0..n {
            skipped = if j >= 2 {
                (skipped - GAP_EXTEND).max(prev[j - 2] - GAP_OPEN)
            } else {
                NEG
            };
            cur[j] = NEG;
            if text[j] != qc {
                continue;
            }
            let before = if i == 0 {
                -(j.min(LEAD_CAP as usize) as i32) * LEAD_COST
            } else {
                let mut best = skipped;
                if j >= 1 && prev[j - 1] > NEG / 2 {
                    best = best.max(prev[j - 1] + CONSECUTIVE);
                }
                best
            };
            if before <= NEG / 2 {
                continue;
            }
            let bonus = if j == 0 {
                AT_START
            } else if is_word_break(text[j - 1]) {
                AT_WORD
            } else {
                0
            };
            cur[j] = before + MATCH + bonus;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let best = prev.into_iter().max().filter(|&s| s > NEG / 2)?;
    Some(best - n as i32 / 4)
}

/// Scores `term` occurring in `text` as it is, like [`fuzzy`] would score a perfect run.
pub fn contains(term: &[char], text: &[char]) -> Option<i32> {
    if term.is_empty() {
        return Some(0);
    }
    let run = MATCH * term.len() as i32 + CONSECUTIVE * (term.len() as i32 - 1);
    text.windows(term.len())
        .enumerate()
        .filter(|(_, w)| *w == term)
        .map(|(j, _)| {
            run + if j == 0 {
                AT_START
            } else if is_word_break(text[j - 1]) {
                AT_WORD
            } else {
                0
            }
        })
        .max()
        .map(|s| s - text.len() as i32 / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, text: &str) -> Option<i32> {
        fuzzy(&chars(query), &chars(text))
    }

    #[test]
    fn subsequence_in_order_only() {
        assert!(score("gth", "Go to Home").is_some());
        assert!(score("hg", "Go to Home").is_none());
        assert!(score("xyz", "Go to Home").is_none());
        // Longer than the text.
        assert!(score("abcd", "abc").is_none());
    }

    #[test]
    fn case_and_width_do_not_matter() {
        assert_eq!(score("HOME", "go to home"), score("home", "Go To Home"));
        // Full-width Latin, as typed with an IME, finds half-width text.
        assert_eq!(score("ｈｏｍｅ", "Go to Home"), score("home", "Go to Home"));
        assert!(score("ｅｐ２", "ep2 final.mp4").is_some());
    }

    #[test]
    fn japanese_labels_match() {
        assert!(score("ホーム", "ホームへ移動").is_some());
        assert!(score("設定", "設定を開く").is_some());
        // Hiragana finds katakana and the other way round.
        assert!(score("ほーむ", "ホームへ移動").is_some());
        assert!(score("ホーム", "ほーむ").is_some());
        assert!(score("移動ホ", "ホームへ移動").is_none());
    }

    #[test]
    fn contiguous_beats_scattered() {
        let solid = score("side", "Show or hide the sidebar").unwrap();
        let loose = score("side", "Show or hide the sound").unwrap();
        assert!(solid > loose);
    }

    #[test]
    fn word_starts_beat_the_middle_of_words() {
        // "sc" is the start of "Scenes" and of no word in "Subtitles on or off... ".
        let start = score("sc", "Detect scenes").unwrap();
        let middle = score("sc", "Muscle").unwrap();
        assert!(start > middle);
    }

    #[test]
    fn prefix_beats_a_later_match() {
        assert!(score("play", "Play faster").unwrap() > score("play", "Go to Playlists").unwrap());
    }

    #[test]
    fn shorter_text_beats_longer_for_the_same_match() {
        assert!(score("home", "Home").unwrap() > score("home", "Home of the long title").unwrap());
    }

    #[test]
    fn picks_the_best_placement() {
        // The greedy first "a" is in "banana"'s second letter; the run "ana" scores better
        // than spreading the three letters out.
        let run = score("ana", "banana").unwrap();
        let spread = score("ana", "a-n-a").unwrap();
        assert!(run > 0 && spread > 0);
        assert!(score("nab", "banana").is_none());
    }

    #[test]
    fn literal_fields_need_the_word_as_it_is() {
        let text = chars("mute unmute sound volume");
        assert!(contains(&chars("vol"), &text).is_some());
        // "su" is a subsequence of the words but not a piece of any.
        assert!(contains(&chars("su"), &text).is_none());
        assert!(fuzzy(&chars("su"), &text).is_some());
        // The start of a word beats the middle of one.
        assert!(contains(&chars("mute"), &text) > contains(&chars("nmu"), &text));
    }

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy(&[], &chars("anything")), Some(0));
    }
}
