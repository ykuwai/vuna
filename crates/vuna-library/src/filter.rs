//! Filters and sort orders for search results (D-059).
//!
//! The search itself (which videos match the words) lives elsewhere; this module narrows and
//! orders what it found. It is used by the search results page (which also lists files that
//! vuna has never opened) and by the MCP `search_library` tool (known videos only), so it works
//! on plain [`Candidate`]s: a path, what the library knows about it ([`Facts`], read with
//! [`Library::path_facts`]) and, only when something needs them, the file's size and date.

use crate::{Library, Result, db, path_to_db};
use rusqlite::params_from_iter;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use vuna_core::MediaId;

/// A video counts as watched to the end past this fraction of its length: the end of the range
/// where "continue watching" offers to resume (D-013).
pub const FINISHED_FRACTION: f64 = 0.95;
/// Below this fraction of its length a video counts as not started (D-013's lower bound).
pub const STARTED_FRACTION: f64 = 0.03;
/// When the length is not known, a saved position this far in (seconds) counts as started.
const STARTED_SECONDS: f64 = 10.0;

/// How the results are ordered. Videos marked "not interested" always come last (D-034).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SearchSort {
    /// The order the search found them in: videos vuna knows, newest first, then the rest.
    #[default]
    Relevance,
    /// Watched most recently first; videos never opened last.
    LastWatched,
    /// File modified most recently first.
    Modified,
    /// Shortest first; videos of unknown length last.
    Shortest,
    /// Longest first; videos of unknown length last.
    Longest,
    /// By title, "ep2" before "ep10".
    Title,
    /// Largest file first.
    Largest,
}

impl SearchSort {
    /// In the order the UI lists them.
    pub const ALL: [SearchSort; 7] = [
        SearchSort::Relevance,
        SearchSort::LastWatched,
        SearchSort::Modified,
        SearchSort::Shortest,
        SearchSort::Longest,
        SearchSort::Title,
        SearchSort::Largest,
    ];

    /// The name the MCP tool accepts.
    pub fn name(self) -> &'static str {
        match self {
            SearchSort::Relevance => "relevance",
            SearchSort::LastWatched => "last_watched",
            SearchSort::Modified => "modified",
            SearchSort::Shortest => "shortest",
            SearchSort::Longest => "longest",
            SearchSort::Title => "title",
            SearchSort::Largest => "largest",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// Where a video is in being watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchState {
    Unwatched,
    Partial,
    Finished,
}

/// Which [`WatchState`]s pass. None chosen means all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct WatchStates {
    pub unwatched: bool,
    pub partial: bool,
    pub finished: bool,
}

impl WatchStates {
    pub fn any(self) -> bool {
        self.unwatched || self.partial || self.finished
    }

    fn allows(self, state: WatchState) -> bool {
        !self.any()
            || match state {
                WatchState::Unwatched => self.unwatched,
                WatchState::Partial => self.partial,
                WatchState::Finished => self.finished,
            }
    }
}

/// How recently a file was added or changed. Rolling windows back from now, like YouTube's
/// upload date: 24 hours, 7, 30 and 365 days.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddedWithin {
    Today,
    Week,
    Month,
    Year,
}

impl AddedWithin {
    pub const ALL: [AddedWithin; 4] = [
        AddedWithin::Today,
        AddedWithin::Week,
        AddedWithin::Month,
        AddedWithin::Year,
    ];

