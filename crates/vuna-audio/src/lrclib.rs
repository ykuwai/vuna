//! Lyrics from LRCLIB (<https://lrclib.net>), for a song that has none of its own: what is asked,
//! how the answer is read, and the cache that keeps every answer so a song is asked about once.
//!
//! A lookup (`/api/get`) carries the song's title, artist, album and length and nothing else (no
//! user, no machine, no file name). A search (`/api/search`, [`Search`]) carries a title and an
//! artist, or free text: words taken from the file's name ([`crate::names`]) or typed by the
//! user. Its answers are candidates ([`rank`]) the user picks from ([`Pick`]); one that is
//! clearly the song by its title and artist ([`auto_pick`]) may be applied by itself, and the
//! user can still change it. The network itself is behind [`Fetch`], so the app plugs in its HTTP client and
//! the tests a fake: nothing in this module opens a connection.
//!
//! The cache is one small JSON file per song, `<dir>/<key>.json`, the key a hash of the
//! normalised title, artist, album and length ([`Query::key`]). LRCLIB matches a song only when
//! its album and length agree too, so a miss on a query with either is asked once more with the
//! title and artist alone, and that answer kept under the first key. Lyrics found are kept; "no
//! lyrics" (LRCLIB does not know the song, or it is an instrumental) is kept for
//! [`MISS_KEPT`] and then asked again. An answer that is not one (offline, a timeout, a server
//! error, a rate limit, a reply that cannot be read) is not kept: the next open asks again.
//! A search's candidates are kept the same way in `<dir>/search/`, and what the user picked
//! for a file, by the file's fingerprint, in `<dir>/picked/`, for good.

use crate::Lyrics;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where the requests go.
pub const BASE: &str = "https://lrclib.net";

/// How long "no lyrics" is believed before the song is asked about again.
pub const MISS_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// The wait after a rate limit that did not say how long (HTTP 429 without `Retry-After`).
pub const RATE_LIMIT_WAIT: Duration = Duration::from_secs(60);

/// The longest wait a `Retry-After` is followed for: a server asking for days is asked again
/// after this.
const RATE_LIMIT_MAX: Duration = Duration::from_secs(3600);

/// The lengths LRCLIB is told: a song's length in whole seconds is only sent in this range (it
/// matches within 2 s). A length outside it is a broken tag, and the song is asked without one.
const DURATION_RANGE: std::ops::RangeInclusive<u32> = 1..=3600;

/// One song to look up. Built only from a title and an artist that are not blank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    /// Whole seconds, only within 1..=3600.
    pub duration: Option<u32>,
}

impl Query {
    /// The query for a song, or `None` when it has no title or no artist (LRCLIB needs both).
    pub fn new(
        title: &str,
        artist: &str,
        album: Option<&str>,
        duration: Option<f64>,
    ) -> Option<Query> {
        let (title, artist) = (title.trim(), artist.trim());
        if title.is_empty() || artist.is_empty() {
            return None;
        }
        let album = album.map(str::trim).filter(|a| !a.is_empty());
        Some(Query {
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: album.map(str::to_owned),
            duration: whole_seconds(duration),
        })
    }

    /// The address of the `/api/get` request for this song under `base` (no trailing slash).
    pub fn get_url(&self, base: &str) -> String {
        let mut url = format!(
            "{base}/api/get?track_name={}&artist_name={}",
            encode(&self.title),
            encode(&self.artist)
        );
        if let Some(album) = &self.album {
            url.push_str("&album_name=");
            url.push_str(&encode(album));
        }
        if let Some(d) = self.duration {
            url.push_str(&format!("&duration={d}"));
        }
        url
    }

    /// The name of the song's cache file: a hash of the title, artist and album (in lower case,
    /// with runs of spaces made one) and the length, so the same song tagged with other spacing
    /// or capitals is the same entry.
    pub fn key(&self) -> String {
        let text = format!(
            "v1\u{1f}{}\u{1f}{}\u{1f}{}\u{1f}{}",
            norm(&self.title),
            norm(&self.artist),
            norm(self.album.as_deref().unwrap_or("")),
            self.duration.map(|d| d.to_string()).unwrap_or_default()
        );
        format!("{:032x}", xxhash_rust::xxh3::xxh3_128(text.as_bytes()))
    }
}

/// A length in whole seconds, only within [`DURATION_RANGE`].
fn whole_seconds(duration: Option<f64>) -> Option<u32> {
    duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d.round())
        .filter(|d| *d <= f64::from(*DURATION_RANGE.end()))
        .map(|d| d as u32)
        .filter(|d| DURATION_RANGE.contains(d))
}

/// The same name, as cache keys compare it: lower case, runs of spaces made one.
fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Percent-encodes `s` for a query string: everything but the unreserved characters of RFC 3986,
/// byte by byte of its UTF-8.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What an HTTP GET came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    /// The `Retry-After` header, when it gave a number of seconds.
    pub retry_after: Option<Duration>,
    pub body: String,
}

/// The network: one GET of `url`, blocking. `Err` when no reply came (offline, a timeout, TLS).
/// A reply of any status is `Ok`.
pub trait Fetch {
    fn get(&self, url: &str) -> Result<Reply, String>;
}

/// What LRCLIB knows of a song.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Found(Lyrics),
    /// It does not know the song, it is an instrumental, or its lyrics are empty.
    None,
}

/// How a reply reads.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// An answer, to keep.
    Answer(Answer),
    /// Too many requests: wait this long (or [`RATE_LIMIT_WAIT`]) before the next.
    RateLimited(Option<Duration>),
    /// Not an answer (a server error, a body that is not LRCLIB's): asked again later.
    Failed(String),
}

/// Reads a reply of `/api/get`: synced lyrics first, plain ones otherwise; an instrumental and a
/// 404 are "no lyrics".
pub fn read_reply(reply: &Reply) -> Read {
    match reply.status {
        200 => read_body(&reply.body),
        404 => Read::Answer(Answer::None),
        429 => Read::RateLimited(reply.retry_after),
        s => Read::Failed(format!("HTTP {s}")),
    }
}

fn read_body(body: &str) -> Read {
    match serde_json::from_str(body) {
        Ok(value) => read_value(&value),
        Err(e) => Read::Failed(format!("not JSON: {e}")),
    }
}

/// Reads one LRCLIB entry (the reply of `/api/get`, or one of `/api/search`'s).
fn read_value(value: &serde_json::Value) -> Read {
    let Some(obj) = value.as_object() else {
        return Read::Failed("not a JSON object".to_owned());
    };
    if obj.get("instrumental").and_then(|v| v.as_bool()) == Some(true) {
        return Read::Answer(Answer::None);
    }
    let text = |name: &str| {
        obj.get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
    };
    if let Some(synced) = text("syncedLyrics") {
        let lyrics = crate::lrc::parse(synced);
        if lyrics.synced.is_some() {
            return Read::Answer(Answer::Found(lyrics));
        }
    }
    if let Some(plain) = text("plainLyrics") {
        let plain = plain.replace("\r\n", "\n").replace('\r', "\n");
        return Read::Answer(Answer::Found(Lyrics {
            synced: None,
            plain: Some(plain.trim().to_owned()),
        }));
    }
    Read::Answer(Answer::None)
}

/// How many candidates a search keeps: the best few, not LRCLIB's twenty.
pub const KEEP: usize = 5;

/// The longest free text sent: a search box, not a document.
const TEXT_MAX: usize = 200;

/// What a search asks LRCLIB (`/api/search`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchBy {
    /// A song tagged with a title and an artist that `/api/get` did not know: `track_name` and
    /// `artist_name`.
    Fields { track: String, artist: String },
    /// Free text, `q`: words from the file's name, or what the user typed.
    Text(String),
}

/// One search, for one song: what is asked, and the song's length, which only ranks the
/// answers (it is not sent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub by: SearchBy,
    pub duration: Option<u32>,
}

