//! Mix list suggestions: groups of videos that share a word in their file names, found from
//! the names and folders the library already knows. Nothing here reads a file or lists a
//! folder, and nothing is stored: [`suggest`] is a pure function of the names it is given.
//!
//! A word is a run of letters in a file name (case ignored), or, for Japanese, a piece of 2 to
//! [`MAX_GRAM`] characters cut from a run of kanji or katakana, or a whole hiragana run. Words that say nothing about the content (extensions, numbers, dates, quality
//! and camera words, everyday words) are dropped.
//!
//! A suggestion is worth making only if the folders do not already say it. In each folder a
//! word that is in more than [`BROAD_SHARE`] of the folder's files describes that folder, so it
//! does not count there. What remains is offered when it crosses folders (two or more, none
//! holding [`CONCENTRATED_SHARE`] or more of the group) or sits inside one folder as a small
//! part of it. A group has [`MIN_FILES`] to [`MAX_FILES`] videos, at most [`MAX_SUGGESTIONS`]
//! groups are returned, and the choice is deterministic: the same names give the same groups
//! whatever order they arrive in.

use crate::{DbExt, KnownMedia, Library, Result, known_media};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A word in more than this share of a folder's files is that folder's own theme.
pub const BROAD_SHARE: f64 = 0.3;
/// Fewest videos in a suggestion.
pub const MIN_FILES: usize = 5;
/// Most videos in a suggestion.
pub const MAX_FILES: usize = 50;
/// A group across folders is not offered when one folder holds this share of it or more.
pub const CONCENTRATED_SHARE: f64 = 0.7;
/// How many suggestions Home shows.
pub const MAX_SUGGESTIONS: usize = 3;
/// Two suggestions that share this fraction of the smaller one are the same idea.
pub const OVERLAP_SHARE: f64 = 0.5;
/// Longest piece cut from a run of kanji or katakana.
pub const MAX_GRAM: usize = 6;
/// Fewest characters in a Latin word, and in a Japanese one.
const MIN_LATIN: usize = 3;
const MIN_JAPANESE: usize = 2;
/// A hiragana run longer than this is a sentence, not a word.
const MAX_HIRAGANA_WORD: usize = 8;
/// Slack for comparing a count with a share, so exactly 30% counts as 30%.
const EDGE: f64 = 1e-9;
/// The size of a suggestion that is the most comfortable, for the score.
const IDEAL_FILES: f64 = 15.0;

/// One video as the suggestion sees it: the folder it is in, and its file name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MixFile<'a> {
    pub folder: &'a str,
    pub name: &'a str,
}

/// A suggested group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mix {
    /// The word in lower case: what a dismissal remembers.
    pub key: String,
    /// The word as the files spell it most often.
    pub label: String,
    /// Indices into the slice given to [`suggest`], in folder and name order.
    pub members: Vec<usize>,
}

impl Library {
    /// Every video the library knows a path for (watched, or remembered for a playlist or the
    /// favorites), once, at the path it was seen at last. Reads the database only.
    pub fn known_videos(&self) -> Result<Vec<KnownMedia>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare_cached(concat!(
                known_media_select!(kinds: "m.kind = 0"),
                " ORDER BY m.id"
            ))
            .db()?;
        known_media(&mut stmt, [])
    }
}