    pub fn seconds(self) -> i64 {
        const DAY: i64 = 24 * 3600;
        match self {
            AddedWithin::Today => DAY,
            AddedWithin::Week => 7 * DAY,
            AddedWithin::Month => 30 * DAY,
            AddedWithin::Year => 365 * DAY,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AddedWithin::Today => "today",
            AddedWithin::Week => "week",
            AddedWithin::Month => "month",
            AddedWithin::Year => "year",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// The conditions and the order of a search. All conditions must hold (AND); the values within
/// `folders` and `states` are alternatives (OR). The default keeps everything, in the order the
/// search found it. `Eq + Hash` so it can be part of a page's identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct SearchFilter {
    /// At least this long (seconds). Videos of unknown length never pass a length condition.
    pub min_secs: Option<u32>,
    /// At most this long (seconds).
    pub max_secs: Option<u32>,
    /// Inside one of these folders (or below). Kept sorted, see [`SearchFilter::normalize`].
    pub folders: Vec<PathBuf>,
    pub states: WatchStates,
    /// In the favorites.
    pub favorite: bool,
    /// Has at least one bookmark (chapters the user made or scene detection found).
    pub bookmarks: bool,
    /// The file was added or changed within this time.
    pub added: Option<AddedWithin>,
    /// Leave out the videos marked "not interested" (they are otherwise listed last).
    pub hide_not_interested: bool,
    pub sort: SearchSort,
}

impl SearchFilter {
    /// Puts the parts in a canonical form (folders sorted, without repeats, a length range the
    /// right way round), so equal conditions compare equal.
    pub fn normalize(&mut self) {
        self.folders.sort();
        self.folders.dedup();
        if let (Some(min), Some(max)) = (self.min_secs, self.max_secs)
            && min > max
        {
            self.min_secs = Some(max);
            self.max_secs = Some(min);
        }
    }

    /// No condition and the default order.
    pub fn is_default(&self) -> bool {
        *self == SearchFilter::default()
    }

    /// How many groups of conditions are on (the order does not count).
    pub fn active_count(&self) -> usize {
        [
            self.min_secs.is_some() || self.max_secs.is_some(),
            !self.folders.is_empty(),
            self.states.any(),
            self.favorite,
            self.bookmarks,
            self.added.is_some(),
            self.hide_not_interested,
        ]
        .into_iter()
        .filter(|on| *on)
        .count()
    }

    pub fn has_conditions(&self) -> bool {
        self.active_count() > 0
    }

    /// The same conditions without the length range: for counting what a length condition
    /// leaves out because the length is not known.
    pub fn without_length(&self) -> SearchFilter {
        SearchFilter {
            min_secs: None,
            max_secs: None,
            ..self.clone()
        }
    }

    /// The same conditions without the folders: for counting how many videos each folder
    /// would add.
    pub fn without_folders(&self) -> SearchFilter {
        SearchFilter {
            folders: Vec::new(),
            ..self.clone()
        }
    }

    /// Whether the file's size and date are needed to apply this (a date condition or a sort
    /// by date or size). Reading them costs a `stat` per file, so it is only done then.
    pub fn needs_file_meta(&self) -> bool {
        self.added.is_some() || matches!(self.sort, SearchSort::Modified | SearchSort::Largest)
    }

    /// Every condition that needs nothing from the file itself. Run this first, to `stat` only
    /// what may still pass.
    pub fn matches_without_file(&self, c: &Candidate) -> bool {
        let f = &c.facts;
        if self.hide_not_interested && f.not_interested {
            return false;
        }
        if self.min_secs.is_some() || self.max_secs.is_some() {
            let Some(d) = f.duration.filter(|d| d.is_finite()) else {
                return false;
            };
            if self.min_secs.is_some_and(|m| d < f64::from(m))
                || self.max_secs.is_some_and(|m| d > f64::from(m))
            {
                return false;
            }
        }
        if !self.folders.is_empty() && !self.folders.iter().any(|d| c.path.starts_with(d)) {
            return false;
        }
        if !self.states.allows(f.state()) {
            return false;
        }
        if self.favorite && !f.favorite {
            return false;
        }
        !(self.bookmarks && f.bookmarks == 0)
    }

    /// Whether `c` passes every condition. `now` is unix seconds.
    pub fn matches(&self, c: &Candidate, now: i64) -> bool {
        self.matches_without_file(c)
            && self
                .added
                .is_none_or(|a| c.modified.is_some_and(|m| m >= now - a.seconds()))
    }
}

/// What the library knows about a video, found by its path.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    pub media: Option<MediaId>,
    /// Seconds, when the video was ever opened (or its length otherwise recorded).
    pub duration: Option<f64>,
    /// The saved position.
    pub position: Option<f64>,
    /// In the favorites (the favorite videos, not favorite bookmarks).
    pub favorite: bool,
    /// How many bookmarks it has (any kind).
    pub bookmarks: u32,
    pub not_interested: bool,
    /// Unix seconds it was last opened, if it ever was (a path only remembered does not count).
    pub last_watched: Option<i64>,
}

impl Facts {
    pub fn state(&self) -> WatchState {
        let Some(position) = self.position else {
            return WatchState::Unwatched;
        };
        match self.duration {
            Some(d) if d > 0.0 => {
                let fraction = position / d;
                if fraction > FINISHED_FRACTION {
                    WatchState::Finished
                } else if fraction < STARTED_FRACTION {
                    WatchState::Unwatched
                } else {
                    WatchState::Partial
                }
            }
            _ if position >= STARTED_SECONDS => WatchState::Partial,
            _ => WatchState::Unwatched,
        }
    }
}

/// One search result to be filtered and ordered.
#[derive(Debug, Clone, Default)]
pub struct Candidate {
    pub path: PathBuf,
    /// The title as shown (it decides the title order).
    pub title: String,
    pub facts: Facts,
    /// Unix seconds, read from the file only when [`SearchFilter::needs_file_meta`].
    pub modified: Option<i64>,
    /// Bytes, likewise.
    pub size: Option<u64>,
}

impl Candidate {
    /// Fills in `modified` and `size` from the file (left empty if it can't be read).
    pub fn read_file_meta(&mut self) {
        if let Ok(meta) = std::fs::metadata(&self.path) {
            self.size = Some(meta.len());
            self.modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_secs()).ok());
        }
    }
}