impl Search {
    /// A search by the tags' title and artist; `None` when either is blank.
    pub fn fields(track: &str, artist: &str, duration: Option<f64>) -> Option<Search> {
        let (track, artist) = (track.trim(), artist.trim());
        (!track.is_empty() && !artist.is_empty()).then(|| Search {
            by: SearchBy::Fields {
                track: track.to_owned(),
                artist: artist.to_owned(),
            },
            duration: whole_seconds(duration),
        })
    }

    /// A search by free text (its first [`TEXT_MAX`] characters); `None` when it is blank.
    pub fn text(q: &str, duration: Option<f64>) -> Option<Search> {
        let q: String = q.split_whitespace().collect::<Vec<_>>().join(" ");
        let q: String = q.chars().take(TEXT_MAX).collect();
        (!q.is_empty()).then(|| Search {
            by: SearchBy::Text(q),
            duration: whole_seconds(duration),
        })
    }

    /// The words of the search as the search field shows them.
    pub fn words(&self) -> String {
        match &self.by {
            SearchBy::Fields { track, artist } => format!("{artist} {track}"),
            SearchBy::Text(q) => q.clone(),
        }
    }

    /// The address of the `/api/search` request under `base`.
    pub fn url(&self, base: &str) -> String {
        match &self.by {
            SearchBy::Fields { track, artist } => format!(
                "{base}/api/search?track_name={}&artist_name={}",
                encode(track),
                encode(artist)
            ),
            SearchBy::Text(q) => format!("{base}/api/search?q={}", encode(q)),
        }
    }

    /// The name of its cache file: a hash of what is asked and the length (the answers kept
    /// are ranked by it).
    pub fn key(&self) -> String {
        let text = match &self.by {
            SearchBy::Fields { track, artist } => {
                format!("s1\u{1f}f\u{1f}{}\u{1f}{}", norm(track), norm(artist))
            }
            SearchBy::Text(q) => format!("s1\u{1f}q\u{1f}{}", norm(q)),
        };
        let text = format!(
            "{text}\u{1f}{}",
            self.duration.map(|d| d.to_string()).unwrap_or_default()
        );
        format!("{:032x}", xxhash_rust::xxh3::xxh3_128(text.as_bytes()))
    }
}

/// One of LRCLIB's entries that a search found: a song the user may pick the lyrics of.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// LRCLIB's id of the entry.
    pub id: u64,
    pub track: String,
    pub artist: String,
    /// "" when the entry names none.
    pub album: String,
    pub duration: Option<f64>,
    pub lyrics: Lyrics,
}

impl Candidate {
    pub fn synced(&self) -> bool {
        self.lyrics.synced.is_some()
    }

    /// Its title as compared: cleaned of noise, and of the artist when the entry put "Artist -
    /// Title" in the title.
    fn plain_title(&self) -> String {
        let title = crate::names::clean_title(&self.track);
        if let Some((left, right)) = title.split_once(" - ")
            && crate::names::similarity(left, &self.artist)
                .max(crate::names::similarity(left, &bare_artist(&self.artist)))
                > 0.8
            && !right.trim().is_empty()
        {
            return right.trim().to_owned();
        }
        title
    }
}

/// How a reply of `/api/search` reads.
#[derive(Debug, Clone, PartialEq)]
pub enum SearchRead {
    /// The entries with lyrics (instrumentals and blank ones left out); none is an answer too.
    Found(Vec<Candidate>),
    RateLimited(Option<Duration>),
    Failed(String),
}

/// Reads a reply of `/api/search`: a JSON array of entries shaped as `/api/get`'s reply.
pub fn read_search(reply: &Reply) -> SearchRead {
    match reply.status {
        200 => {}
        404 => return SearchRead::Found(Vec::new()),
        429 => return SearchRead::RateLimited(reply.retry_after),
        s => return SearchRead::Failed(format!("HTTP {s}")),
    }
    let value: serde_json::Value = match serde_json::from_str(&reply.body) {
        Ok(v) => v,
        Err(e) => return SearchRead::Failed(format!("not JSON: {e}")),
    };
    let Some(entries) = value.as_array() else {
        return SearchRead::Failed("not a JSON array".to_owned());
    };
    let found = entries
        .iter()
        .filter_map(|entry| {
            let obj = entry.as_object()?;
            let text = |name: &str| obj.get(name).and_then(|v| v.as_str()).unwrap_or("").trim();
            let Read::Answer(Answer::Found(lyrics)) = read_value(entry) else {
                return None;
            };
            let track = text("trackName");
            if track.is_empty() {
                return None;
            }
            Some(Candidate {
                id: obj.get("id").and_then(|v| v.as_u64())?,
                track: track.to_owned(),
                artist: text("artistName").to_owned(),
                album: text("albumName").to_owned(),
                duration: obj
                    .get("duration")
                    .and_then(|v| v.as_f64())
                    .filter(|d| d.is_finite() && *d > 0.0),
                lyrics,
            })
        })
        .collect();
    SearchRead::Found(found)
}

/// The best [`KEEP`] of `found` for `search`, best first: how alike the names are counts most,
/// then the length closest to the song's (a tie-breaker: a karaoke file of one song is as long
/// as another song by another artist), then synced lyrics over plain ones. Entries that are the
/// same song again (the same cleaned title and artist, lengths within about 2 s) are kept once.
pub fn rank(found: Vec<Candidate>, search: &Search) -> Vec<Candidate> {
    let mut scored: Vec<(f64, Candidate)> = found
        .into_iter()
        .filter(|c| !c.lyrics.is_empty())
        .map(|c| (score(&c, search), c))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (_, c) in scored {
        let same = (
            crate::names::normalise(&c.plain_title()),
            crate::names::normalise(&c.artist),
            c.duration.map(|d| (d / 2.0).round() as i64),
        );
        if seen.insert(same) {
            out.push(c);
            if out.len() == KEEP {
                break;
            }
        }
    }
    out
}

fn score(c: &Candidate, search: &Search) -> f64 {
    use crate::names::similarity;
    let length = match (search.duration, c.duration) {
        (Some(a), Some(b)) => {
            let off = (f64::from(a) - b).abs();
            if off <= 2.0 {
                1.0
            } else {
                (1.0 - (off - 2.0) / 28.0).max(0.0)
            }
        }
        _ => 0.0,
    };
    let title = bare_title(&c.plain_title());
    let names = match &search.by {
        SearchBy::Fields { track, artist } => {
            2.0 * similarity(&bare_title(track), &title)
                + similarity(&bare_artist(artist), &bare_artist(&c.artist))
        }
        // "Artist Title" or "Title Artist": a file name may be either.
        SearchBy::Text(q) => {
            let q = bare_title(q);
            3.0 * similarity(&q, &format!("{} {title}", c.artist))
                .max(similarity(&q, &format!("{title} {}", c.artist)))
        }
    };
    3.0 * names + 1.5 * length + if c.synced() { 0.6 } else { 0.0 }
}

/// What the song is called by its file (its tags, else its file name) and how long it is: what
/// a candidate must match to be applied without asking ([`auto_pick`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub title: String,
    pub artist: Option<String>,
    pub duration: Option<f64>,
}

/// How far a candidate's length may be from the song's, in seconds, and still be applied by
/// itself when its title and artist match: the same recording, give or take silence at the
/// ends (a TV size, a live take or an extended mix is further off).
const SAME_LENGTH: f64 = 8.0;

/// The same when the file names no artist: the title alone says less, the length must say more.
const TITLE_ONLY_LENGTH: f64 = 3.0;

/// Words of a version of a song without its singing, and of a version at all: a karaoke file
/// ("アンデッド (Off Vocal)") is the same song, and wants the sung lyrics. Taken off titles before
/// they are compared, whole words of a normalised name.
const VERSION_WORDS: &[&str] = &[
    "off vocal",
    "off vocals",
    "offvocal",
    "vocal off",
    "no vocal",
    "no vocals",
    "without vocals",
    "instrumental",
    "inst",
    "karaoke",
    "backing track",
    "minus one",
    "version",
    "ver",
];

/// The same in Japanese, found anywhere in a name.
const VERSION_TEXT: &[&str] = &[
    "オフボーカル",
    "オフヴォーカル",
    "ボーカルなし",
    "ボーカル無し",
    "歌なし",
    "歌無し",
    "カラオケ",
    "インストゥルメンタル",
    "インスト",
    "伴奏",
];