/// Groups of videos that share a word, best first. `dismissed` holds keys the user does not
/// want to see again. See the module notes for the rules.
pub fn suggest(files: &[MixFile<'_>], dismissed: &BTreeSet<String>) -> Vec<Mix> {
    if files.len() < MIN_FILES {
        return Vec::new();
    }
    // A fixed order, so nothing below depends on how the caller sorted the names.
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by(|&a, &b| {
        (files[a].folder, files[a].name, a).cmp(&(files[b].folder, files[b].name, b))
    });
    let mut folder_ids: HashMap<&str, usize> = HashMap::new();
    let mut folder_sizes: Vec<usize> = Vec::new();
    let folder_of: Vec<usize> = order
        .iter()
        .map(|&i| {
            let id = *folder_ids.entry(files[i].folder).or_insert_with(|| {
                folder_sizes.push(0);
                folder_sizes.len() - 1
            });
            folder_sizes[id] += 1;
            id
        })
        .collect();

    let mut postings: HashMap<String, Vec<u32>> = HashMap::new();
    for (pos, &i) in order.iter().enumerate() {
        for word in words(files[i].name) {
            if !is_dismissed(&word.key, dismissed) {
                postings.entry(word.key).or_default().push(pos as u32);
            }
        }
    }

    let total = order.len();
    let mut candidates: HashMap<Vec<u32>, Candidate> = HashMap::new();
    for (key, hits) in postings {
        if hits.len() < MIN_FILES {
            continue;
        }
        for c in candidates_of(&key, &hits, &folder_of, &folder_sizes, total) {
            // The same files under several pieces of one run: the longest piece names them best.
            match candidates.get_mut(&c.members) {
                Some(old) if better_name(&c.key, &old.key) => *old = c,
                Some(_) => {}
                None => {
                    candidates.insert(c.members.clone(), c);
                }
            }
        }
    }
    let mut ranked: Vec<Candidate> = candidates.into_values().collect();
    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.members.cmp(&b.members))
    });

    let mut chosen: Vec<Candidate> = Vec::new();
    for c in ranked {
        if chosen.len() == MAX_SUGGESTIONS {
            break;
        }
        if chosen.iter().all(|p| !overlaps(&p.members, &c.members)) {
            chosen.push(c);
        }
    }
    chosen
        .into_iter()
        .map(|c| Mix {
            label: label_of(
                &c.key,
                c.members.iter().map(|&p| files[order[p as usize]].name),
            ),
            key: c.key,
            members: c.members.iter().map(|&p| order[p as usize]).collect(),
        })
        .collect()
}

/// A dismissed word hides itself, and the Japanese pieces that contain it or are part of it, so
/// dismissing "京都旅行" does not bring back "京都" the next moment.
fn is_dismissed(key: &str, dismissed: &BTreeSet<String>) -> bool {
    dismissed.contains(key)
        || (!key.is_ascii()
            && dismissed
                .iter()
                .any(|d| !d.is_ascii() && (d.contains(key) || key.contains(d.as_str()))))
}

struct Candidate {
    key: String,
    /// Positions in the canonical order, ascending.
    members: Vec<u32>,
    score: f64,
}

/// A longer word names the same files better; equal lengths go alphabetically.
fn better_name(new: &str, old: &str) -> bool {
    let (n, o) = (new.chars().count(), old.chars().count());
    n > o || (n == o && new < old)
}

/// The groups a word makes, after the folders' own themes are taken out.
fn candidates_of(
    key: &str,
    hits: &[u32],
    folder_of: &[usize],
    folder_sizes: &[usize],
    total: usize,
) -> Vec<Candidate> {
    let mut by_folder: Vec<(usize, Vec<u32>)> = Vec::new();
    for &h in hits {
        let f = folder_of[h as usize];
        match by_folder.iter_mut().find(|(id, _)| *id == f) {
            Some((_, v)) => v.push(h),
            None => by_folder.push((f, vec![h])),
        }
    }
    by_folder.retain(|(f, v)| v.len() as f64 <= BROAD_SHARE * folder_sizes[*f] as f64 + EDGE);
    let specificity = if total > 1 {
        (1.0 - (hits.len() as f64).ln() / (total as f64).ln()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut out = Vec::new();
    let mut make = |members: Vec<u32>, folders: usize| {
        if !(MIN_FILES..=MAX_FILES).contains(&members.len()) {
            return;
        }
        let diversity = if folders > 1 {
            (folders.min(6) - 1) as f64 / 5.0
        } else {
            0.0
        };
        let fit = {
            let z = (members.len() as f64 / IDEAL_FILES).ln() / 0.8;
            (-0.5 * z * z).exp()
        };
        out.push(Candidate {
            key: key.to_owned(),
            members,
            score: 0.4 * fit + 0.35 * diversity + 0.25 * specificity,
        });
    };
    if by_folder.len() >= 2 {
        let kept: usize = by_folder.iter().map(|(_, v)| v.len()).sum();
        let biggest = by_folder.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
        if (biggest as f64) + EDGE < CONCENTRATED_SHARE * kept as f64 {
            let mut members: Vec<u32> = by_folder.iter().flat_map(|(_, v)| v.clone()).collect();
            members.sort_unstable();
            make(members, by_folder.len());
        }
    }
    for (_, v) in by_folder {
        make(v, 1);
    }
    out
}

/// Whether two ascending lists share at least [`OVERLAP_SHARE`] of the smaller one.
fn overlaps(a: &[u32], b: &[u32]) -> bool {
    let (mut i, mut j, mut shared) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
        }
    }
    shared as f64 >= OVERLAP_SHARE * a.len().min(b.len()) as f64
}

