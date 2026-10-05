//! Mix list suggestions: groups of videos that share a word in their file names, found from
//! the names and folders the library already knows. Nothing here reads a file or lists a
//! folder, and nothing is stored: [`suggest`] is a pure function of the names it is given.
//!
//! A word is a run of letters in a file name (case ignored), or, for Japanese, a piece of 2 to
//! [`MAX_GRAM`] characters cut from a run of kanji or katakana, or a whole hiragana run. Words that say nothing about the content (extensions, numbers, dates, quality
//! and camera words, everyday words) are dropped.
//!
//! A suggestion is worth making only if the folders do not already say it. In a folder of
//! [`BROAD_MIN_FOLDER`] files or more, a word that is in more than [`BROAD_SHARE`] of the
//! folder's files describes that folder, so it does not count there; a smaller folder has no
//! theme to speak of, so its files always count. What remains is offered when it crosses
//! folders (two or more, none holding [`CONCENTRATED_SHARE`] or more of the group) or sits
//! inside one folder as a small part of it (never the better part of a small folder). A group
//! has [`MIN_FILES`] to [`MAX_FILES`] videos (a word that crosses folders with more files than
//! that is cut down to a sample taken from every folder in turn). At most [`MAX_SUGGESTIONS`]
//! groups are returned, best first, each next one chosen to differ from the ones before it, and
//! the choice is deterministic: the same names give the same groups whatever order they arrive
//! in.

use crate::{DbExt, KnownMedia, Library, Result, known_media};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A word in more than this share of a folder's files is that folder's own theme.
pub const BROAD_SHARE: f64 = 0.3;
/// The share above only applies to folders with at least this many files.
pub const BROAD_MIN_FOLDER: usize = 10;
/// Inside a folder smaller than [`BROAD_MIN_FOLDER`], a group may be at most this share of it.
pub const SMALL_FOLDER_SHARE: f64 = 0.5;
/// Fewest videos in a suggestion.
pub const MIN_FILES: usize = 4;
/// Most videos in a suggestion.
pub const MAX_FILES: usize = 50;
/// A group across folders is not offered when one folder holds this share of it or more.
pub const CONCENTRATED_SHARE: f64 = 0.7;
/// How many suggestions are returned: the pool the page and Home choose from (see [`rotate`]).
pub const MAX_SUGGESTIONS: usize = 50;
/// How much a candidate's overlap with a suggestion already chosen counts against it, in the
/// order of the page (a share of 1 takes this much off its score).
const SIMILARITY_COST: f64 = 0.6;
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
#[derive(Debug, Clone, PartialEq)]
pub struct Mix {
    /// The word in lower case: what a dismissal remembers.
    pub key: String,
    /// The word as the files spell it most often.
    pub label: String,
    /// Indices into the slice given to [`suggest`], in folder and name order.
    pub members: Vec<usize>,
    /// How good a suggestion it is, 0 to 1 (what the ranking and [`rotate`] go by).
    pub score: f64,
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
    let chosen = diverse(ranked, MAX_SUGGESTIONS);
    chosen
        .into_iter()
        .map(|c| Mix {
            label: label_of(
                &c.key,
                c.members.iter().map(|&p| files[order[p as usize]].name),
            ),
            key: c.key,
            members: c.members.iter().map(|&p| order[p as usize]).collect(),
            score: c.score,
        })
        .collect()
}

/// Two picks of one view that hold this share of the smaller one or more are kept apart when
/// the pool allows (see [`rotate`]).
const VIEW_OVERLAP: f64 = 0.25;
/// What a word shown the last time weighs, against a word that was not.
const SEEN_WEIGHT: f64 = 0.2;

