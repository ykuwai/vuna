//! What a song is called when its tags do not say: a guess at its artist and title from its
//! file name, for searching LRCLIB ([`crate::lrclib::Search`]), and the names that are not a
//! song's (a camera's or a recorder's file, a date, a number, an id, "Track 01").
//!
//! Everything here is string work on one name: no file is read, nothing is asked of anyone.
//! Full-width letters and digits and half-width katakana are folded first ([`fold_width`]), so
//! `ＹＯＡＳＯＢＩ` and `ﾖﾙﾆｶｹﾙ` read as `YOASOBI` and `ヨルニカケル`.

/// What a file name says of the song in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Guess {
    /// Not a song's name: a recording's, a camera's, a date, a number, an id, "Track 01".
    NotSong,
    Song {
        /// When the name gave one ("Artist - Title", "Title / Artist", `Artist「Title」`).
        artist: Option<String>,
        title: String,
    },
}

impl Guess {
    /// The free text a search sends: the artist and the title, or the title alone.
    pub fn query(&self) -> Option<String> {
        match self {
            Guess::NotSong => None,
            Guess::Song {
                artist: Some(a),
                title,
            } => Some(format!("{a} {title}")),
            Guess::Song {
                artist: None,
                title,
            } => Some(title.clone()),
        }
    }
}