/// The indexes of the candidates that pass `filter`, in the order `filter.sort` gives. The
/// ones marked not interested come last whatever the order; ties keep the input order.
pub fn select(filter: &SearchFilter, items: &[Candidate], now: i64) -> Vec<usize> {
    let mut picked: Vec<usize> = (0..items.len())
        .filter(|&i| filter.matches(&items[i], now))
        .collect();
    // Bigger first, and what is unknown after everything known.
    fn desc<T: PartialOrd>(a: Option<T>, b: Option<T>) -> Ordering {
        match (a, b) {
            (Some(x), Some(y)) => y.partial_cmp(&x).unwrap_or(Ordering::Equal),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
    }
    let duration = |i: usize| items[i].facts.duration.filter(|d| d.is_finite());
    match filter.sort {
        SearchSort::Relevance => {}
        SearchSort::LastWatched => {
            picked.sort_by(|&a, &b| desc(items[a].facts.last_watched, items[b].facts.last_watched))
        }
        SearchSort::Modified => picked.sort_by(|&a, &b| desc(items[a].modified, items[b].modified)),
        SearchSort::Longest => picked.sort_by(|&a, &b| desc(duration(a), duration(b))),
        SearchSort::Shortest => picked.sort_by(|&a, &b| match (duration(a), duration(b)) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }),
        SearchSort::Title => {
            let keys: HashMap<usize, String> = picked
                .iter()
                .map(|&i| (i, items[i].title.to_lowercase()))
                .collect();
            picked.sort_by(|a, b| natural_cmp(&keys[a], &keys[b]));
        }
        SearchSort::Largest => picked.sort_by(|&a, &b| desc(items[a].size, items[b].size)),
    }
    picked.sort_by_key(|&i| items[i].facts.not_interested);
    picked
}

/// Case-sensitive comparison where runs of digits compare as numbers ("ep2" < "ep10").
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let run = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(c) = it.next_if(char::is_ascii_digit) {
                        digits.push(c);
                    }
                    digits.trim_start_matches('0').to_owned()
                };
                let (x, y) = (run(&mut a), run(&mut b));
                // Longer means bigger once leading zeros are gone.
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Paths per `IN (...)` list, well under SQLite's limit on bound values.
const CHUNK: usize = 400;