/// The pool `groups` (from [`suggest`], best first) in the order a view should show it, for
/// `seed`: a weighted shuffle without repeats, so higher scores come first more often but any
/// group can come early. `sharpness` is the power the score is raised to for its weight (3 favours
/// the best, 1 is gentle, 0 is a plain shuffle). `last` holds the words of the set shown the
/// time before: they weigh less, and the first `last.len()` are never exactly that set while
/// the pool has another group. Groups that nearly repeat an earlier pick of the view
/// ([`VIEW_OVERLAP`]) are moved behind the others. The same pool and seed always give the same
/// order, and a group's place does not depend on which other groups are in the pool beyond
/// their weights, so dropping one group does not reshuffle the rest.
pub fn rotate(groups: Vec<Mix>, seed: u64, sharpness: f64, last: &[String]) -> Vec<Mix> {
    let mut keyed: Vec<(f64, Mix)> = groups
        .into_iter()
        .map(|g| {
            let mut weight = g.score.max(0.02).powf(sharpness);
            if last.contains(&g.key) {
                weight *= SEEN_WEIGHT;
            }
            let draw = unit(mix64(seed ^ fnv(&g.key)));
            (draw.ln() / weight, g)
        })
        .collect();
    // Larger keys first (they are negative): the first of the weighted draws.
    keyed.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.key.cmp(&b.1.key)));
    let mut picked: Vec<(Vec<u32>, Mix)> = Vec::new();
    let mut deferred: Vec<Mix> = Vec::new();
    for (_, g) in keyed {
        let mut sorted: Vec<u32> = g.members.iter().map(|&m| m as u32).collect();
        sorted.sort_unstable();
        if picked
            .iter()
            .any(|(p, _)| overlap_share(p, &sorted) >= VIEW_OVERLAP)
        {
            deferred.push(g);
        } else {
            picked.push((sorted, g));
        }
    }
    let mut out: Vec<Mix> = picked.into_iter().map(|(_, g)| g).collect();
    out.extend(deferred);
    let n = last.len();
    if n > 0 && out.len() > n && out[..n].iter().all(|g| last.contains(&g.key)) {
        out.swap(0, n);
    }
    out
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// A number in the open range 0 to 1.
fn unit(x: u64) -> f64 {
    ((x >> 11) as f64 + 0.5) / (1u64 << 53) as f64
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

/// The first `limit` of `ranked` (best first) with each pick chosen for its score minus how much
/// it repeats what was picked before. A candidate that overlaps a pick by [`OVERLAP_SHARE`] or
/// more is the same idea and is never picked.
fn diverse(ranked: Vec<Candidate>, limit: usize) -> Vec<Candidate> {
    let mut left: Vec<(Candidate, f64)> = ranked.into_iter().map(|c| (c, 0.0)).collect();
    let mut chosen: Vec<Candidate> = Vec::new();
    while chosen.len() < limit && !left.is_empty() {
        // `left` stays in rank order, so the first of equals is the better ranked one.
        let mut best = 0;
        for i in 1..left.len() {
            let value = |(c, seen): &(Candidate, f64)| c.score - SIMILARITY_COST * seen;
            if value(&left[i]) > value(&left[best]) {
                best = i;
            }
        }
        let (pick, _) = left.remove(best);
        left.retain_mut(|(c, seen)| {
            let share = overlap_share(&pick.members, &c.members);
            *seen = seen.max(share);
            share < OVERLAP_SHARE
        });
        chosen.push(pick);
    }
    chosen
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
    by_folder.retain(|(f, v)| {
        folder_sizes[*f] < BROAD_MIN_FOLDER
            || v.len() as f64 <= BROAD_SHARE * folder_sizes[*f] as f64 + EDGE
    });
    let specificity = if total > 1 {
        (1.0 - (hits.len() as f64).ln() / (total as f64).ln()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut out = Vec::new();
    let mut make = |members: Vec<u32>, folders: usize| {
        if members.len() < MIN_FILES {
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
            let mut members: Vec<u32> = if kept > MAX_FILES {
                sample(&by_folder)
            } else {
                by_folder.iter().flat_map(|(_, v)| v.clone()).collect()
            };
            members.sort_unstable();
            make(members, by_folder.len());
        }
    }
    for (f, v) in by_folder {
        let size = folder_sizes[f];
        // Inside a folder: a small part of a big one, or half of a small one at most.
        if v.len() <= MAX_FILES
            && (size >= BROAD_MIN_FOLDER
                || v.len() as f64 <= SMALL_FOLDER_SHARE * size as f64 + EDGE)
        {
            make(v, 1);
        }
    }
    out
}

/// [`MAX_FILES`] of the files of several folders, taking one from each folder in turn (the
/// folders in the order of their first file), so every folder keeps a place.
fn sample(by_folder: &[(usize, Vec<u32>)]) -> Vec<u32> {
    let mut out = Vec::with_capacity(MAX_FILES);
    let mut round = 0;
    while out.len() < MAX_FILES {
        let mut any = false;
        for (_, v) in by_folder {
            if let Some(&h) = v.get(round)
                && out.len() < MAX_FILES
            {
                out.push(h);
                any = true;
            }
        }
        if !any {
            break;
        }
        round += 1;
    }
    out
}

/// How much of the smaller of two ascending lists the other one holds.
fn overlap_share(a: &[u32], b: &[u32]) -> f64 {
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
    shared as f64 / a.len().min(b.len()).max(1) as f64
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
    "avi",
    "mov",
    "wmv",
    "flv",
    "mts",
    "mpg",
    "mpeg",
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