/// Folds full-width ASCII to ASCII, the ideographic space to a space and half-width katakana
/// (with their voicing marks) to full-width ones.
pub fn fold_width(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let u = c as u32;
        match u {
            0xFF01..=0xFF5E => out.push(char::from_u32(u - 0xFEE0).unwrap_or(c)),
            0x3000 => out.push(' '),
            0xFF61..=0xFF9F => {
                let base = HALF_KANA[(u - 0xFF61) as usize];
                let next = chars.peek().copied();
                let voiced = match next {
                    Some('\u{FF9E}') => voice(base, 1),
                    Some('\u{FF9F}') => voice(base, 2),
                    _ => None,
                };
                match voiced {
                    Some(v) => {
                        chars.next();
                        out.push(v);
                    }
                    None => out.push(base),
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// U+FF61..=U+FF9F as full-width characters.
const HALF_KANA: [char; 63] = [
    '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー',
    'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ',
    'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ',
    'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン', '゛', '゜',
];

/// `base` with a voicing mark (1 dakuten, 2 handakuten), when it takes one.
fn voice(base: char, mark: u32) -> Option<char> {
    let u = base as u32;
    let kakko = "カキクケコサシスセソタチツテト".contains(base);
    let hahi = "ハヒフヘホ".contains(base);
    match mark {
        1 if kakko || hahi => char::from_u32(u + 1),
        1 if base == 'ウ' => Some('ヴ'),
        2 if hahi => char::from_u32(u + 2),
        _ => None,
    }
}

/// The starts of the names cameras, phones and recorders give their files. Such a name is not
/// a song's when what follows is numbers, dates and short codes only ("IMG_1234",
/// "VID-20230501-WA0001", "New Recording 12", "Track 01", "録音 2023-05-01").
const MACHINE_PREFIXES: &[&str] = &[
    "new recording",
    "screen recording",
    "voice memo",
    "voice recorder",
    "voice recording",
    "whatsapp audio",
    "audio track",
    "audio recording",
    "recording",
    "voice",
    "audio",
    "sound",
    "track",
    "trk",
    "img",
    "dsc",
    "dscn",
    "dscf",
    "mvi",
    "mov",
    "vid",
    "pxl",
    "rec",
    "aud",
    "ptt",
    "dji",
    "gopr",
    "zoom",
    "clip",
    "memo",
    "untitled",
    "unknown",
    "名称未設定",
    "新規録音",
    "ボイスメモ",
    "録音",
    "音声",
    "トラック",
    "無題",
];

/// Words of recordings that are no songs: a meeting, a call, a lecture, a memo. With a date or a
/// time anywhere in a name ("2023-05-01 録音", "20230501 会議メモ", "Meeting 2023-05-01"), the
/// name is a recording's. Latin ones are whole words ("Memories" is not "memo").
const RECORDING_WORDS: &[&str] = &[
    "recording",
    "recorded",
    "rec",
    "memo",
    "memos",
    "voice",
    "voicemail",
    "dictation",
    "meeting",
    "call",
    "interview",
    "lecture",
    "class",
    "seminar",
    "webinar",
    "conference",
    "note",
    "notes",
    "zoom",
];

/// The same in Japanese, found anywhere in a name ("会議メモ").
const RECORDING_TEXT: &[&str] = &[
    "録音",
    "会議",
    "議事録",
    "メモ",
    "打ち合わせ",
    "打合せ",
    "ミーティング",
    "面談",
    "面接",
    "通話",
    "電話",
    "講義",
    "授業",
    "音声",
    "ボイス",
    "インタビュー",
    "取材",
    "セミナー",
    "説明会",
    "商談",
    "定例",
];

/// What the dates and times in a name look like.
#[derive(Default)]
struct Stamps {
    /// A date (2023-05-01, 2023.5.1, 01/05/2023, 20230501, 5月1日, 2023年) or a time with its
    /// seconds (10:32:11, 10.32.11, 103211).
    stamp: bool,
    /// A time of hours and minutes (10:32), which a title may be ("12:51").
    clock: bool,
}

/// Finds the dates and times in `s`: runs of digits joined by one `-`, `.`, `/` or `:` each.
fn stamps(s: &str) -> Stamps {
    let chars: Vec<char> = s.chars().collect();
    let mut found = Stamps::default();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut groups: Vec<usize> = Vec::new();
        let mut seps: Vec<char> = Vec::new();
        let mut j = i;
        loop {
            let start = j;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            groups.push(j - start);
            match (chars.get(j), chars.get(j + 1)) {
                (Some(&sep @ ('-' | '.' | '/' | ':')), Some(next)) if next.is_ascii_digit() => {
                    seps.push(sep);
                    j += 1;
                }
                _ => break,
            }
        }
        let long = groups.iter().any(|&g| g >= 6);
        let date = groups.len() >= 3
            && groups[..3].iter().all(|&g| (1..=4).contains(&g))
            && (groups[0] == 4 || groups[2] == 4);
        let seconds = groups.len() >= 3
            && groups[..3] == [2, 2, 2]
            && seps[..2]
                .iter()
                .all(|&c| c == seps[0] && matches!(c, ':' | '.'));
        let kanji = matches!(chars.get(j), Some('年' | '月' | '日'));
        if long || date || seconds || kanji {
            found.stamp = true;
        } else if groups.len() >= 2 && seps[0] == ':' && groups[0] <= 2 && groups[1] == 2 {
            found.clock = true;
        }
        i = j;
    }
    found
}

/// Whether `lower` (folded, in lower case) is a recording's name: a date or a time with a word
/// of a recording ([`RECORDING_WORDS`], [`RECORDING_TEXT`]) anywhere in it.
fn is_recording_name(lower: &str) -> bool {
    let at = stamps(lower);
    if !(at.stamp || at.clock) {
        return false;
    }
    lower
        .split(|c: char| !c.is_alphabetic() || !c.is_ascii())
        .any(|w| RECORDING_WORDS.contains(&w))
        || RECORDING_TEXT.iter().any(|t| lower.contains(t))
}

/// What follows the start of a camera's, a phone's or a recorder's name in `lower`
/// ([`MACHINE_PREFIXES`]), when that is all numbers and short codes ("IMG_1234" → " 1234").
fn machine_rest(lower: &str) -> Option<(&'static str, &str)> {
    MACHINE_PREFIXES.iter().find_map(|prefix| {
        let rest = lower.strip_prefix(prefix)?;
        let boundary = rest.chars().next().is_none_or(|c| !c.is_alphabetic());
        // What follows has no word longer than two letters ("WA0001", "(3)").
        let short_codes = rest
            .split(|c: char| !c.is_alphabetic())
            .all(|run| run.chars().count() <= 2);
        (boundary && short_codes).then_some((*prefix, rest))
    })
}

/// A hex id (a UUID, a hash) with digits in it.
fn is_hex_id(lower: &str) -> bool {
    let compact: String = lower
        .chars()
        .filter(|c| !matches!(c, '-' | ' ' | '.' | '{' | '}'))
        .collect();
    compact.len() >= 12
        && compact.chars().all(|c| c.is_ascii_hexdigit())
        && compact.chars().any(|c| c.is_ascii_digit())
}

/// `name` folded, `_` made a space, trimmed and in lower case.
fn lowered(name: &str) -> String {
    fold_width(name).replace('_', " ").trim().to_lowercase()
}

/// Whether `name` (a file name without its extension, or a tag) is clearly not a song's:
/// nothing in it but numbers, dates, times and separators; a hex id; a camera's, a phone's or a
/// recorder's name ([`MACHINE_PREFIXES`]); a date or a time with a word of a recording
/// ("2023-05-01 録音", "20230501 会議メモ"); fewer than two letters.
pub fn is_machine_name(name: &str) -> bool {
    let lower = lowered(name);
    if lower.is_empty() {
        return true;
    }
    machine_rest(&lower).is_some()
        || is_hex_id(&lower)
        || is_recording_name(&lower)
        || letter_weight(&lower) < 2
}

/// Whether a title or an artist from the tags is a camera's, a phone's or a recorder's name
/// rather than a song's or a singer's: a recorder's name with a number ("New Recording 3",
/// "IMG_1234", "REC_20230501_101010", "録音 2023-05-01") or alone when it is a phrase
/// ("New Recording", "ボイスメモ"), a hex id, a date ("2023-05-01"), or a date or a time with a
/// word of a recording. Unlike [`is_machine_name`], a number ("1979", "311") or a word
/// ("Zoom", "Voice") alone is a real name. Such a tag is never sent to LRCLIB.
pub fn is_junk_tag(tag: &str) -> bool {
    let lower = lowered(tag);
    if lower.is_empty() {
        return false;
    }
    if is_hex_id(&lower) || is_recording_name(&lower) {
        return true;
    }
    if letter_weight(&lower) < 2 && stamps(&lower).stamp {
        return true;
    }
    machine_rest(&lower).is_some_and(|(prefix, rest)| {
        let phrase = prefix.contains(' ') || !prefix.is_ascii();
        rest.chars().any(|c| c.is_ascii_digit()) || (phrase && rest.trim().is_empty())
    })
}

/// The letters of `s`, an ideograph or kana counting two (one is a word: 雪, 桜).
fn letter_weight(s: &str) -> usize {
    s.chars()
        .map(|c| {
            if !c.is_alphabetic() {
                0
            } else if (c as u32) < 0x2E80 {
                1
            } else {
                2
            }
        })
        .sum()
}

/// Tags that name nothing: "Unknown Artist", "<unknown>", "不明なアーティスト", and a numbering
/// word with a number ("Track 01", "トラック1"). A song tagged so is searched as if the tag were
/// missing. A tag that is a number alone ("1979", "22", "311") is a real name: songs and
/// artists are called so.
pub fn is_placeholder(tag: &str) -> bool {
    let t = fold_width(tag).trim().to_lowercase();
    const NAMES: &[&str] = &[
        "unknown",
        "<unknown>",
        "[unknown]",
        "unknown artist",
        "unknown title",
        "unknown album",
        "various artists",
        "no title",
        "untitled",
        "不明",
        "不明なアーティスト",
        "不明なアルバム",
        "不明なタイトル",
        "名称未設定",
    ];
    if t.is_empty() || NAMES.contains(&t.as_str()) {
        return true;
    }
    ["audio track", "track", "トラック"].iter().any(|word| {
        t.strip_prefix(word).is_some_and(|rest| {
            let rest = rest.trim_start_matches([' ', '-', '_', '#', '.']);
            !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
        })
    })
}

/// Words that make a bracket group noise wherever they are in it ("(Official Video)", "[MV]",
/// "(Lyrics)", "(Remastered 2009)"), and trailing words that are noise after a title.
const NOISE_WORDS: &[&str] = &[
    "official",
    "mv",
    "pv",
    "m/v",
    "lyric",
    "lyrics",
    "video",
    "audio",
    "hd",
    "hq",
    "4k",
    "1080p",
    "720p",
    "60fps",
    "visualizer",
    "visualiser",
    "remaster",
    "remastered",
    "cover",
    "karaoke",
    "subtitles",
    "subbed",
];

/// The same in Japanese (and Chinese subtitles), found anywhere in a group.
const NOISE_TEXT: &[&str] = &[
    "歌詞",
    "公式",
    "高音質",
    "フル",
    "歌ってみた",
    "字幕",
    "ミュージックビデオ",
    "ショート",
];

/// Words that are noise at the end of a title only next to a word of [`NOISE_WORDS`]
/// ("Official Music Video", "Full Audio").
const WEAK_NOISE: &[&str] = &[
    "music", "full", "version", "ver", "ver.", "the", "and", "with",
];

fn words_of(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '[' | ']' | '-' | '|'))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether the inside of a bracket group is noise: it says "official", "MV", "lyrics", 歌詞…
fn is_noise_group(inside: &str) -> bool {
    let lower = inside.to_lowercase();
    words_of(&lower)
        .iter()
        .any(|w| NOISE_WORDS.contains(&w.as_str()))
        || NOISE_TEXT.iter().any(|t| lower.contains(t))
}

fn is_feat(inside: &str) -> bool {
    let l = inside.trim().to_lowercase();
    ["feat.", "feat ", "ft.", "ft ", "featuring", "with "]
        .iter()
        .any(|p| l.starts_with(p))
}

/// The brackets a group can be in (full-width ones are folded first).
const PAIRS: &[(char, char)] = &[
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('【', '】'),
    ('〔', '〕'),
    ('〈', '〉'),
    ('《', '》'),
    ('≪', '≫'),
];

/// Takes the bracket groups that are noise or a "feat." out of `s`. A 【group】 that is not
/// noise usually names the singer (`【初音ミク】千本桜`): it is taken out too and returned.
fn strip_groups(s: &str) -> (String, Option<String>) {
    let mut out = String::with_capacity(s.len());
    let mut hint = None;
    let mut rest = s;
    'scan: while let Some((i, open)) = rest
        .char_indices()
        .find(|(_, c)| PAIRS.iter().any(|(o, _)| o == c))
    {
        let close = PAIRS
            .iter()
            .find(|(o, _)| *o == open)
            .map(|p| p.1)
            .unwrap_or(')');
        let after = &rest[i + open.len_utf8()..];
        let Some(j) = after.find(close) else {
            out.push_str(rest);
            rest = "";
            break 'scan;
        };
        let inside = &after[..j];
        out.push_str(&rest[..i]);
        let keep = !(is_noise_group(inside) || is_feat(inside) || inside.trim().is_empty());
        if open == '【' && keep {
            if hint.is_none() {
                hint = Some(inside.trim().to_owned());
            }
        } else if keep {
            out.push(open);
            out.push_str(inside);
            out.push(close);
        } else {
            out.push(' ');
        }
        rest = &after[j + close.len_utf8()..];
    }
    out.push_str(rest);
    (squash(&out), hint)
}

/// Runs of spaces made one, trimmed, and separators left dangling at either end taken off.
fn squash(s: &str) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    joined
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '-' | '–' | '—' | '|' | '/' | '~' | ',' | '・')
        })
        .to_owned()
}