/// A title as titles are compared: cleaned of noise and "feat." ([`crate::names::clean_title`]),
/// normalised (width, case, punctuation; [`crate::names::normalise`]) and without the words of
/// a karaoke or instrumental version. A title that is nothing but such words stays as it is.
pub fn bare_title(s: &str) -> String {
    let n = crate::names::normalise(&crate::names::clean_title(s));
    let mut out = format!(" {n} ");
    for text in VERSION_TEXT {
        out = out.replace(text, " ");
    }
    for word in VERSION_WORDS {
        let word = format!(" {word} ");
        while out.contains(&word) {
            out = out.replace(&word, " ");
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() { n } else { out }
}

/// The names an artist credit is made of, each normalised: "YOASOBI feat. Ayase", "米津玄師、菅田将暉",
/// "Ado × Vaundy" and "A & B / C" are split at "feat." ("ft.", "featuring"), "x", ",", "、", "&",
/// "×", "/" and ";". A word of these at the very start is the name's own ("FT Island").
pub fn artist_names(s: &str) -> Vec<String> {
    let folded = crate::names::fold_width(s).to_lowercase();
    let mut marked = String::with_capacity(folded.len());
    for c in folded.chars() {
        if matches!(c, ',' | '、' | '&' | '×' | '/' | ';') {
            marked.push_str(" \u{1} ");
        } else {
            marked.push(c);
        }
    }
    let mut names: Vec<Vec<&str>> = vec![Vec::new()];
    for word in marked.split_whitespace() {
        let cut = word == "\u{1}"
            || (matches!(
                word.trim_end_matches('.'),
                "feat" | "ft" | "featuring" | "x"
            ) && names.last().is_some_and(|n| !n.is_empty()));
        if cut {
            names.push(Vec::new());
        } else {
            names.last_mut().expect("one name at least").push(word);
        }
    }
    names
        .iter()
        .map(|words| crate::names::normalise(&words.join(" ")))
        .filter(|n| !n.is_empty())
        .collect()
}

/// An artist as artists are compared: the first name of the credit, normalised
/// ("YOASOBI feat. Ayase" is YOASOBI; [`artist_names`]).
pub fn bare_artist(s: &str) -> String {
    artist_names(s).into_iter().next().unwrap_or_default()
}

/// Whether two bare titles name the same song.
fn same_title(a: &str, b: &str) -> bool {
    !a.is_empty() && (a == b || crate::names::similarity(a, b) >= 0.9)
}

/// Whether two artist credits share an artist: a whole name of one is (nearly) a whole name
/// of the other ("YOASOBI" and "YOASOBI, Ayase", "米津玄師" and "米津玄師、菅田将暉"; never
/// "Queen" and "Queen Latifah").
fn same_artist(a: &str, b: &str) -> bool {
    let (a, b) = (artist_names(a), artist_names(b));
    a.iter().any(|x| {
        b.iter()
            .any(|y| x == y || crate::names::similarity(x, y) >= 0.85)
    })
}

/// The candidate of `found` that is clearly the song `wanted`, to apply without asking: its
/// title and artist match the file's (once both are normalised and the words of a karaoke or
/// instrumental version are taken off), and its length is not far from the song's. The length
/// is only a sanity check and a tie-breaker: a karaoke file of YOASOBI's 「アンデッド」 (3:04) is
/// YOASOBI's entry (3:02), never Hollywood Undead's that is a second closer. Among the matches,
/// synced lyrics come before plain ones, then the closest length. A file that names no artist
/// takes a candidate only when its length agrees closely and every match is by one artist.
/// `None` when nothing is clearly the song: the user picks.
pub fn auto_pick(found: &[Candidate], wanted: &Wanted) -> Option<usize> {
    let title = bare_title(&wanted.title);
    if title.is_empty() {
        return None;
    }
    let artist = wanted
        .artist
        .as_deref()
        .filter(|a| !artist_names(a).is_empty());
    let off = |c: &Candidate| match (wanted.duration, c.duration) {
        (Some(a), Some(b)) if a.is_finite() && a > 0.0 => Some((a - b).abs()),
        _ => None,
    };
    let matching: Vec<usize> = found
        .iter()
        .enumerate()
        .filter(|(_, c)| !c.lyrics.is_empty() && same_title(&title, &bare_title(&c.plain_title())))
        .filter(|(_, c)| match &artist {
            Some(a) => same_artist(a, &c.artist) && off(c).is_none_or(|o| o <= SAME_LENGTH),
            None => off(c).is_some_and(|o| o <= TITLE_ONLY_LENGTH),
        })
        .map(|(i, _)| i)
        .collect();
    if artist.is_none() {
        let mut artists = matching.iter().map(|&i| bare_artist(&found[i].artist));
        let first = artists.next()?;
        if artists.any(|a| a != first) {
            return None;
        }
    }
    matching.into_iter().min_by(|&a, &b| {
        let (ca, cb) = (&found[a], &found[b]);
        cb.synced()
            .cmp(&ca.synced())
            .then_with(|| {
                off(ca)
                    .unwrap_or(f64::MAX)
                    .total_cmp(&off(cb).unwrap_or(f64::MAX))
            })
            .then(a.cmp(&b))
    })
}

/// What the user chose for a file among the candidates.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    Chosen(Candidate),
    /// "None of these": the file gets no lyrics from LRCLIB, and is not looked up again.
    Declined,
}

/// The answers kept on disk, one file per song.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

/// A cache file.
#[derive(serde::Serialize, serde::Deserialize)]
struct Entry {
    /// When it was written, in seconds since 1970.
    at: u64,
    synced: Option<Vec<(f64, String)>>,
    plain: Option<String>,
}

/// A candidate as kept on disk.
#[derive(serde::Serialize, serde::Deserialize)]
struct KeptCandidate {
    id: u64,
    track: String,
    artist: String,
    album: String,
    duration: Option<f64>,
    synced: Option<Vec<(f64, String)>>,
    plain: Option<String>,
}

impl KeptCandidate {
    fn of(c: &Candidate) -> KeptCandidate {
        KeptCandidate {
            id: c.id,
            track: c.track.clone(),
            artist: c.artist.clone(),
            album: c.album.clone(),
            duration: c.duration,
            synced: c.lyrics.synced.clone(),
            plain: c.lyrics.plain.clone(),
        }
    }

    fn candidate(self) -> Candidate {
        Candidate {
            id: self.id,
            track: self.track,
            artist: self.artist,
            album: self.album,
            duration: self.duration,
            lyrics: Lyrics {
                synced: self.synced,
                plain: self.plain,
            },
        }
    }
}

/// The answer to a search, kept in `<dir>/search/`.
#[derive(serde::Serialize, serde::Deserialize)]
struct SearchEntry {
    at: u64,
    found: Vec<KeptCandidate>,
}

/// What the user chose for a file, kept in `<dir>/picked/`: a candidate, or none.
#[derive(serde::Serialize, serde::Deserialize)]
struct PickEntry {
    at: u64,
    chosen: Option<KeptCandidate>,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>) -> Cache {
        Cache { dir: dir.into() }
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    /// The kept answer for `key`, unless there is none or it is a "no lyrics" older than
    /// [`MISS_KEPT`] at `now`. A file that cannot be read is no answer.
    pub fn get(&self, key: &str, now: SystemTime) -> Option<Answer> {
        let text = std::fs::read_to_string(self.path(key)).ok()?;
        let entry: Entry = serde_json::from_str(&text).ok()?;
        let lyrics = Lyrics {
            synced: entry.synced,
            plain: entry.plain,
        };
        if !lyrics.is_empty() {
            return Some(Answer::Found(lyrics));
        }
        let age = secs(now).saturating_sub(entry.at);
        (age < MISS_KEPT.as_secs()).then_some(Answer::None)
    }

    /// Keeps `answer` for `key`. The file appears whole or not at all.
    pub fn put(&self, key: &str, answer: &Answer, now: SystemTime) -> std::io::Result<()> {
        let (synced, plain) = match answer {
            Answer::Found(l) => (l.synced.clone(), l.plain.clone()),
            Answer::None => (None, None),
        };
        let entry = Entry {
            at: secs(now),
            synced,
            plain,
        };
        write_whole(&self.dir, key, &entry)
    }

    /// The candidates kept for a search's `key`, unless there are none and they were looked
    /// for longer than [`MISS_KEPT`] before `now`. In their own folder: a search's file is
    /// never read as a song's.
    pub fn found(&self, key: &str, now: SystemTime) -> Option<Vec<Candidate>> {
        let text =
            std::fs::read_to_string(self.dir.join(SEARCHES).join(format!("{key}.json"))).ok()?;
        let entry: SearchEntry = serde_json::from_str(&text).ok()?;
        if entry.found.is_empty() && secs(now).saturating_sub(entry.at) >= MISS_KEPT.as_secs() {
            return None;
        }
        Some(
            entry
                .found
                .into_iter()
                .map(KeptCandidate::candidate)
                .collect(),
        )
    }

    /// Keeps the candidates of a search's `key`.
    pub fn keep_found(
        &self,
        key: &str,
        found: &[Candidate],
        now: SystemTime,
    ) -> std::io::Result<()> {
        let entry = SearchEntry {
            at: secs(now),
            found: found.iter().map(KeptCandidate::of).collect(),
        };
        write_whole(&self.dir.join(SEARCHES), key, &entry)
    }

    /// What the user picked for the file whose identity is `file` (its content's fingerprint),
    /// kept for good.
    pub fn pick(&self, file: &str) -> Option<Pick> {
        let path = self
            .dir
            .join(PICKS)
            .join(format!("{}.json", pick_key(file)));
        let entry: PickEntry = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        Some(match entry.chosen {
            Some(c) => Pick::Chosen(c.candidate()),
            None => Pick::Declined,
        })
    }

    /// Keeps what the user picked for `file`, in place of what was picked before.
    pub fn keep_pick(&self, file: &str, pick: &Pick, now: SystemTime) -> std::io::Result<()> {
        let entry = PickEntry {
            at: secs(now),
            chosen: match pick {
                Pick::Chosen(c) => Some(KeptCandidate::of(c)),
                Pick::Declined => None,
            },
        };
        write_whole(&self.dir.join(PICKS), &pick_key(file), &entry)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// The folders of the searches' answers and of the user's picks, inside the cache's.
const SEARCHES: &str = "search";
const PICKS: &str = "picked";

fn pick_key(file: &str) -> String {
    format!(
        "{:032x}",
        xxhash_rust::xxh3::xxh3_128(format!("p1\u{1f}{file}").as_bytes())
    )
}

/// Writes `value` as `<dir>/<key>.json`, whole or not at all.
fn write_whole(dir: &Path, key: &str, value: &impl serde::Serialize) -> std::io::Result<()> {
    let text = serde_json::to_string(value).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(dir)?;
    static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!("{key}.json.{}-{n}.part", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, dir.join(format!("{key}.json"))).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// What a lookup ends with.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Found(Lyrics),
    /// LRCLIB has none (now, or when it was asked within [`MISS_KEPT`]).
    None,
    /// No answer this time (offline, an error, a rate limit): a later open asks again.
    Later,
}

/// The client: the network, the cache and the wait a rate limit asked for. One request at a time
/// is its caller's business (one worker owns it).
pub struct Lrclib<F: Fetch> {
    fetch: F,
    cache: Option<Cache>,
    base: String,
    /// No request before this (HTTP 429).
    blocked_until: Option<Instant>,
}

impl<F: Fetch> Lrclib<F> {
    /// A client over `fetch` that keeps its answers in `cache` (none: nothing is kept).
    pub fn new(fetch: F, cache: Option<Cache>) -> Lrclib<F> {
        Lrclib {
            fetch,
            cache,
            base: BASE.to_owned(),
            blocked_until: None,
        }
    }

    pub fn fetch(&self) -> &F {
        &self.fetch
    }

    /// The kept answer for `query`, without the network.
    pub fn cached(&self, query: &Query, now: SystemTime) -> Option<Outcome> {
        let answer = self.cache.as_ref()?.get(&query.key(), now)?;
        Some(match answer {
            Answer::Found(l) => Outcome::Found(l),
            Answer::None => Outcome::None,
        })
    }

    /// Whether a rate limit is still being waited out at `now`, and until when.
    pub fn blocked_until(&self, now: Instant) -> Option<Instant> {
        self.blocked_until.filter(|t| now < *t)
    }

    /// The lyrics of `query`: from the cache when it has an answer, else asked of LRCLIB (unless
    /// a rate limit is still being waited out at `now`) and the answer kept. Blocking.
    ///
    /// `/api/get` only matches a song whose album and length (within 2 s) agree with its entry,
    /// so a 404 to a query that sent either is followed by one more request with the title and
    /// the artist alone. The answer to that one is kept under the first query's key: a song is
    /// still asked about once.
    pub fn lookup(&mut self, query: &Query, now: Instant, wall: SystemTime) -> Outcome {
        self.lookup_while(query, now, wall, &|| true)
    }

    /// [`Lrclib::lookup`], with `go_on` asked before the second request: false (the setting was
    /// switched off meanwhile) sends nothing more and keeps nothing.
    pub fn lookup_while(
        &mut self,
        query: &Query,
        now: Instant,
        wall: SystemTime,
        go_on: &dyn Fn() -> bool,
    ) -> Outcome {
        if let Some(kept) = self.cached(query, wall) {
            return kept;
        }
        let mut answer = match self.ask(query, now) {
            Some(a) => a,
            None => return Outcome::Later,
        };
        if answer == Asked::NotFound && (query.album.is_some() || query.duration.is_some()) {
            if !go_on() {
                return Outcome::Later;
            }
            let loose = Query {
                album: None,
                duration: None,
                ..query.clone()
            };
            answer = match self.ask(&loose, now) {
                Some(a) => a,
                None => return Outcome::Later,
            };
        }
        let answer = match answer {
            Asked::Answer(a) => a,
            Asked::NotFound => Answer::None,
        };
        if let Some(cache) = &self.cache
            && let Err(e) = cache.put(&query.key(), &answer, wall)
        {
            tracing::debug!("lrclib cache {}: {e}", cache.dir().display());
        }
        match answer {
            Answer::Found(l) => Outcome::Found(l),
            Answer::None => Outcome::None,
        }
    }

    /// One request for `query` (none while a rate limit is waited out). `None` when it gave no
    /// answer: offline, an error, a rate limit (then waited out from `now`).
    fn ask(&mut self, query: &Query, now: Instant) -> Option<Asked> {
        let reply = self.send(&query.get_url(&self.base), now)?;
        match read_reply(&reply) {
            Read::Answer(_) if reply.status == 404 => Some(Asked::NotFound),
            Read::Answer(answer) => Some(Asked::Answer(answer)),
            Read::RateLimited(after) => {
                self.wait_out(after, now);
                None
            }
            Read::Failed(e) => {
                tracing::debug!("lrclib: {e}");
                None
            }
        }
    }

    /// One GET of `url`, unless a rate limit is still being waited out at `now`.
    fn send(&mut self, url: &str, now: Instant) -> Option<Reply> {
        if self.blocked_until(now).is_some() {
            return None;
        }
        self.fetch
            .get(url)
            .inspect_err(|e| tracing::debug!("lrclib: {e}"))
            .ok()
    }

    fn wait_out(&mut self, after: Option<Duration>, now: Instant) {
        let wait = after
            .unwrap_or(RATE_LIMIT_WAIT)
            .clamp(Duration::from_secs(1), RATE_LIMIT_MAX);
        tracing::debug!("lrclib: rate limited for {wait:?}");
        self.blocked_until = Some(now + wait);
    }

    /// The candidates of `search`, best first ([`rank`]): from the cache when it has them, else
    /// asked of LRCLIB and kept. `None` when no answer came (offline, an error, a rate limit).
    /// Blocking.
    ///
    /// A search by title and artist that finds nothing is asked once more as free text (the
    /// artist and the title), when `go_on` still says so; the answer is kept under the first
    /// search's key.
    pub fn search_while(
        &mut self,
        search: &Search,
        now: Instant,
        wall: SystemTime,
        go_on: &dyn Fn() -> bool,
    ) -> Option<Vec<Candidate>> {
        if let Some(kept) = self
            .cache
            .as_ref()
            .and_then(|c| c.found(&search.key(), wall))
        {
            return Some(kept);
        }
        let mut found = self.ask_search(search, now)?;
        if found.is_empty()
            && let SearchBy::Fields { track, artist } = &search.by
        {
            if !go_on() {
                return None;
            }
            let loose = Search {
                by: SearchBy::Text(format!("{artist} {track}")),
                duration: search.duration,
            };
            found = self.ask_search(&loose, now)?;
        }
        let ranked = rank(found, search);
        if let Some(cache) = &self.cache
            && let Err(e) = cache.keep_found(&search.key(), &ranked, wall)
        {
            tracing::debug!("lrclib cache {}: {e}", cache.dir().display());
        }
        Some(ranked)
    }

    fn ask_search(&mut self, search: &Search, now: Instant) -> Option<Vec<Candidate>> {
        let reply = self.send(&search.url(&self.base), now)?;
        match read_search(&reply) {
            SearchRead::Found(found) => Some(found),
            SearchRead::RateLimited(after) => {
                self.wait_out(after, now);
                None
            }
            SearchRead::Failed(e) => {
                tracing::debug!("lrclib search: {e}");
                None
            }
        }
    }
}

/// What one request was answered with.
#[derive(Debug, PartialEq)]
enum Asked {
    /// A 404: LRCLIB has no entry that matches everything the request said.
    NotFound,
    Answer(Answer),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// Replies in turn, and keeps every address asked for.
    #[derive(Default)]
    struct Fake {
        replies: RefCell<VecDeque<Result<Reply, String>>>,
        asked: RefCell<Vec<String>>,
    }

    impl Fake {
        fn with(replies: Vec<Result<Reply, String>>) -> Fake {
            Fake {
                replies: RefCell::new(replies.into()),
                ..Fake::default()
            }
        }
    }

    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<Reply, String> {
            self.asked.borrow_mut().push(url.to_owned());
            self.replies
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| Err("no more replies".to_owned()))
        }
    }

    fn ok(body: &str) -> Result<Reply, String> {
        Ok(reply(200, body))
    }

    fn reply(status: u16, body: &str) -> Reply {
        Reply {
            status,
            retry_after: None,
            body: body.to_owned(),
        }
    }

    fn song() -> Query {
        Query::new("Song", "Artist", Some("Album"), Some(200.4)).unwrap()
    }

    #[test]
    fn a_query_needs_a_title_and_an_artist_and_sends_a_sane_length() {
        assert_eq!(Query::new(" ", "A", None, None), None);
        assert_eq!(Query::new("T", "", None, None), None);
        let q = Query::new(" T ", " A ", Some("  "), Some(199.6)).unwrap();
        assert_eq!((q.title.as_str(), q.artist.as_str()), ("T", "A"));
        assert_eq!(q.album, None);
        assert_eq!(q.duration, Some(200));
        let len = |d: f64| Query::new("T", "A", None, Some(d)).unwrap().duration;
        assert_eq!(len(0.2), None);
        assert_eq!(len(0.6), Some(1));
        assert_eq!(len(3600.0), Some(3600));
        assert_eq!(len(3600.6), None);
        assert_eq!(len(-5.0), None);
        assert_eq!(len(f64::NAN), None);
    }

    #[test]
    fn the_address_carries_the_title_artist_album_and_length_encoded() {
        let q = Query::new("Rock & Roll?", "東京事変", Some("A/B"), Some(61.0)).unwrap();
        assert_eq!(
            q.get_url(BASE),
            "https://lrclib.net/api/get?track_name=Rock%20%26%20Roll%3F\
             &artist_name=%E6%9D%B1%E4%BA%AC%E4%BA%8B%E5%A4%89&album_name=A%2FB&duration=61"
        );
        let bare = Query::new("T", "A", None, None).unwrap();
        assert_eq!(
            bare.get_url(BASE),
            "https://lrclib.net/api/get?track_name=T&artist_name=A"
        );
    }

    #[test]
    fn the_key_ignores_case_and_spacing_but_not_the_song() {
        let a = Query::new("Hello  World", "Artist", Some("Album"), Some(200.0)).unwrap();
        let b = Query::new("hello world", "ARTIST", Some("album"), Some(200.2)).unwrap();
        assert_eq!(a.key(), b.key());
        assert_eq!(a.key().len(), 32);
        let other = Query::new("Hello World", "Artist", Some("Album"), Some(230.0)).unwrap();
        assert_ne!(a.key(), other.key());
        let no_album = Query::new("Hello World", "Artist", None, Some(200.0)).unwrap();
        assert_ne!(a.key(), no_album.key());
    }

    #[test]
    fn synced_lyrics_come_before_plain_ones() {
        let body = r#"{"id":1,"trackName":"Song","instrumental":false,
            "plainLyrics":"First\nSecond","syncedLyrics":"[00:01.00]First\n[00:02.50]Second"}"#;
        let Read::Answer(Answer::Found(l)) = read_reply(&reply(200, body)) else {
            panic!("found");
        };
        assert_eq!(
            l.synced,
            Some(vec![(1.0, "First".to_owned()), (2.5, "Second".to_owned())])
        );
    }

    #[test]
    fn plain_lyrics_alone_are_plain() {
        let body =
            r#"{"instrumental":false,"plainLyrics":"First\r\nSecond\n","syncedLyrics":null}"#;
        assert_eq!(
            read_reply(&reply(200, body)),
            Read::Answer(Answer::Found(Lyrics {
                synced: None,
                plain: Some("First\nSecond".to_owned()),
            }))
        );
        // Synced text with no time in it: the plain lyrics.
        let body = r#"{"plainLyrics":"Words","syncedLyrics":"no times here"}"#;
        let Read::Answer(Answer::Found(l)) = read_reply(&reply(200, body)) else {
            panic!("found");
        };
        assert_eq!((l.synced, l.plain.as_deref()), (None, Some("Words")));
    }

    #[test]
    fn an_instrumental_or_empty_lyrics_or_a_404_is_no_lyrics() {
        let instrumental = r#"{"instrumental":true,"plainLyrics":null,"syncedLyrics":null}"#;
        assert_eq!(
            read_reply(&reply(200, instrumental)),
            Read::Answer(Answer::None)
        );
        let blank = r#"{"instrumental":false,"plainLyrics":"  ","syncedLyrics":""}"#;
        assert_eq!(read_reply(&reply(200, blank)), Read::Answer(Answer::None));
        let missing =
            r#"{"code":404,"name":"TrackNotFound","message":"Failed to find specified track"}"#;
        assert_eq!(read_reply(&reply(404, missing)), Read::Answer(Answer::None));
    }

    #[test]
    fn a_broken_reply_or_a_server_error_is_not_an_answer() {
        assert!(matches!(
            read_reply(&reply(200, "<html>oops")),
            Read::Failed(_)
        ));
        assert!(matches!(read_reply(&reply(200, "[1,2]")), Read::Failed(_)));
        assert!(matches!(read_reply(&reply(500, "")), Read::Failed(_)));
        let mut limited = reply(429, "");
        limited.retry_after = Some(Duration::from_secs(30));
        assert_eq!(
            read_reply(&limited),
            Read::RateLimited(Some(Duration::from_secs(30)))
        );
    }

    #[test]
    fn found_lyrics_are_kept_and_never_asked_for_again() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path().join("lyrics"));
        let body = r#"{"syncedLyrics":"[00:01.00]Hi"}"#;
        let mut client = Lrclib::new(Fake::with(vec![ok(body)]), Some(cache.clone()));
        let (now, wall) = (Instant::now(), SystemTime::now());
        let first = client.lookup(&song(), now, wall);
        assert!(matches!(first, Outcome::Found(_)));
        // Years later, still kept, and no second request.
        let later = wall + Duration::from_secs(5 * 365 * 24 * 3600);
        assert_eq!(client.lookup(&song(), now, later), first);
        assert_eq!(client.fetch().asked.borrow().len(), 1);
        // Another client (the next run) reads the same file.
        let next = Lrclib::new(Fake::default(), Some(cache));
        assert_eq!(next.cached(&song(), later), Some(first));
    }

    #[test]
    fn no_lyrics_is_kept_for_a_week() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path());
        let mut client = Lrclib::new(
            Fake::with(vec![
                Ok(not_found()),
                Ok(not_found()),
                ok(r#"{"plainLyrics":"Now there are words"}"#),
            ]),
            Some(cache),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(client.lookup(&song(), now, wall), Outcome::None);
        // The song as tagged, then by its title and artist alone.
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        let six_days = wall + Duration::from_secs(6 * 24 * 3600);
        assert_eq!(client.lookup(&song(), now, six_days), Outcome::None);
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        // After the week, asked again.
        let eight_days = wall + Duration::from_secs(8 * 24 * 3600);
        assert!(matches!(
            client.lookup(&song(), now, eight_days),
            Outcome::Found(_)
        ));
        assert_eq!(client.fetch().asked.borrow().len(), 3);
    }

    fn not_found() -> Reply {
        reply(
            404,
            r#"{"code":404,"name":"TrackNotFound","message":"Failed to find specified track"}"#,
        )
    }

    const LOOSE: &str = "https://lrclib.net/api/get?track_name=Song&artist_name=Artist";

    #[test]
    fn a_miss_on_the_album_and_length_is_asked_again_by_title_and_artist() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path());
        let mut client = Lrclib::new(
            Fake::with(vec![Ok(not_found()), ok(r#"{"plainLyrics":"Words"}"#)]),
            Some(cache.clone()),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        let found = client.lookup(&song(), now, wall);
        assert!(matches!(found, Outcome::Found(_)));
        {
            let asked = client.fetch().asked.borrow();
            assert_eq!(asked.len(), 2);
            assert!(asked[0].contains("&album_name=Album&duration=200"));
            assert_eq!(asked[1], LOOSE);
        }
        // Kept under the song as tagged: the next open asks nothing.
        assert_eq!(client.cached(&song(), wall), Some(found.clone()));
        assert_eq!(client.lookup(&song(), now, wall), found);
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        // The loose query is not an entry of its own.
        let loose = Query::new("Song", "Artist", None, None).unwrap();
        assert_eq!(cache.get(&loose.key(), wall), None);
    }

    #[test]
    fn two_misses_are_kept_as_no_lyrics() {
        let tmp = tempfile::tempdir().unwrap();
        let mut client = Lrclib::new(
            Fake::with(vec![Ok(not_found()), Ok(not_found())]),
            Some(Cache::new(tmp.path())),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(client.lookup(&song(), now, wall), Outcome::None);
        assert_eq!(client.cached(&song(), wall), Some(Outcome::None));
        assert_eq!(client.fetch().asked.borrow().len(), 2);
    }

    #[test]
    fn a_rate_limit_on_the_second_ask_is_not_a_miss() {
        let tmp = tempfile::tempdir().unwrap();
        let mut limited = reply(429, "");
        limited.retry_after = Some(Duration::from_secs(30));
        let mut client = Lrclib::new(
            Fake::with(vec![
                Ok(not_found()),
                Ok(limited),
                Ok(not_found()),
                ok(r#"{"plainLyrics":"Words"}"#),
            ]),
            Some(Cache::new(tmp.path())),
        );
        let (t0, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(client.lookup(&song(), t0, wall), Outcome::Later);
        assert_eq!(client.cached(&song(), wall), None);
        assert!(client.blocked_until(t0).is_some());
        // Within the wait nothing is sent; after it, both asks again.
        assert_eq!(
            client.lookup(&song(), t0 + Duration::from_secs(10), wall),
            Outcome::Later
        );
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        let t = t0 + Duration::from_secs(31);
        assert_eq!(client.blocked_until(t), None);
        assert!(matches!(client.lookup(&song(), t, wall), Outcome::Found(_)));
        assert_eq!(client.fetch().asked.borrow().len(), 4);
    }

    #[test]
    fn an_error_on_the_second_ask_is_not_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let mut client = Lrclib::new(
            Fake::with(vec![Ok(not_found()), Err("offline".to_owned())]),
            Some(Cache::new(tmp.path())),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(client.lookup(&song(), now, wall), Outcome::Later);
        assert_eq!(client.cached(&song(), wall), None);
    }

    #[test]
    fn a_bare_query_or_an_instrumental_is_asked_once() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = Query::new("Song", "Artist", None, None).unwrap();
        let mut client = Lrclib::new(
            Fake::with(vec![
                Ok(not_found()),
                ok(r#"{"instrumental":true,"plainLyrics":null,"syncedLyrics":null}"#),
            ]),
            Some(Cache::new(tmp.path())),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(client.lookup(&bare, now, wall), Outcome::None);
        assert_eq!(client.fetch().asked.borrow().len(), 1);
        // A 200 that says "instrumental" is an answer, not a miss to ask again about.
        assert_eq!(client.lookup(&song(), now, wall), Outcome::None);
        assert_eq!(client.fetch().asked.borrow().len(), 2);
    }

    #[test]
    fn switched_off_between_the_asks_sends_nothing_more() {
        let mut client = Lrclib::new(
            Fake::with(vec![Ok(not_found()), ok(r#"{"plainLyrics":"Words"}"#)]),
            None,
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(
            client.lookup_while(&song(), now, wall, &|| false),
            Outcome::Later
        );
        assert_eq!(client.fetch().asked.borrow().len(), 1);
    }

    #[test]
    fn being_offline_or_a_broken_reply_is_not_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let mut client = Lrclib::new(
            Fake::with(vec![
                Err("offline".to_owned()),
                ok("not json"),
                Ok(reply(503, "")),
                ok(r#"{"plainLyrics":"Words"}"#),
            ]),
            Some(Cache::new(tmp.path())),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        for _ in 0..3 {
            assert_eq!(client.lookup(&song(), now, wall), Outcome::Later);
        }
        assert!(matches!(
            client.lookup(&song(), now, wall),
            Outcome::Found(_)
        ));
        assert_eq!(client.fetch().asked.borrow().len(), 4);
    }

    #[test]
    fn a_rate_limit_is_waited_out() {
        let mut limited = reply(429, "");
        limited.retry_after = Some(Duration::from_secs(30));
        let mut client = Lrclib::new(
            Fake::with(vec![
                Ok(limited),
                Ok(reply(429, "")),
                ok(r#"{"plainLyrics":"Words"}"#),
            ]),
            None,
        );
        let (t0, wall) = (Instant::now(), SystemTime::now());
        assert_eq!(client.lookup(&song(), t0, wall), Outcome::Later);
        // Within the 30 s nothing is sent.
        let t = t0 + Duration::from_secs(29);
        assert_eq!(client.lookup(&song(), t, wall), Outcome::Later);
        assert_eq!(client.fetch().asked.borrow().len(), 1);
        // After it, asked again; a 429 without a time waits the default minute.
        let t = t0 + Duration::from_secs(31);
        assert_eq!(client.lookup(&song(), t, wall), Outcome::Later);
        assert_eq!(
            client.lookup(&song(), t + RATE_LIMIT_WAIT - Duration::from_secs(1), wall),
            Outcome::Later
        );
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        assert!(matches!(
            client.lookup(&song(), t + RATE_LIMIT_WAIT, wall),
            Outcome::Found(_)
        ));
    }

    #[test]
    fn a_cache_file_that_cannot_be_read_is_no_answer() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path());
        let key = song().key();
        std::fs::write(tmp.path().join(format!("{key}.json")), "junk").unwrap();
        assert_eq!(cache.get(&key, SystemTime::now()), None);
        assert_eq!(cache.get("nothing", SystemTime::now()), None);
    }

    /// One LRCLIB entry as `/api/search` lists it.
    fn entry(id: u64, track: &str, artist: &str, duration: f64, synced: bool) -> String {
        let synced = if synced {
            r#""[00:01.00]Look at the stars""#
        } else {
            "null"
        };
        format!(
            r#"{{"id":{id},"name":"{track}","trackName":"{track}","artistName":"{artist}",
            "albumName":null,"duration":{duration},"instrumental":false,
            "plainLyrics":"Look at the stars","syncedLyrics":{synced},"lyricsfile":"x"}}"#
        )
    }

    fn list(entries: &[String]) -> Result<Reply, String> {
        ok(&format!("[{}]", entries.join(",")))
    }

    fn by_text(q: &str, duration: Option<f64>) -> Search {
        Search::text(q, duration).unwrap()
    }

    #[test]
    fn a_search_asks_by_free_text_or_by_title_and_artist() {
        let s = by_text("  YOASOBI   夜に駆ける ", Some(259.4));
        assert_eq!(s.words(), "YOASOBI 夜に駆ける");
        assert_eq!(s.duration, Some(259));
        assert_eq!(
            s.url(BASE),
            "https://lrclib.net/api/search?q=YOASOBI%20%E5%A4%9C%E3%81%AB%E9%A7%86%E3%81%91%E3%82%8B"
        );
        let f = Search::fields("Yellow", "Coldplay", None).unwrap();
        assert_eq!(
            f.url(BASE),
            "https://lrclib.net/api/search?track_name=Yellow&artist_name=Coldplay"
        );
        assert_eq!(f.words(), "Coldplay Yellow");
        assert_eq!(Search::text("   ", None), None);
        assert_eq!(Search::fields("Yellow", " ", None), None);
        // Typed text is cut, not sent whole.
        assert_eq!(by_text(&"a".repeat(1000), None).words().len(), TEXT_MAX);
        // The length is part of the key (the answers are ranked by it); spacing and case not.
        assert_eq!(
            by_text("Coldplay  yellow", Some(270.0)).key(),
            by_text("coldplay Yellow", Some(270.2)).key()
        );
        assert_ne!(
            by_text("Coldplay yellow", Some(270.0)).key(),
            by_text("Coldplay yellow", Some(200.0)).key()
        );
        assert_ne!(by_text("Coldplay Yellow", None).key(), f.key());
    }

    #[test]
    fn a_search_reply_lists_the_entries_with_lyrics() {
        let body = format!(
            "[{},{},{}]",
            entry(1, "Yellow", "Coldplay", 266.0, true),
            r#"{"id":2,"trackName":"Yellow (Instrumental)","artistName":"Coldplay","instrumental":true,"plainLyrics":null,"syncedLyrics":null}"#,
            r#"{"id":3,"trackName":"Yellow","artistName":"Coldplay","albumName":"Parachutes","duration":null,"instrumental":false,"plainLyrics":"Words","syncedLyrics":null}"#,
        );
        let SearchRead::Found(found) = read_search(&reply(200, &body)) else {
            panic!("found");
        };
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, 1);
        assert!(found[0].synced());
        assert_eq!(found[0].album, "");
        assert_eq!(found[0].duration, Some(266.0));
        assert_eq!(found[1].album, "Parachutes");
        assert_eq!(found[1].duration, None);
        assert_eq!(found[1].lyrics.plain.as_deref(), Some("Words"));
        assert!(!found[1].synced());
        assert_eq!(
            read_search(&reply(200, "[]")),
            SearchRead::Found(Vec::new())
        );
        assert!(matches!(
            read_search(&reply(200, "{}")),
            SearchRead::Failed(_)
        ));
        assert!(matches!(
            read_search(&reply(429, "")),
            SearchRead::RateLimited(None)
        ));
    }

    fn cand(id: u64, track: &str, artist: &str, duration: f64, synced: bool) -> Candidate {
        let SearchRead::Found(mut f) = read_search(&reply(
            200,
            &format!("[{}]", entry(id, track, artist, duration, synced)),
        )) else {
            panic!("read");
        };
        f.remove(0)
    }

    #[test]
    fn the_names_count_most_then_the_length_then_synced_lyrics() {
        let search = by_text("Coldplay Yellow", Some(269.0));
        let ranked = rank(
            vec![
                cand(1, "Yellow", "Coldplay", 320.0, true),
                cand(2, "Fix You", "Coldplay", 269.0, true),
                cand(3, "Yellow", "Coldplay", 270.0, false),
                cand(
                    4,
                    "Coldplay - Yellow (Official Video)",
                    "Coldplay",
                    268.0,
                    true,
                ),
            ],
            &search,
        );
        let ids: Vec<u64> = ranked.iter().map(|c| c.id).collect();
        // The right name and length with synced lyrics, then plain, then the right name at a
        // far length; another song of the right length is last.
        assert_eq!(ids, vec![4, 3, 1, 2]);
        // Without the song's length, the names decide.
        let ranked = rank(
            vec![
                cand(2, "Fix You", "Coldplay", 269.0, true),
                cand(1, "Yellow", "Coldplay", 320.0, false),
            ],
            &by_text("Coldplay Yellow", None),
        );
        assert_eq!(ranked[0].id, 1);
        // "Title Artist" as well as "Artist Title".
        let ranked = rank(
            vec![
                cand(2, "Fix You", "Coldplay", 269.0, true),
                cand(1, "Yellow", "Coldplay", 269.0, true),
            ],
            &by_text("Yellow Coldplay", Some(269.0)),
        );
        assert_eq!(ranked[0].id, 1);
    }

    fn wanted(title: &str, artist: Option<&str>, duration: f64) -> Wanted {
        Wanted {
            title: title.to_owned(),
            artist: artist.map(str::to_owned),
            duration: Some(duration),
        }
    }

    #[test]
    fn a_karaoke_file_takes_its_artists_lyrics_not_the_closest_length() {
        // The owner's file: YOASOBI 「アンデッド」, off vocal, 3:04. Hollywood Undead's entry is a
        // second closer in length; the artist decides.
        let found = vec![
            cand(1, "Undead", "Hollywood Undead", 183.0, true),
            cand(2, "アンデッド", "YOASOBI", 182.0, true),
        ];
        let tagged = wanted("アンデッド (Off Vocal)", Some("YOASOBI"), 184.0);
        assert_eq!(auto_pick(&found, &tagged), Some(1));
        // Even were both entries named alike, and the other one closer.
        let alike = vec![
            cand(1, "アンデッド", "Hollywood Undead", 184.0, true),
            cand(2, "アンデッド", "YOASOBI", 182.0, true),
        ];
        assert_eq!(auto_pick(&alike, &tagged), Some(1));
        // No tags: the file's name says the same.
        let named = match crate::names::from_file_name("YOASOBI - アンデッド (Off Vocal).m4a")
        {
            crate::names::Guess::Song { artist, title } => Wanted {
                title,
                artist,
                duration: Some(184.0),
            },
            crate::names::Guess::NotSong => panic!("a song"),
        };
        assert_eq!(auto_pick(&found, &named), Some(1));
        // Width, case, brackets and the words of a karaoke version do not count.
        assert_eq!(bare_title("アンデッド(カラオケ)"), "アンデッド");
        assert_eq!(bare_title("アンデッド -off vocal ver.-"), "アンデッド");
        assert_eq!(bare_title("Yellow [Instrumental]"), "yellow");
        assert_eq!(bare_title("Ｙｅｌｌｏｗ (Karaoke Version)"), "yellow");
        assert_eq!(bare_artist("YOASOBI feat. Ayase"), "yoasobi");
        // Credits split into whole names; a leading "FT" is a name's own.
        assert_eq!(bare_artist("FT Island"), "ft island");
        assert_eq!(
            artist_names("米津玄師、菅田将暉 & Ado × Vaundy ft. X / Y"),
            ["米津玄師", "菅田将暉", "ado", "vaundy", "x", "y"]
        );
        assert!(same_artist("YOASOBI", "YOASOBI, Ayase"));
        assert!(same_artist("ＹＯＡＳＯＢＩ", "yoasobi"));
        assert!(!same_artist("Queen", "Queen Latifah"));
        assert!(!same_artist("Queen", "Hollywood Undead"));
        // The ranking lists YOASOBI's first too.
        let ranked = rank(found, &by_text("YOASOBI アンデッド", Some(184.0)));
        assert_eq!(ranked[0].id, 2);
    }

    #[test]
    fn synced_lyrics_win_among_matches_and_nothing_unclear_is_picked() {
        let song = wanted("Yellow", Some("Coldplay"), 269.0);
        let found = vec![
            cand(1, "Yellow", "Coldplay", 269.0, false),
            cand(
                2,
                "Coldplay - Yellow (Official Video)",
                "Coldplay feat. X",
                267.0,
                true,
            ),
        ];
        assert_eq!(auto_pick(&found, &song), Some(1));
        // The same song plain only: it is the song all the same.
        assert_eq!(auto_pick(&found[..1], &song), Some(0));
        // Another artist, another title, or a length far off: not the song.
        assert_eq!(
            auto_pick(&[cand(1, "Yellow", "Katy Perry", 269.0, true)], &song),
            None
        );
        assert_eq!(
            auto_pick(&[cand(1, "Fix You", "Coldplay", 269.0, true)], &song),
            None
        );
        assert_eq!(
            auto_pick(&[cand(1, "Yellow", "Coldplay", 320.0, true)], &song),
            None
        );
        assert_eq!(auto_pick(&[], &song), None);
        // A file that names no artist: one artist among the matches, and a length that agrees.
        let untagged = wanted("Yellow", None, 269.0);
        assert_eq!(
            auto_pick(&[cand(1, "Yellow", "Coldplay", 270.0, true)], &untagged),
            Some(0)
        );
        assert_eq!(
            auto_pick(&[cand(1, "Yellow", "Coldplay", 280.0, true)], &untagged),
            None
        );
        assert_eq!(
            auto_pick(
                &[
                    cand(1, "Yellow", "Coldplay", 270.0, true),
                    cand(2, "Yellow", "Katy Perry", 268.0, true),
                ],
                &untagged
            ),
            None
        );
    }

    #[test]
    fn the_same_song_again_is_listed_once_and_five_at_most() {
        let mut found: Vec<Candidate> = (0..8)
            .map(|i| {
                cand(
                    i,
                    "Coldplay - Yellow (Official Video)",
                    "Coldplay",
                    272.0 + (i % 2) as f64 * 0.5,
                    true,
                )
            })
            .collect();
        found.extend((10..20).map(|i| {
            cand(
                i,
                &format!("Song {i}"),
                "Someone",
                200.0 + i as f64 * 10.0,
                true,
            )
        }));
        let ranked = rank(found, &by_text("Coldplay Yellow", Some(272.0)));
        assert_eq!(ranked.len(), KEEP);
        assert_eq!(
            ranked.iter().filter(|c| c.artist == "Coldplay").count(),
            1,
            "{ranked:?}"
        );
    }

    #[test]
    fn search_answers_are_kept_and_misses_for_a_week() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path());
        let mut client = Lrclib::new(
            Fake::with(vec![
                list(&[entry(1, "Yellow", "Coldplay", 269.0, true)]),
                ok("[]"),
                ok("[]"),
            ]),
            Some(cache.clone()),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        let search = by_text("Coldplay Yellow", Some(269.0));
        let found = client.search_while(&search, now, wall, &|| true).unwrap();
        assert_eq!(found.len(), 1);
        // Asked once; the next run reads the file.
        assert_eq!(
            client.search_while(&search, now, wall, &|| true),
            Some(found.clone())
        );
        assert_eq!(client.fetch().asked.borrow().len(), 1);
        let later = wall + Duration::from_secs(365 * 24 * 3600);
        assert_eq!(cache.found(&search.key(), later), Some(found));
        // Nothing found: kept for a week, then asked again.
        let none = by_text("Nobody Nothing", None);
        assert_eq!(
            client.search_while(&none, now, wall, &|| true),
            Some(Vec::new())
        );
        let six_days = wall + Duration::from_secs(6 * 24 * 3600);
        assert_eq!(
            client.search_while(&none, now, six_days, &|| true),
            Some(Vec::new())
        );
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        let eight_days = wall + Duration::from_secs(8 * 24 * 3600);
        assert_eq!(
            client.search_while(&none, now, eight_days, &|| true),
            Some(Vec::new())
        );
        assert_eq!(client.fetch().asked.borrow().len(), 3);
        // A search's file is not a song's answer, nor the other way round.
        assert_eq!(cache.get(&search.key(), wall), None);
        cache.put(&song().key(), &Answer::None, wall).unwrap();
        assert_eq!(cache.found(&song().key(), wall), None);
    }

    #[test]
    fn a_search_by_title_and_artist_that_finds_nothing_is_asked_as_text_once() {
        let tmp = tempfile::tempdir().unwrap();
        let mut client = Lrclib::new(
            Fake::with(vec![
                ok("[]"),
                list(&[entry(7, "Yellow", "Coldplay", 269.0, false)]),
            ]),
            Some(Cache::new(tmp.path())),
        );
        let (now, wall) = (Instant::now(), SystemTime::now());
        let search = Search::fields("Yellow", "Coldplay", Some(269.0)).unwrap();
        let found = client.search_while(&search, now, wall, &|| true).unwrap();
        assert_eq!(found[0].id, 7);
        let asked = client.fetch().asked.borrow().clone();
        assert_eq!(
            asked,
            vec![
                "https://lrclib.net/api/search?track_name=Yellow&artist_name=Coldplay".to_owned(),
                "https://lrclib.net/api/search?q=Coldplay%20Yellow".to_owned(),
            ]
        );
        // Switched off between the two: nothing more is sent, nothing kept.
        let mut client = Lrclib::new(Fake::with(vec![ok("[]")]), None);
        assert_eq!(client.search_while(&search, now, wall, &|| false), None);
        assert_eq!(client.fetch().asked.borrow().len(), 1);
    }

    #[test]
    fn a_search_without_an_answer_is_not_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let mut limited = reply(429, "");
        limited.retry_after = Some(Duration::from_secs(30));
        let mut client = Lrclib::new(
            Fake::with(vec![
                Err("offline".to_owned()),
                Ok(limited),
                list(&[entry(1, "Yellow", "Coldplay", 269.0, true)]),
            ]),
            Some(Cache::new(tmp.path())),
        );
        let (t0, wall) = (Instant::now(), SystemTime::now());
        let search = by_text("Coldplay Yellow", None);
        assert_eq!(client.search_while(&search, t0, wall, &|| true), None);
        assert_eq!(client.search_while(&search, t0, wall, &|| true), None);
        // Within the wait nothing is sent; after it, asked again.
        assert_eq!(
            client.search_while(&search, t0 + Duration::from_secs(5), wall, &|| true),
            None
        );
        assert_eq!(client.fetch().asked.borrow().len(), 2);
        let found = client.search_while(&search, t0 + Duration::from_secs(31), wall, &|| true);
        assert_eq!(found.map(|f| f.len()), Some(1));
    }

    #[test]
    fn a_pick_is_kept_for_the_file_and_can_be_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::new(tmp.path());
        let wall = SystemTime::now();
        let file = "v1:1234:00ff";
        assert_eq!(cache.pick(file), None);
        let chosen = cand(5, "Yellow", "Coldplay", 269.0, true);
        cache
            .keep_pick(file, &Pick::Chosen(chosen.clone()), wall)
            .unwrap();
        // The next run reads it back, lyrics and all.
        assert_eq!(
            Cache::new(tmp.path()).pick(file),
            Some(Pick::Chosen(chosen))
        );
        assert_eq!(cache.pick("v1:1234:00fe"), None);
        cache.keep_pick(file, &Pick::Declined, wall).unwrap();
        assert_eq!(cache.pick(file), Some(Pick::Declined));
        // Its own folder: not a song's answer.
        assert!(tmp.path().join("picked").is_dir());
    }
}