impl Library {
    /// What the library knows about each of `paths` (a path it does not know is left out). Paths
    /// are looked up as given: pass canonical ones, as the library records them.
    pub fn path_facts(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, Facts>> {
        let mut out = HashMap::new();
        let conn = self.lock();
        for chunk in paths.chunks(CHUNK) {
            let marks = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT p.path, m.id, COALESCE(b.duration, m.duration), b.position,
                        EXISTS (SELECT 1 FROM favorite f WHERE f.media = m.id),
                        (SELECT COUNT(*) FROM bookmark k WHERE k.media = m.id),
                        EXISTS (SELECT 1 FROM not_interested n WHERE n.media = m.id),
                        (SELECT MAX(w.last_seen) FROM media_path w
                         WHERE w.media = m.id AND w.watched = 1)
                 FROM media_path p
                 JOIN media m ON m.id = p.media
                 LEFT JOIN playback b ON b.media = m.id
                 WHERE p.path IN ({marks})
                 ORDER BY p.seq"
            );
            let mut stmt = conn.prepare_cached(&sql).map_err(db)?;
            let rows = stmt
                .query_map(
                    params_from_iter(chunk.iter().map(|p| path_to_db(p))),
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<f64>>(2)?,
                            row.get::<_, Option<f64>>(3)?,
                            row.get::<_, bool>(4)?,
                            row.get::<_, i64>(5)?,
                            row.get::<_, bool>(6)?,
                            row.get::<_, Option<i64>>(7)?,
                        ))
                    },
                )
                .map_err(db)?;
            for row in rows {
                let (path, id, duration, position, favorite, bookmarks, not_interested, last) =
                    row.map_err(db)?;
                out.insert(
                    PathBuf::from(path),
                    Facts {
                        media: Some(crate::parse_id(id)?),
                        duration: duration.filter(|d| *d > 0.0),
                        position,
                        favorite,
                        bookmarks: u32::try_from(bookmarks).unwrap_or(u32::MAX),
                        not_interested,
                        last_watched: last,
                    },
                );
            }
        }
        Ok(out)
    }

    /// [`Library::search`] narrowed and ordered by `filter`: at most `limit` videos. The
    /// conditions are applied to everything the search found, not to its first `limit`. The
    /// default filter gives exactly what `search` gives.
    pub fn search_filtered(
        &self,
        query: &str,
        filter: &SearchFilter,
        limit: usize,
    ) -> Result<Vec<crate::KnownMedia>> {
        /// Most videos considered for one query.
        const POOL: usize = 20_000;
        if filter.is_default() {
            return self.search(query, limit);
        }
        let mut filter = filter.clone();
        filter.folders = filter
            .folders
            .iter()
            .map(|d| resolve_dir(d))
            .collect::<Vec<_>>();
        let found = self.search(query, POOL)?;
        let paths: Vec<PathBuf> = found.iter().map(|k| k.path.clone()).collect();
        let facts = self.path_facts(&paths)?;
        let mut items: Vec<Candidate> = found
            .iter()
            .map(|k| Candidate {
                path: k.path.clone(),
                title: if k.title.is_empty() {
                    k.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    k.title.clone()
                },
                facts: facts.get(&k.path).cloned().unwrap_or_else(|| Facts {
                    media: Some(k.media.clone()),
                    duration: k.duration,
                    ..Facts::default()
                }),
                ..Candidate::default()
            })
            .collect();
        let now = crate::now();
        if filter.needs_file_meta() {
            for c in items.iter_mut().filter(|c| filter.matches_without_file(c)) {
                c.read_file_meta();
            }
        }
        Ok(select(&filter, &items, now)
            .into_iter()
            .take(limit)
            .map(|i| found[i].clone())
            .collect())
    }
}

/// `dir` in the form the library records paths in (real case, no symlinks in between), as far
/// as the file system tells; otherwise as given.
fn resolve_dir(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| dir.to_path_buf())
}

/// Windows' `\\?\C:\...` form back to `C:\...` (the library stores the plain one).
fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}