/// Takes a run of noise words off the end of `s` ("… Official Music Video", "… 歌詞付き"), when
/// one of them is a strong one and something is left before it.
fn strip_trailing_noise(s: &str) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    let mut cut = words.len();
    let mut strong = false;
    while cut > 1 {
        let w = words[cut - 1].to_lowercase();
        let w = w.trim_matches(|c: char| matches!(c, '.' | '!' | ','));
        if NOISE_WORDS.contains(&w) || NOISE_TEXT.iter().any(|t| w.contains(t)) {
            strong = true;
        } else if !WEAK_NOISE.contains(&w) {
            break;
        }
        cut -= 1;
    }
    if strong {
        words[..cut].join(" ")
    } else {
        s.to_owned()
    }
}

/// Cuts "feat. X" (and "ft.", "featuring") off a name.
fn strip_feat(s: &str) -> String {
    let lower = s.to_lowercase();
    let at = [" feat. ", " feat ", " ft. ", " ft ", " featuring "]
        .iter()
        .filter_map(|p| lower.find(p))
        .min();
    match at {
        // The lower-case copy has the same byte offsets for the ASCII patterns found.
        Some(i) if s.is_char_boundary(i) => squash(&s[..i]),
        _ => s.to_owned(),
    }
}

fn is_number(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.len() <= 3 && t.chars().all(|c| c.is_ascii_digit())
}