/// The spelling of `key` the names use most (ties go to the smaller text).
fn label_of<'a>(key: &str, names: impl Iterator<Item = &'a str>) -> String {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for name in names {
        for word in words(name) {
            if word.key == key {
                *seen.entry(word.label).or_default() += 1;
            }
        }
    }
    seen.into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        .map(|(label, _)| label)
        .unwrap_or_else(|| key.to_owned())
}

/// A word of a file name: lower case for matching, and as spelled for showing.
struct Word {
    key: String,
    label: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Alpha,
    Digit,
    Han,
    Hiragana,
    Katakana,
    Other,
}

/// The name without its extension.
fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => name,
    }
}

fn classify(c: char) -> Class {
    match c as u32 {
        0x3005 | 0x3006 | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => Class::Han,
        0x20000..=0x2FA1F => Class::Han,
        0x3041..=0x309F => Class::Hiragana,
        // The middle dot is a separator; the long vowel mark belongs to katakana.
        0x30FB => Class::Other,
        0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => Class::Katakana,
        _ if c.is_alphabetic() => Class::Alpha,
        _ if c.is_numeric() => Class::Digit,
        _ => Class::Other,
    }
}

/// Full-width ASCII folded to ASCII, and a kana followed by a combining dakuten (how macOS
/// stores file names) joined into the single character.
fn fold(text: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    for c in text.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            0x3000 => ' ',
            _ => c,
        };
        if matches!(c, '\u{3099}' | '\u{309A}')
            && let Some(last) = out.last_mut()
            && let Some(joined) = join_mark(*last, c == '\u{309A}')
        {
            *last = joined;
            continue;
        }
        out.push(c);
    }
    out
}

/// `base` with a dakuten (or handakuten) mark, if kana has such a character.
fn join_mark(base: char, semi: bool) -> Option<char> {
    let b = base as u32;
    let (kata, h) = match b {
        0x30A1..=0x30F6 => (true, b - 0x60),
        _ => (false, b),
    };
    let voiced = match h {
        0x304B..=0x3062 if h % 2 == 1 => h + 1,
        0x3064..=0x3068 if h % 2 == 0 => h + 1,
        0x306F | 0x3072 | 0x3075 | 0x3078 | 0x307B => h + if semi { 2 } else { 1 },
        0x3046 if !semi => 0x3094,
        _ => return None,
    };
    if semi && !matches!(h, 0x306F | 0x3072 | 0x3075 | 0x3078 | 0x307B) {
        return None;
    }
    char::from_u32(if kata { voiced + 0x60 } else { voiced })
}

/// The words of one file name, each once.
fn words(name: &str) -> Vec<Word> {
    let chars = fold(stem(name));
    let mut out: Vec<Word> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |label: String, key: String, out: &mut Vec<Word>| {
        if seen.insert(key.clone()) {
            out.push(Word { key, label });
        }
    };
    let mut start = 0;
    while start < chars.len() {
        let class = classify(chars[start]);
        let mut end = start + 1;
        while end < chars.len() && classify(chars[end]) == class {
            end += 1;
        }
        let run = &chars[start..end];
        let lower = |s: &[char]| -> String { s.iter().flat_map(|c| c.to_lowercase()).collect() };
        match class {
            Class::Alpha if run.len() >= MIN_LATIN => {
                let key = lower(run);
                if !LATIN_STOP.contains(&key.as_str()) {
                    push(run.iter().collect(), key, &mut out);
                }
            }
            Class::Han | Class::Katakana if run.len() >= MIN_JAPANESE => {
                for from in 0..run.len() {
                    for len in MIN_JAPANESE..=MAX_GRAM.min(run.len() - from) {
                        let piece: String = run[from..from + len].iter().collect();
                        if !JAPANESE_STOP.iter().any(|s| s.contains(piece.as_str())) {
                            push(piece.clone(), piece, &mut out);
                        }
                    }
                }
            }
            Class::Hiragana if (MIN_JAPANESE..=MAX_HIRAGANA_WORD).contains(&run.len()) => {
                let piece: String = run.iter().collect();
                if !JAPANESE_STOP.contains(&piece.as_str()) {
                    push(piece.clone(), piece, &mut out);
                }
            }
            _ => {}
        }
        start = end;
    }
    out
}