/// Takes a track number off the start: "01 ", "01. ", "1. ", "1-03 ", "03.Title", "1) ",
/// "Track 03 - ". A number with no zero in front and only a space after is kept: it may be
/// the title's ("7 rings", "99 Luftballons").
fn strip_track_number(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut t = s;
    for word in ["track", "トラック", "tr."] {
        if lower.starts_with(word) {
            let after = &s[word.len()..];
            let digits = after
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .count();
            if digits > 0 {
                let rest = after.trim_start()[digits..].trim_start();
                if let Some(r) = rest.strip_prefix(['-', '.', ':']) {
                    t = r;
                } else {
                    t = rest;
                }
                return squash(t);
            }
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return s.to_owned();
    }
    let num = &t[..digits];
    let mut rest = &t[digits..];
    // Disc and track: "1-03 Title".
    if let Some(r) = rest.strip_prefix('-') {
        let d2 = r.chars().take_while(char::is_ascii_digit).count();
        if (1..=3).contains(&d2) && digits <= 2 && r[d2..].starts_with([' ', '.']) {
            rest = &r[d2..];
            let rest = rest.trim_start_matches(['.', ' ']);
            return if rest.is_empty() {
                s.to_owned()
            } else {
                squash(rest)
            };
        }
    }
    let spaced = rest.trim_start();
    let stripped = if let Some(r) = spaced.strip_prefix(['.', '-', ')', '_']) {
        // "3.14" is a number, not a track: a dot right before a digit is kept.
        if spaced.starts_with('.') && r.starts_with(|c: char| c.is_ascii_digit()) {
            None
        } else {
            Some(r)
        }
    } else if num.starts_with('0') && rest.starts_with(' ') {
        Some(spaced)
    } else {
        None
    };
    match stripped.map(str::trim) {
        Some(r) if !r.is_empty() => squash(r),
        _ => s.to_owned(),
    }
}

/// A title as LRCLIB's entries (and file names) dress it, plain: bracket noise ("(Official
/// Video)", "[MV]", "【歌詞付き】"), "feat. X" and trailing noise words taken off. Used on
/// candidates' names too, before they are compared.
pub fn clean_title(s: &str) -> String {
    let folded = fold_width(s);
    let (no_groups, _) = strip_groups(&folded);
    let t = strip_feat(&strip_trailing_noise(&no_groups));
    if t.is_empty() { squash(&folded) } else { t }
}

/// The separators of "Artist - Title".
const DASHES: &[&str] = &[" - ", " – ", " — ", " ‐ ", " − ", " -- "];

/// Guesses the song a file is from its name (`name` with or without its extension).
pub fn from_file_name(name: &str) -> Guess {
    let stem = strip_extension(name);
    // The slash of "Title / Artist": full-width, or ':' (a '/' typed in Finder is a ':' on disk).
    let slashed = stem.replace(['／', ':'], " / ");
    let s = squash(&fold_width(&slashed).replace('_', " "));
    if is_machine_name(&s) {
        return Guess::NotSong;
    }
    let s = strip_track_number(&s);
    // Artist「Title」 or Artist『Title』.
    for (open, close) in [('「', '」'), ('『', '』')] {
        if let (Some(i), Some(j)) = (s.find(open), s.rfind(close))
            && i < j
        {
            let title = clean_title(&s[i + open.len_utf8()..j]);
            let (before, hint) = strip_groups(&s[..i]);
            let artist = Some(strip_feat(&strip_trailing_noise(&before)))
                .filter(|a| !a.is_empty() && !is_machine_name(a))
                .or(hint);
            return finish(artist, title);
        }
    }
    let (s, hint) = strip_groups(&s);
    let s = strip_trailing_noise(&s);
    // "Artist - Title", "Artist - Album - 03 - Title".
    let mut parts: Vec<String> = vec![s.clone()];
    for dash in DASHES {
        if s.contains(dash) {
            parts = s
                .split(dash)
                .map(squash)
                .filter(|p| !p.is_empty())
                .collect();
            break;
        }
    }
    if parts.len() >= 2 {
        let artist = strip_feat(&parts[0]);
        let title = match parts.iter().skip(1).position(|p| is_number(p)) {
            Some(k) if k + 2 < parts.len() => parts[k + 2..].join(" - "),
            _ => parts[1..].join(" - "),
        };
        let title = strip_feat(&strip_track_number(&title));
        if is_number(&artist) {
            return finish(hint, title);
        }
        return finish(Some(artist), title);
    }
    // "Title / Artist".
    if let Some((title, artist)) = s.split_once(" / ") {
        return finish(
            Some(strip_feat(&squash(artist))),
            strip_feat(&squash(title)),
        );
    }
    finish(hint, strip_feat(&s))
}

fn finish(artist: Option<String>, title: String) -> Guess {
    let artist = artist
        .map(|a| squash(&a))
        .filter(|a| !a.is_empty() && !is_number(a));
    let title = squash(&title);
    let (artist, title) = match (artist, title.is_empty()) {
        (Some(a), true) => (None, a),
        (a, _) => (a, title),
    };
    if title.is_empty() || is_machine_name(&title) {
        return Guess::NotSong;
    }
    Guess::Song { artist, title }
}

/// `name` without a file extension (one of 1..=5 letters or digits after the last dot).
fn strip_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic()) =>
        {
            stem
        }
        _ => name,
    }
}

/// A name as names are compared: folded, in lower case, letters and digits only, one space
/// between words.
pub fn normalise(s: &str) -> String {
    fold_width(s)
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// How alike two names are, 0 to 1: the Dice coefficient of their character pairs once
/// normalised (spaces out, so word order matters little and Japanese, written without spaces,
/// is compared the same way).
pub fn similarity(a: &str, b: &str) -> f64 {
    let pairs = |s: &str| -> Vec<(char, char)> {
        let chars: Vec<char> = normalise(s).chars().filter(|c| *c != ' ').collect();
        if chars.len() == 1 {
            return vec![(chars[0], chars[0])];
        }
        chars.windows(2).map(|w| (w[0], w[1])).collect()
    };
    let (x, mut y) = (pairs(a), pairs(b));
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    let total = x.len() + y.len();
    let mut shared = 0usize;
    for p in &x {
        if let Some(k) = y.iter().position(|q| q == p) {
            y.swap_remove(k);
            shared += 1;
        }
    }
    (2 * shared) as f64 / total as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(artist: Option<&str>, title: &str) -> Guess {
        Guess::Song {
            artist: artist.map(str::to_owned),
            title: title.to_owned(),
        }
    }

    #[track_caller]
    fn check(name: &str, artist: Option<&str>, title: &str) {
        assert_eq!(from_file_name(name), song(artist, title), "{name}");
    }

    #[test]
    fn artist_and_title_around_a_dash() {
        check("Coldplay - Yellow.mp3", Some("Coldplay"), "Yellow");
        check("Coldplay – Yellow.flac", Some("Coldplay"), "Yellow");
        check("Coldplay — Yellow.m4a", Some("Coldplay"), "Yellow");
        check("Coldplay_-_Yellow.mp3", Some("Coldplay"), "Yellow");
        check(
            "Queen - Bohemian Rhapsody (Remastered 2011).mp3",
            Some("Queen"),
            "Bohemian Rhapsody",
        );
        check(
            "Daft Punk - Get Lucky (feat. Pharrell Williams).mp3",
            Some("Daft Punk"),
            "Get Lucky",
        );
        check(
            "Daft Punk feat. Pharrell Williams - Get Lucky.mp3",
            Some("Daft Punk"),
            "Get Lucky",
        );
        check(
            "Mark Ronson ft. Bruno Mars - Uptown Funk.mp3",
            Some("Mark Ronson"),
            "Uptown Funk",
        );
        check("AC/DC - Back in Black.mp3", Some("AC/DC"), "Back in Black");
        check(
            "Jay-Z - Empire State of Mind.mp3",
            Some("Jay-Z"),
            "Empire State of Mind",
        );
        // Artist, album, track and title.
        check(
            "Radiohead - OK Computer - 03 - Subterranean Homesick Alien.mp3",
            Some("Radiohead"),
            "Subterranean Homesick Alien",
        );
        check(
            "Radiohead - 03 - Karma Police.mp3",
            Some("Radiohead"),
            "Karma Police",
        );
    }

    #[test]
    fn track_numbers_are_taken_off_the_start() {
        check("01 Yellow.mp3", None, "Yellow");
        check("01. Yellow.mp3", None, "Yellow");
        check("1. Yellow.mp3", None, "Yellow");
        check("03.Yellow.mp3", None, "Yellow");
        check("1-03 Yellow.mp3", None, "Yellow");
        check("01 - Coldplay - Yellow.mp3", Some("Coldplay"), "Yellow");
        check("12) Paper Boats.ogg", None, "Paper Boats");
        check("Track 03 - Karma Police.mp3", None, "Karma Police");
        // A number that belongs to the title stays.
        check("7 rings.m4a", None, "7 rings");
        check("99 Luftballons.mp3", None, "99 Luftballons");
        // A number alone is no title.
        assert_eq!(from_file_name("1979.mp3"), Guess::NotSong);
    }

    #[test]
    fn noise_in_brackets_and_at_the_end_goes() {
        check(
            "Coldplay - Yellow (Official Video).mp3",
            Some("Coldplay"),
            "Yellow",
        );
        check(
            "Coldplay - Yellow [Official Music Video].webm",
            Some("Coldplay"),
            "Yellow",
        );
        check("Coldplay - Yellow (Lyrics).mp3", Some("Coldplay"), "Yellow");
        check(
            "Coldplay - Yellow (Audio) [HD].mp3",
            Some("Coldplay"),
            "Yellow",
        );
        check(
            "Coldplay - Yellow Official Music Video.mp3",
            Some("Coldplay"),
            "Yellow",
        );
        check("Adele - Hello (MV).mp3", Some("Adele"), "Hello");
        // What is not noise stays.
        check(
            "Adele - Hello (Live at the Church).mp3",
            Some("Adele"),
            "Hello (Live at the Church)",
        );
        check(
            "Taylor Swift - Love Story (Taylor's Version).mp3",
            Some("Taylor Swift"),
            "Love Story (Taylor's Version)",
        );
        // A title that is only a noise word keeps it.
        check("Madonna - Music.mp3", Some("Madonna"), "Music");
        check(
            "The Buggles - Video Killed the Radio Star.mp3",
            Some("The Buggles"),
            "Video Killed the Radio Star",
        );
    }

    #[test]
    fn japanese_names() {
        check(
            "YOASOBI「夜に駆ける」 Official Music Video.mp3",
            Some("YOASOBI"),
            "夜に駆ける",
        );
        check(
            "【MV】YOASOBI「夜に駆ける」.m4a",
            Some("YOASOBI"),
            "夜に駆ける",
        );
        check("米津玄師『Lemon』.mp3", Some("米津玄師"), "Lemon");
        check("夜に駆ける / YOASOBI.mp3", Some("YOASOBI"), "夜に駆ける");
        check("夜に駆ける／YOASOBI.mp3", Some("YOASOBI"), "夜に駆ける");
        // A '/' typed in Finder is a ':' on disk.
        check("夜に駆ける:YOASOBI.mp3", Some("YOASOBI"), "夜に駆ける");
        check("01 夜に駆ける.flac", None, "夜に駆ける");
        check(
            "あいみょん - マリーゴールド【歌詞付き】.mp3",
            Some("あいみょん"),
            "マリーゴールド",
        );
        check(
            "【初音ミク】千本桜【オリジナル曲】.mp3",
            Some("初音ミク"),
            "千本桜",
        );
        check(
            "Official髭男dism - Pretender［Official Video］.mp3",
            Some("Official髭男dism"),
            "Pretender",
        );
        check(
            "優里 - ドライフラワー (フル).mp3",
            Some("優里"),
            "ドライフラワー",
        );
        check("雪.mp3", None, "雪");
        // Full-width letters and half-width katakana.
        check(
            "ＹＯＡＳＯＢＩ　－　アイドル.mp3",
            Some("YOASOBI"),
            "アイドル",
        );
        check("ｽﾋﾟｯﾂ - ﾛﾋﾞﾝｿﾝ.mp3", Some("スピッツ"), "ロビンソン");
        check("ｶﾞｯﾂﾎﾟｰｽﾞ.mp3", None, "ガッツポーズ");
    }

    #[test]
    fn names_that_are_not_songs() {
        for name in [
            "IMG_1234.m4a",
            "IMG-20230501-WA0003.mp4",
            "VID-20230501-WA0001.mp3",
            "DSC0001.wav",
            "MVI_0042.mov",
            "PXL_20230501_103211123.m4a",
            "REC001.wav",
            "REC_20230501_101010.mp3",
            "New Recording 12.m4a",
            "Voice Memo 3.m4a",
            "Voice 001.m4a",
            "Recording.m4a",
            "Audio Track 3.mp3",
            "Track 01.mp3",
            "track01.mp3",
            "トラック1.mp3",
            "録音 2023-05-01 10:00.m4a",
            "新規録音 3.m4a",
            "ボイスメモ.m4a",
            "名称未設定.mp3",
            "2023-05-01 10.32.11.m4a",
            "20230501_103211.wav",
            "0001.mp3",
            "12345.mp3",
            "01.mp3",
            "3f2a9c1e-7b4d-4c3a-9e2f-1a2b3c4d5e6f.mp3",
            "a1b2c3d4e5f6a7b8.mp3",
            "WhatsApp Audio 2023-05-01 at 10.32.11.mp3",
            "AUD-20230501-WA0003.opus",
            "Untitled.mp3",
            "A 01.mp3",
            "--.mp3",
            // A date or a time with a word of a recording, wherever they are.
            "2023-05-01 録音.m4a",
            "20230501 会議メモ.m4a",
            "5月1日 打ち合わせ.m4a",
            "定例ミーティング 2023.05.01.m4a",
            "Meeting 2023-05-01.m4a",
            "Team call 2023-05-01 10.30.m4a",
            "Lecture notes 20230501.mp3",
            "2023-05-01 Zoom Meeting.m4a",
        ] {
            assert_eq!(from_file_name(name), Guess::NotSong, "{name}");
        }
    }

    #[test]
    fn a_word_of_a_recording_without_a_date_is_a_title() {
        check("Memories.mp3", None, "Memories");
        check(
            "Meeting in the Ladies Room.mp3",
            None,
            "Meeting in the Ladies Room",
        );
        check("Call Me Maybe.mp3", None, "Call Me Maybe");
        check("1999 Recording Angel.mp3", None, "1999 Recording Angel");
        check(
            "Voice Notes - Interlude.mp3",
            Some("Voice Notes"),
            "Interlude",
        );
    }

    #[test]
    fn tags_of_recorders_are_junk_and_short_names_are_not() {
        for tag in [
            "New Recording 3",
            "New Recording",
            "録音 2023-05-01",
            "2023-05-01 録音",
            "20230501 会議メモ",
            "Team call 10:30",
            "IMG_1234",
            "REC_20230501_101010",
            "Voice 001",
            "ボイスメモ",
            "新規録音 3",
            "2023-05-01",
            "20230501_101010",
            "WhatsApp Audio 2023-05-01 at 10.32.11",
            "3f2a9c1e-7b4d-4c3a-9e2f-1a2b3c4d5e6f",
        ] {
            assert!(is_junk_tag(tag), "{tag}");
        }
        for tag in [
            "1979",
            "311",
            "22",
            "7",
            "1/2",
            "12:51",
            "4:44",
            "Zoom",
            "Voice",
            "Recording",
            "U2",
            "M83",
            "Memories",
            "Track and Field",
            "雪",
            "Coldplay",
            "",
        ] {
            assert!(!is_junk_tag(tag), "{tag}");
        }
    }

    #[test]
    fn words_that_begin_like_a_machine_name_are_titles() {
        check("Imagine.mp3", None, "Imagine");
        check("Vidalia.mp3", None, "Vidalia");
        check("Recording Angel.mp3", None, "Recording Angel");
        check(
            "Audioslave - Like a Stone.mp3",
            Some("Audioslave"),
            "Like a Stone",
        );
        check("Voice of the Sea.mp3", None, "Voice of the Sea");
        check("Track and Field.mp3", None, "Track and Field");
    }

    #[test]
    fn the_query_is_the_artist_then_the_title() {
        assert_eq!(
            from_file_name("Coldplay - Yellow.mp3").query().as_deref(),
            Some("Coldplay Yellow")
        );
        assert_eq!(
            from_file_name("01 Yellow.mp3").query().as_deref(),
            Some("Yellow")
        );
        assert_eq!(from_file_name("IMG_1234.m4a").query(), None);
    }

    #[test]
    fn widths_are_folded() {
        assert_eq!(fold_width("ＡＢＣ１２３　！"), "ABC123 !");
        assert_eq!(fold_width("ｱｲｳｴｵ ｶﾞｷﾞ ﾊﾟﾋﾟ ｳﾞ ｰ"), "アイウエオ ガギ パピ ヴ ー");
        // A mark on a kana that takes none is kept as a mark.
        assert_eq!(fold_width("ｱﾞ"), "ア゛");
        assert_eq!(fold_width("already ｆｉｎｅ"), "already fine");
    }

    #[test]
    fn placeholders_are_no_names() {
        for tag in [
            "Unknown Artist",
            "<unknown>",
            "不明なアーティスト",
            "Track 01",
            "untitled",
            "  ",
        ] {
            assert!(is_placeholder(tag), "{tag}");
        }
        // Numbers and short words are real names of songs and artists.
        for tag in [
            "Coldplay",
            "YOASOBI",
            "米津玄師",
            "Yellow",
            "1979",
            "22",
            "311",
            "7",
            "1/2",
            "Zoom",
            "Voice",
            "Track and Field",
            "雪",
        ] {
            assert!(!is_placeholder(tag), "{tag}");
        }
    }

    #[test]
    fn candidates_names_are_cleaned_for_comparing() {
        assert_eq!(clean_title("Yellow (Official Video)"), "Yellow");
        assert_eq!(clean_title("夜に駆ける【MV】"), "夜に駆ける");
        assert_eq!(clean_title("Get Lucky feat. Pharrell"), "Get Lucky");
        assert_eq!(clean_title("(Official Video)"), "(Official Video)");
    }

    #[test]
    fn names_compare_by_their_letters() {
        assert_eq!(similarity("Yellow", "yellow!"), 1.0);
        assert!(similarity("夜に駆ける", "夜に駆ける") > 0.99);
        assert!(similarity("Yellow", "Fix You") < 0.2);
        assert!(similarity("Coldplay Yellow", "Yellow Coldplay") > 0.8);
        assert_eq!(similarity("", "x"), 0.0);
        assert_eq!(normalise("Ｈｅｌｌｏ,  World!"), "hello world");
    }
}