/// Words that say nothing about what a video is: formats, quality, camera and editor names,
/// numbering, months and days, and everyday English.
const LATIN_STOP: &[&str] = &[
    // quality and format
    "hd",
    "fhd",
    "uhd",
    "hdr",
    "sdr",
    "final",
    "copy",
    "remux",
    "bluray",
    "bdrip",
    "webrip",
    "web",
    "hevc",
    "avc",
    "fps",
    "mbps",
    "kbps",
    "bit",
    "bits",
    "mp4",
    "mkv",
    "avi",
    "mov",
    "wmv",
    "flv",
    "webm",
    "mts",
    "m2ts",
    "mpg",
    "mpeg",
    "m4v",
    "ogv",
    "dvd",
    "x264",
    "x265",
    "h264",
    "h265",
    "aac",
    "ac3",
    "dts",
    "stereo",
    "hdtv",
    "uncut",
    "subbed",
    "dubbed",
    // cameras, phones and editors
    "img",
    "dsc",
    "dscn",
    "dscf",
    "mvi",
    "gopr",
    "gopro",
    "vid",
    "pxl",
    "mah",
    "cimg",
    "mov",
    "screen",
    "recording",
    "record",
    "capture",
    "captured",
    "untitled",
    "edit",
    "edited",
    "trim",
    "trimmed",
    "render",
    "export",
    "exported",
    "output",
    "original",
    "sample",
    "test",
    "temp",
    "tmp",
    "backup",
    "raw",
    "low",
    "high",
    "best",
    "fixed",
    "converted",
    "compressed",
    // numbering
    "part",
    "episode",
    "chapter",
    "scene",
    "clip",
    "clips",
    "vol",
    "take",
    "file",
    "files",
    "track",
    "disc",
    "disk",
    "video",
    "videos",
    "movie",
    "movies",
    "season",
    "number",
    // time
    "january",
    "february",
    "march",
    "april",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "jan",
    "feb",
    "mar",
    "apr",
    "may",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "dec",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "mon",
    "tue",
    "wed",
    "thu",
    "fri",
    "sat",
    "sun",
    // everyday words
    "the",
    "and",
    "for",
    "with",
    "from",
    "this",
    "that",
    "you",
    "your",
    "are",
    "was",
    "were",
    "not",
    "but",
    "all",
    "out",
    "off",
    "one",
    "two",
    "its",
    "has",
    "have",
    "his",
    "her",
    "she",
    "him",
    "our",
    "how",
    "why",
    "what",
    "who",
    "when",
    "where",
    "can",
    "get",
    "got",
    "new",
    "old",
    "more",
    "most",
    "very",
    "just",
    "into",
    "over",
    "under",
    "after",
    "before",
    "about",
    "don",
    "isn",
    "won",
    "didn",
    "aren",
    "wasn",
    "doesn",
    "let",
    "now",
    "then",
    "than",
    "too",
];

/// The same for Japanese. Any piece cut from one of these is dropped too.
const JAPANESE_STOP: &[&str] = &[
    "これ",
    "それ",
    "あれ",
    "ため",
    "など",
    "から",
    "まで",
    "です",
    "ます",
    "する",
    "した",
    "して",
    "いる",
    "ある",
    "こと",
    "もの",
    "ところ",
    "ので",
    "のに",
    "でも",
    "けど",
    "って",
    "という",
    "ように",
    "そして",
    "動画",
    "映像",
    "撮影",
    "録画",
    "画面",
    "保存",
    "編集",
    "完成",
    "最終",
    "最新",
    "無題",
    "圧縮",
    "変換",
    "ビデオ",
    "ムービー",
    "コピー",
    "ファイル",
    "フォルダ",
    "データ",
    "バックアップ",
    "テスト",
    "サンプル",
    "スクリーン",
    "キャプチャ",
    "レコーディング",
    "エクスポート",
    "オリジナル",
];

#[cfg(test)]
mod tests;
