//! Search (`/`): videos vuna knows (the library: titles, file names, bookmark titles and
//! notes), files of every kind (videos, photos, songs) whose memo or tags hold the words, and the
//! video files inside the sidebar folders, matched by name and folder.
//!
//! The sidebar folders are walked once into a small in-memory index (file paths only) that
//! later keystrokes reuse. The walk is bounded (depth, count, time), follows no symlinks,
//! skips hidden, system and unreadable folders, and is rebuilt when the folders change. While
//! the file watcher (`watch.rs`) holds a watch on every folder, the index is kept up to date by
//! inserting and removing the changed paths ([`apply`]); only without it does the index age
//! and get walked again (and as a safety net, after half an hour anyway).

use crate::folder::is_video_file;
use crate::folder::{
    canonical, file_name, natural_cmp, now_secs, outermost, stem_title, title_or_name,
};
use crate::home::{NotInterested, VideoEntry, file_entry};
use crate::sync::MutexExt;
use crate::watch::Change;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};
use vuna_core::MediaId;
use vuna_library::{
    Candidate, Facts, KnownMedia, Library, SearchFilter, StoredKind, StoredKinds, tag_key,
};

/// Results shown at most.
pub const MAX_RESULTS: usize = 120;
/// Folder levels below a sidebar folder that are searched.
pub const MAX_DEPTH: usize = 12;
/// Files and folders the walk looks at before it stops (a sidebar folder can be a whole drive).
const MAX_ENTRIES: usize = 60_000;
/// How long one walk may take.
const MAX_WALK: Duration = Duration::from_secs(3);
/// How long an index is reused before it is walked again (files come and go).
const INDEX_TTL: Duration = Duration::from_secs(60);
/// How long an index that the watcher keeps current is trusted before the next search walks it
/// again anyway: a folder on a network drive does not tell this machine about other machines'
/// changes, and a lost notification must not stay wrong for good.
const LIVE_TTL: Duration = Duration::from_secs(30 * 60);

/// A file found in a sidebar folder, with its path as it is matched: lowercased and folded,
/// from the sidebar folder's own name down (so a folder name finds everything inside it).
#[derive(Clone)]
struct Indexed {
    path: PathBuf,
    /// Folded file name (without the folders).
    name: String,
    /// Folded path from the sidebar folder's name, "downloads/lectures/lesson1.mp4".
    key: String,
}

struct Index {
    roots: Vec<PathBuf>,
    /// The folders the walk started from (canonical, outermost only) with the sidebar name each
    /// is matched under, to give a path found later the same key a walk would.
    bases: Vec<(PathBuf, String)>,
    built: Instant,
    files: Arc<Vec<Indexed>>,
    /// The watcher held a watch on every folder from before the walk, and the walk saw all of
    /// them: the index is kept current without walking again.
    live: bool,
}

impl Index {
    fn is_fresh(&self, roots: &[PathBuf]) -> bool {
        self.roots == roots
            && !RESCAN.load(Ordering::Acquire)
            && ((self.live && crate::watch::is_complete() && self.built.elapsed() < LIVE_TTL)
                || self.built.elapsed() < INDEX_TTL)
    }
}

/// Changes the watcher reported while the index was locked by a walk; applied when it is done.
static PENDING: Mutex<Vec<Change>> = Mutex::new(Vec::new());
/// Events were lost: the next search walks again.
static RESCAN: AtomicBool = AtomicBool::new(false);

/// The one index; held locked while it is being built, so a keystroke arriving meanwhile
/// waits for that walk instead of starting another one.
static INDEX: Mutex<Option<Index>> = Mutex::new(None);

/// Lowercase and composed (NFC: macOS stores "が" as "か" plus a combining mark), with
/// full-width ASCII (as typed with an IME) turned into ordinary ASCII and the ideographic
/// space into a plain one, so "ｅｐ２" finds "ep2".
pub fn fold(s: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
        .normalize(s)
        .chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// The words of a query (folded); every one must match.
pub fn terms(query: &str) -> Vec<String> {
    fold(query).split_whitespace().map(str::to_owned).collect()
}

/// What a search found: videos vuna knows (newest first), then files from the sidebar folders
/// that aren't among them (the ones matched by file name first, then by folder).
pub struct Found {
    pub known: Vec<KnownMedia>,
    pub files: Vec<PathBuf>,
}

/// Most known videos, and most videos in all, [`find_all`] looks at.
const POOL_KNOWN: usize = 2_000;
const POOL_ALL: usize = 22_000;

/// How far a search looks into the memos and tags ([`Library::search_notes`]).
#[derive(Clone, Copy)]
struct NotesScope {
    /// Files found by notes for one word, at most.
    cap: usize,
    /// Words shorter than this (in characters) are not looked for in the notes: one letter
    /// typed would match nearly every memo.
    min_chars: usize,
}

/// The results page: every match.
const NOTES_ALL: NotesScope = NotesScope {
    cap: 2_000,
    min_chars: 1,
};
/// The suggestions under the box, asked for on every keystroke.
const NOTES_SUGGEST: NotesScope = NotesScope {
    cap: 200,
    min_chars: 2,
};

/// What the suggestions under the box list: the first [`MAX_RESULTS`], with fewer notes looked
/// at, none for a one-letter word, and given up (an empty result) as soon as `live` says the
/// typing has moved on. Blocking (database and, the first time, a walk of the sidebar folders):
/// call on a worker.
pub fn find_suggestions(
    lib: &Library,
    query: &str,
    roots: &[PathBuf],
    live: &dyn Fn() -> bool,
) -> Found {
    find_within(
        lib,
        query,
        roots,
        MAX_RESULTS,
        MAX_RESULTS,
        NOTES_SUGGEST,
        live,
    )
}

/// Like [`find_suggestions`], but without stopping at the first [`MAX_RESULTS`]: the results page filters and
/// orders everything that matches (D-059) and only then cuts the list. Blocking, like `find_suggestions`.
pub fn find_all(lib: &Library, query: &str, roots: &[PathBuf]) -> Found {
    find_within(lib, query, roots, POOL_KNOWN, POOL_ALL, NOTES_ALL, &|| true)
}

/// At most `known_cap` known videos and `cap` videos in all.
fn find_within(
    lib: &Library,
    query: &str,
    roots: &[PathBuf],
    known_cap: usize,
    cap: usize,
    notes: NotesScope,
    live: &dyn Fn() -> bool,
) -> Found {
    // `#travel`: the files with the tag `travel`, most recently tagged first.
    if let Some(name) = vuna_library::tag_query(query) {
        return Found {
            known: tagged(lib, &name, known_cap),
            files: Vec::new(),
        };
    }
    let words = terms(query);
    if words.is_empty() {
        return Found {
            known: Vec::new(),
            files: Vec::new(),
        };
    }
    let known = known_matching(lib, &words, known_cap, notes, live);
    if !live() {
        return Found {
            known: Vec::new(),
            files: Vec::new(),
        };
    }
    let seen: std::collections::HashSet<&Path> = known.iter().map(|k| k.path.as_path()).collect();
    let index = index_for(roots);
    let mut by_name: Vec<&Indexed> = Vec::new();
    let mut by_folder: Vec<&Indexed> = Vec::new();
    for f in index.iter() {
        if seen.contains(f.path.as_path()) || !words.iter().all(|w| f.key.contains(w.as_str())) {
            continue;
        }
        if words.iter().all(|w| f.name.contains(w.as_str())) {
            by_name.push(f);
        } else {
            by_folder.push(f);
        }
    }
    let order = |a: &&Indexed, b: &&Indexed| natural_cmp(&a.key, &b.key);
    by_name.sort_by(order);
    by_folder.sort_by(order);
    let room = cap.saturating_sub(known.len());
    let files = by_name
        .into_iter()
        .chain(by_folder)
        .take(room)
        .map(|f| f.path.clone())
        .collect();
    Found { known, files }
}

/// Videos, photos and songs.
fn every_kind() -> StoredKinds {
    StoredKinds::ALL.with(StoredKind::Audio)
}

/// The files with the tag `name` (any spelling of it), of every kind, `cap` at most.
fn tagged(lib: &Library, name: &str, cap: usize) -> Vec<KnownMedia> {
    let Ok(Some(tag)) = lib.tag_named(name) else {
        return Vec::new();
    };
    lib.files_with_tag(tag.id, every_kind(), cap, 0)
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.known)
        .collect()
}

/// What the results page says about the whole match, next to the rows it lists (D-059).
#[derive(Default, Clone, Debug)]
pub struct SearchSummary {
    /// Videos passing the conditions. Only the first [`MAX_RESULTS`] are listed.
    pub total: usize,
    /// Videos a length condition left out only because their length isn't known (it is known
    /// for opened videos alone, and no file is read to find it out).
    pub unknown_length: usize,
    /// Folders the results can be narrowed to, with how many videos each holds.
    pub folders: Vec<FolderOption>,
    /// Tags whose key holds what was typed (the page offers them above the rows, each opening
    /// its tag page): the closest first, [`TAG_CHIPS`] at most. None for a `#tag` search.
    pub tags: Vec<TagChip>,
    /// For a listed file whose memo holds one of the words, the part of the memo line around
    /// it; for one found by a tag only, that tag (`#travel`). Shown under the row.
    pub snippets: std::collections::HashMap<PathBuf, String>,
}

/// A tag offered on the results page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagChip {
    pub name: String,
    /// Files that have it.
    pub count: usize,
}

/// Most tags offered above the results.
pub const TAG_CHIPS: usize = 3;
/// Characters of a memo line shown under a result, and how many of them come before the match.
const SNIPPET_CHARS: usize = 72;
const SNIPPET_LEAD: usize = 16;

/// A folder offered in the filter panel.
#[derive(Clone, Debug)]
pub struct FolderOption {
    /// A sidebar folder as it is in the sidebar, or the folder of videos found outside those.
    pub path: PathBuf,
    pub name: String,
    /// Videos in it (and below) that pass every other condition.
    pub count: usize,
}

/// Most folders offered besides the sidebar's own.
const OTHER_FOLDERS: usize = 12;

/// Most videos "Save as playlist" keeps: the whole of a match, with a sane stop for a query that
/// matches nearly everything.
pub const SAVE_LIMIT: usize = 5_000;

/// What a search found, narrowed and ordered by a filter.
struct Picked {
    found: Found,
    items: Vec<Candidate>,
    /// Indices into `items`, in the order the page lists them.
    picked: Vec<usize>,
    summary: SearchSummary,
}

/// The results page: everything `query` finds, narrowed and ordered by `filter`, with the
/// first [`MAX_RESULTS`] made into rows. Blocking: call on a worker.
pub fn results(
    lib: &Library,
    query: &str,
    filter: &SearchFilter,
    roots: &[PathBuf],
) -> (Vec<VideoEntry>, SearchSummary) {
    let Picked {
        found,
        items,
        picked,
        summary,
    } = pick(lib, query, filter, roots);
    let hidden = NotInterested::load(lib);
    let mut summary = summary;
    let words = if vuna_library::tag_query(query).is_some() {
        Vec::new()
    } else {
        summary.tags = tag_chips(lib, query);
        terms(query)
    };
    let mut entries = Vec::new();
    // Photos are read for their facts as their folder pages would read them.
    let allowed = |p: &Path| crate::volumes::auto_scan_allowed(p, roots);
    let mut budget = crate::favorites::PHOTO_SCAN_BUDGET;
    for &i in picked.iter().take(MAX_RESULTS) {
        let entry = match found.known.get(i) {
            Some(k) => {
                if let Some(snippet) = note_snippet(lib, &k.media, &words) {
                    summary.snippets.insert(k.path.clone(), snippet);
                }
                crate::favorites::entry_of_kind(lib, k.clone(), &allowed, &mut budget)
            }
            None => Some(file_entry(&found.files[i - found.known.len()])),
        };
        if let Some(mut e) = entry {
            e.not_interested = items[i].facts.not_interested || hidden.has_entry(&e);
            entries.push(e);
        }
    }
    (entries, summary)
}

/// The tags offered above the results for `query`: those whose key holds the query's (the ones
/// it starts first), most used first.
fn tag_chips(lib: &Library, query: &str) -> Vec<TagChip> {
    if tag_key(query).is_none() {
        return Vec::new();
    }
    lib.tag_suggestions(query, TAG_CHIPS)
        .unwrap_or_default()
        .into_iter()
        .map(|t| TagChip {
            name: t.name,
            count: t.count,
        })
        .collect()
}

/// What a result says under it about how its notes matched `words`: the memo line around the
/// first word it holds, else the first of its tags that holds a word (`#travel`).
fn note_snippet(lib: &Library, media: &MediaId, words: &[String]) -> Option<String> {
    let keys: Vec<String> = words.iter().filter_map(|w| tag_key(w)).collect();
    if keys.is_empty() {
        return None;
    }
    if let Some(memo) = lib.memo(media).ok().flatten()
        && let Some(snippet) = memo_snippet(&memo.text, &keys)
    {
        return Some(snippet);
    }
    lib.tags_of(media)
        .ok()?
        .into_iter()
        .find(|t| {
            let key = tag_key(&t.name).unwrap_or_default();
            keys.iter().any(|k| key.contains(k.as_str()))
        })
        .map(|t| format!("#{}", t.name))
}

/// The first line of `memo` that holds one of `keys` (as [`vuna_library::note_fold`] compares),
/// cut to [`SNIPPET_CHARS`] around the match with "…" where it was cut.
pub fn memo_snippet(memo: &str, keys: &[String]) -> Option<String> {
    for line in memo.lines() {
        let folded = vuna_library::note_fold(line);
        let Some(at) = keys.iter().filter_map(|k| folded.find(k.as_str())).min() else {
            continue;
        };
        let chars: Vec<char> = line.trim_end().chars().collect();
        // Folding keeps one character for one, but for rare marks and letters: then the line is
        // shown from its start.
        let start = if folded.chars().count() == line.chars().count() {
            folded[..at].chars().count().saturating_sub(SNIPPET_LEAD)
        } else {
            0
        };
        let first = start.min(chars.len());
        let end = (first + SNIPPET_CHARS).min(chars.len());
        let body: String = chars[first..end].iter().collect();
        let body = body.trim();
        return Some(format!(
            "{}{}{}",
            if first > 0 { "…" } else { "" },
            body,
            if end < chars.len() { "…" } else { "" }
        ));
    }
    None
}

/// The videos `query` finds under `filter`, in the order the results page lists them but not
/// cut at [`MAX_RESULTS`]: at most `limit` of them. Blocking: call on a worker.
pub fn video_paths(
    lib: &Library,
    query: &str,
    filter: &SearchFilter,
    roots: &[PathBuf],
    limit: usize,
) -> Vec<PathBuf> {
    let Picked { items, picked, .. } = pick(lib, query, filter, roots);
    picked
        .into_iter()
        .map(|i| items[i].path.clone())
        .filter(|p| is_video_file(p))
        .take(limit)
        .collect()
}

fn pick(lib: &Library, query: &str, filter: &SearchFilter, roots: &[PathBuf]) -> Picked {
    let found = find_all(lib, query, roots);
    let paths: Vec<PathBuf> = found
        .known
        .iter()
        .map(|k| k.path.clone())
        .chain(found.files.iter().cloned())
        .collect();
    let facts = lib.path_facts(&paths).unwrap_or_default();
    let mut items: Vec<Candidate> = found
        .known
        .iter()
        .map(|k| Candidate {
            path: k.path.clone(),
            title: title_or_name(&k.title, &k.path),
            facts: facts.get(&k.path).cloned().unwrap_or_else(|| Facts {
                media: Some(k.media.clone()),
                duration: k.duration,
                ..Facts::default()
            }),
            ..Candidate::default()
        })
        .chain(found.files.iter().map(|p| Candidate {
            path: p.clone(),
            title: stem_title(p),
            facts: facts.get(p).cloned().unwrap_or_default(),
            ..Candidate::default()
        }))
        .collect();

    // The folders are matched against canonical paths, which is how the library and the
    // index record them.
    let mut filter = filter.clone();
    filter.folders = filter.folders.iter().map(|d| canonical(d)).collect();
    let wide = filter.without_length().without_folders();
    if filter.needs_file_meta() {
        for c in items.iter_mut().filter(|c| wide.matches_without_file(c)) {
            c.read_file_meta();
        }
    }
    let now = now_secs();
    let picked = vuna_library::select(&filter, &items, now);

    let unknown_length = if filter.min_secs.is_some() || filter.max_secs.is_some() {
        let no_length = filter.without_length();
        items
            .iter()
            .filter(|c| c.facts.duration.is_none() && no_length.matches(c, now))
            .count()
    } else {
        0
    };
    let summary = SearchSummary {
        total: picked.len(),
        unknown_length,
        folders: folder_options(&items, &filter.without_folders(), now, roots),
        ..SearchSummary::default()
    };

    Picked {
        found,
        items,
        picked,
        summary,
    }
}

/// The folders to offer: every sidebar folder that holds a match (in the sidebar's order),
/// then the folders of matches outside them (most first). `narrowed` is the filter without its
/// folder condition, so a count is what choosing that folder would show.
fn folder_options(
    items: &[Candidate],
    narrowed: &SearchFilter,
    now: i64,
    roots: &[PathBuf],
) -> Vec<FolderOption> {
    let real_roots: Vec<PathBuf> = roots.iter().map(|r| canonical(r)).collect();
    let mut counts = vec![0usize; roots.len()];
    let mut others: Vec<(PathBuf, usize)> = Vec::new();
    for c in items.iter().filter(|c| narrowed.matches(c, now)) {
        let mut inside = false;
        for (i, root) in real_roots.iter().enumerate() {
            if c.path.starts_with(root) {
                counts[i] += 1;
                inside = true;
            }
        }
        if !inside && let Some(dir) = c.path.parent() {
            match others.iter_mut().find(|(d, _)| d == dir) {
                Some((_, n)) => *n += 1,
                None => others.push((dir.to_path_buf(), 1)),
            }
        }
    }
    others.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    others.truncate(OTHER_FOLDERS);
    let option = |path: &Path, count: usize| FolderOption {
        name: file_name(path),
        path: path.to_path_buf(),
        count,
    };
    roots
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|(r, n)| option(r, n))
        .chain(others.iter().map(|(d, n)| option(d, *n)))
        .collect()
}

/// Known files matching every word. The library matches one phrase at a time, so each word is
/// looked up and only files found for all of them are kept (in the first word's order). A word
/// finds videos by their names, titles and bookmarks, and files of every kind (videos, photos,
/// songs) by their memo or a tag whose key holds it; those come after the name matches, so the
/// order of what is found by name stays as it was.
fn known_matching(
    lib: &Library,
    words: &[String],
    cap: usize,
    notes: NotesScope,
    live: &dyn Fn() -> bool,
) -> Vec<KnownMedia> {
    const PER_WORD: usize = 2_000;
    let mut found: Option<Vec<KnownMedia>> = None;
    for word in words {
        // The typing moved on: whatever this finds is thrown away.
        if !live() {
            return Vec::new();
        }
        let mut hits = lib.search(word, PER_WORD).unwrap_or_default();
        // Names recorded on macOS may be decomposed; the library compares them as stored.
        let nfd = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(word);
        if nfd != word.as_str() {
            for k in lib.search(&nfd, PER_WORD).unwrap_or_default() {
                if !hits.iter().any(|h| h.media == k.media) {
                    hits.push(k);
                }
            }
            hits.sort_by_key(|k| std::cmp::Reverse(k.last_opened));
        }
        let named: std::collections::HashSet<MediaId> =
            hits.iter().map(|h| h.media.clone()).collect();
        if word.chars().count() >= notes.min_chars {
            hits.extend(
                lib.search_notes(word, every_kind(), notes.cap)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|k| !named.contains(&k.media)),
            );
        }
        found = Some(match found {
            None => hits,
            Some(prev) => {
                let ids: std::collections::HashSet<_> = hits.iter().map(|k| &k.media).collect();
                prev.into_iter()
                    .filter(|k| ids.contains(&k.media))
                    .collect()
            }
        });
    }
    // Files that moved away or sit on a disconnected drive can't be opened. Only as many are
    // looked at on the disk as are kept.
    found
        .unwrap_or_default()
        .into_iter()
        .filter(|k| k.path.is_file())
        .take(cap)
        .collect()
}

/// Forgets the index when it lists files under `mount` (that volume is being ejected or was
/// pulled out), so nothing is offered that cannot be opened; the next search builds it again.
/// A walk that is running holds the lock: it skips released volumes itself.
pub fn forget_under(mount: &Path) {
    let Ok(mut slot) = INDEX.try_lock() else {
        return;
    };
    if slot.as_ref().is_some_and(|i| {
        i.files
            .iter()
            .any(|f| crate::volumes::path_under(&f.path, mount))
    }) {
        *slot = None;
    }
}

/// Starts building the index in the background (when the search box gets focus), so the
/// first keystroke finds it ready.
pub fn warm(roots: Vec<PathBuf>) {
    crate::spawn::named("vuna-search-index", move || {
        index_for(&roots);
    });
}

/// The index of `roots`, walking them if there is none yet, it is for other folders, or it is
/// not kept current and old.
fn index_for(roots: &[PathBuf]) -> Arc<Vec<Indexed>> {
    let mut slot = INDEX.locked();
    if let Some(index) = slot.as_ref()
        && index.is_fresh(roots)
    {
        return index.files.clone();
    }
    // Watches first, so that nothing that happens during the walk is missed: it reaches the
    // index afterwards, and a path seen twice is listed once.
    crate::watch::ensure(roots);
    let watched = crate::watch::is_complete();
    RESCAN.store(false, Ordering::Release);
    let walked = walk_all(roots);
    let mut index = Index {
        roots: roots.to_vec(),
        bases: walked.bases,
        built: Instant::now(),
        files: Arc::new(walked.files),
        live: watched && walked.complete,
    };
    let queued = std::mem::take(&mut *PENDING.locked());
    apply_to(&mut index, &queued);
    let files = index.files.clone();
    *slot = Some(index);
    files
}

/// Updates the index for what the watcher saw, without walking: `Added` files are inserted,
/// `Removed` paths take everything under them out, a folder that appeared is walked on its own.
/// Returns whether the index may have changed. Never waits for a walk that is running: the
/// changes are kept and applied when it is done.
pub fn apply(changes: &[Change]) -> bool {
    if changes.iter().any(|c| matches!(c, Change::Rescan)) {
        RESCAN.store(true, Ordering::Release);
        return true;
    }
    let mut slot = match INDEX.try_lock() {
        Ok(slot) => slot,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => {
            PENDING.locked().extend_from_slice(changes);
            return true;
        }
    };
    slot.as_mut().is_some_and(|index| apply_to(index, changes))
}

fn apply_to(index: &mut Index, changes: &[Change]) -> bool {
    use std::collections::HashSet;
    let mut changed = false;
    // The paths listed, built when first needed and dropped when a removal makes it stale.
    let mut have: Option<HashSet<PathBuf>> = None;
    let started = Instant::now();
    for change in changes {
        match change {
            Change::Removed(path) => {
                if index.files.iter().any(|f| f.path.starts_with(path)) {
                    Arc::make_mut(&mut index.files).retain(|f| !f.path.starts_with(path));
                    have = None;
                    changed = true;
                }
            }
            Change::Added(path) => {
                // The watcher reports songs too (for the folder pages); search lists videos
                // and photos only.
                if !crate::folder::is_media_file(path, crate::folder::active_media_kinds()) {
                    continue;
                }
                let Some((name, key)) = key_for(&index.bases, path) else {
                    continue;
                };
                let have = have.get_or_insert_with(|| paths_of(&index.files));
                if have.insert(path.clone()) {
                    Arc::make_mut(&mut index.files).push(Indexed {
                        path: path.clone(),
                        name,
                        key,
                    });
                    changed = true;
                }
            }
            Change::DirAppeared(dir) => {
                let Some((prefix, depth)) = dir_start(&index.bases, dir) else {
                    continue;
                };
                let mut found = Vec::new();
                let mut looked = 0usize;
                walk_tree(dir.clone(), prefix, depth, started, &mut looked, &mut found);
                let have = have.get_or_insert_with(|| paths_of(&index.files));
                found.retain(|f| have.insert(f.path.clone()));
                if !found.is_empty() {
                    Arc::make_mut(&mut index.files).extend(found);
                    changed = true;
                }
            }
            Change::Rescan => {}
        }
    }
    changed
}

fn paths_of(files: &[Indexed]) -> std::collections::HashSet<PathBuf> {
    files.iter().map(|f| f.path.clone()).collect()
}

/// The folded name and key of a file at `path`, as the walk would make them, or `None` if it is
/// not under any folder of the index.
fn key_for(bases: &[(PathBuf, String)], path: &Path) -> Option<(String, String)> {
    let (prefix, _) = dir_start(bases, path.parent()?)?;
    let name = fold(&path.file_name()?.to_string_lossy());
    Some((name.clone(), format!("{prefix}/{name}")))
}

/// The key prefix and depth (below its sidebar folder) of `dir`, if it lies in one.
fn dir_start(bases: &[(PathBuf, String)], dir: &Path) -> Option<(String, usize)> {
    let (root, base) = bases.iter().find(|(r, _)| dir.starts_with(r))?;
    let rel = dir.strip_prefix(root).ok()?;
    let mut prefix = base.clone();
    let mut depth = 0;
    for part in rel.components() {
        prefix.push('/');
        prefix.push_str(&fold(&part.as_os_str().to_string_lossy()));
        depth += 1;
    }
    Some((prefix, depth))
}

/// What a walk found, and what it started from.
struct Walked {
    files: Vec<Indexed>,
    bases: Vec<(PathBuf, String)>,
    /// Every folder was read: no limit stopped it.
    complete: bool,
}

/// Video files under `roots` (breadth first, so a huge tree still yields its upper folders).
fn walk_all(roots: &[PathBuf]) -> Walked {
    let started = Instant::now();
    let mut files = Vec::new();
    let mut looked = 0usize;
    let mut complete = true;
    // Paths as the library records them (canonical: the real case on Windows, no symlinked
    // folder or mapped drive in between), so a video vuna knows is recognised in the index.
    // The folder keeps the name it has in the sidebar.
    let roots: Vec<(PathBuf, String)> = roots
        .iter()
        .map(|r| (canonical(r), fold(&file_name(r))))
        .collect();
    // A sidebar folder inside another one would be listed twice.
    let bases = outermost(roots, |(r, _)| r);
    for (root, base) in &bases {
        if !walk_tree(
            root.clone(),
            base.clone(),
            0,
            started,
            &mut looked,
            &mut files,
        ) {
            complete = false;
            break;
        }
    }
    Walked {
        files,
        bases,
        complete,
    }
}

/// Walks `start` (at `depth` below its sidebar folder, matched under `prefix`) breadth first
/// into `out`. False when a limit stopped it before it was done.
fn walk_tree(
    start: PathBuf,
    prefix: String,
    depth: usize,
    started: Instant,
    looked: &mut usize,
    out: &mut Vec<Indexed>,
) -> bool {
    let mut queue = std::collections::VecDeque::from([(start, prefix, depth)]);
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        // The folders walked are the user's own; only a volume being ejected is left
        // alone (D-084).
        if crate::volumes::is_released(&dir) {
            continue;
        }
        // Unreadable folders are skipped silently (requirement L8).
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            *looked += 1;
            if *looked > MAX_ENTRIES || started.elapsed() > MAX_WALK {
                tracing::info!("search index stopped early after {looked} entries");
                return false;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            // The entry's own type: symlinks are neither, so they aren't followed.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let key = format!("{prefix}/{}", fold(&name));
            if kind.is_dir() {
                if depth < MAX_DEPTH && !crate::folder::media_tree::is_system_folder(&name) {
                    queue.push_back((entry.path(), key, depth + 1));
                }
            } else if kind.is_file() {
                let path = entry.path();
                if is_video_file(&path) {
                    out.push(Indexed {
                        name: fold(&name),
                        key,
                        path,
                    });
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_makes_full_width_ascii_plain() {
        assert_eq!(fold("ＥＰ２　Ｔｅｓｔ"), "ep2 test");
        assert_eq!(fold("Lesson 1"), "lesson 1");
        assert_eq!(fold("講義　第1回"), "講義 第1回");
        assert_eq!(terms("  Ep  ２ "), ["ep", "2"]);
        // A decomposed name (as macOS stores it) matches what was typed.
        assert_eq!(fold("か\u{3099}くしゅう"), "がくしゅう");
    }

    #[test]
    fn walk_finds_videos_skips_hidden_and_matches_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let root = dir.join("Courses");
        std::fs::create_dir_all(root.join("Rust Basics")).unwrap();
        std::fs::create_dir_all(root.join(".cache")).unwrap();
        for f in [
            "Rust Basics/lesson2.mp4",
            "Rust Basics/lesson10.mkv",
            "Rust Basics/notes.txt",
            ".cache/hidden.mp4",
            "intro.mp4",
        ] {
            std::fs::write(root.join(f), b"").unwrap();
        }
        let files = walk_all(std::slice::from_ref(&root)).files;
        let mut keys: Vec<&str> = files.iter().map(|f| f.key.as_str()).collect();
        keys.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            keys,
            [
                "courses/intro.mp4",
                "courses/rust basics/lesson2.mp4",
                "courses/rust basics/lesson10.mkv"
            ]
        );
        // A folder inside another sidebar folder isn't listed twice.
        assert_eq!(
            walk_all(&[root.clone(), root.join("Rust Basics")])
                .files
                .len(),
            3
        );
        // A sidebar folder reached through a symlink: its files get their real paths (as the
        // library records them) but keep the sidebar name; symlinks inside aren't followed.
        #[cfg(unix)]
        {
            let link = dir.join("Linked");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            std::os::unix::fs::symlink(root.join("Rust Basics"), root.join("loop")).unwrap();
            let files = walk_all(std::slice::from_ref(&link)).files;
            assert_eq!(files.len(), 3);
            let real = dunce::canonicalize(&root).unwrap();
            assert!(files.iter().all(|f| f.path.starts_with(&real)));
            assert!(files.iter().any(|f| f.key == "linked/intro.mp4"));
        }
    }

    fn index_of(roots: &[PathBuf]) -> Index {
        let walked = walk_all(roots);
        Index {
            roots: roots.to_vec(),
            bases: walked.bases,
            built: Instant::now(),
            files: Arc::new(walked.files),
            live: true,
        }
    }

    fn keys(index: &Index) -> Vec<String> {
        let mut keys: Vec<String> = index.files.iter().map(|f| f.key.clone()).collect();
        keys.sort_by(|a, b| natural_cmp(a, b));
        keys
    }

    #[test]
    fn the_index_follows_added_removed_and_renamed_files_without_a_walk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("Courses");
        std::fs::create_dir_all(root.join("Rust")).unwrap();
        std::fs::write(root.join("Rust/lesson1.mp4"), b"").unwrap();
        std::fs::write(root.join("intro.mp4"), b"").unwrap();
        let mut index = index_of(std::slice::from_ref(&root));
        assert_eq!(
            keys(&index),
            ["courses/intro.mp4", "courses/rust/lesson1.mp4"]
        );

        // A new file gets the key a walk would give it, once, however often it is reported.
        let new = root.join("Rust/Lesson２.mp4");
        assert!(apply_to(&mut index, &[Change::Added(new.clone())]));
        assert!(!apply_to(&mut index, &[Change::Added(new.clone())]));
        assert_eq!(
            keys(&index),
            [
                "courses/intro.mp4",
                "courses/rust/lesson1.mp4",
                "courses/rust/lesson2.mp4"
            ]
        );
        let added = index.files.iter().find(|f| f.path == new).unwrap();
        assert_eq!(added.name, "lesson2.mp4");

        // A file outside every folder of the index is not listed.
        let elsewhere = root.with_file_name("Other").join("x.mp4");
        assert!(!apply_to(&mut index, &[Change::Added(elsewhere)]));

        // Removing a file, and removing a folder takes everything under it.
        assert!(apply_to(
            &mut index,
            &[Change::Removed(root.join("intro.mp4"))]
        ));
        assert!(!apply_to(
            &mut index,
            &[Change::Removed(root.join("intro.mp4"))]
        ));
        assert!(apply_to(&mut index, &[Change::Removed(root.join("Rust"))]));
        assert!(keys(&index).is_empty());
    }

    #[test]
    fn a_folder_that_appears_is_walked_on_its_own_under_its_key() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("Courses");
        std::fs::create_dir_all(&root).unwrap();
        let mut index = index_of(std::slice::from_ref(&root));
        assert!(keys(&index).is_empty());
        // A folder moved in with files, a subfolder, a hidden one and a non-video.
        let moved = root.join("Season 1");
        std::fs::create_dir_all(moved.join("extras")).unwrap();
        std::fs::create_dir_all(moved.join(".thumbs")).unwrap();
        for f in ["ep1.mp4", "extras/making.mkv", ".thumbs/a.mp4", "notes.txt"] {
            std::fs::write(moved.join(f), b"").unwrap();
        }
        assert!(apply_to(&mut index, &[Change::DirAppeared(moved.clone())]));
        assert_eq!(
            keys(&index),
            [
                "courses/season 1/ep1.mp4",
                "courses/season 1/extras/making.mkv"
            ]
        );
        // Reported again: nothing is listed twice.
        assert!(!apply_to(&mut index, &[Change::DirAppeared(moved)]));
        assert_eq!(index.files.len(), 2);
    }

    #[test]
    fn a_rename_is_a_removal_and_an_addition_in_one_batch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("Clips");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("old.mp4"), b"").unwrap();
        let mut index = index_of(std::slice::from_ref(&root));
        let batch = [
            Change::Removed(root.join("old.mp4")),
            Change::Added(root.join("new.mp4")),
        ];
        assert!(apply_to(&mut index, &batch));
        assert_eq!(keys(&index), ["clips/new.mp4"]);
    }

    /// The search index reaches a clip deep in a camcorder card's folder tree, by file name and
    /// through its folders (`cargo xtask testdata`).
    #[test]
    fn walk_indexes_camcorder_clips_in_a_deep_tree() {
        let root =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/camcorder");
        if !root.is_dir() {
            eprintln!(
                "skipping: {} missing (run `cargo xtask testdata`)",
                root.display()
            );
            return;
        }
        let files = walk_all(std::slice::from_ref(&root)).files;
        let mut keys: Vec<&str> = files.iter().map(|f| f.key.as_str()).collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "camcorder/dv.dv",
                "camcorder/hdv.m2t",
                "camcorder/mod/mov001.mod",
                "camcorder/private/avchd/bdmv/stream/00001.mts",
                "camcorder/xavc-s.mp4"
            ]
        );
        assert!(files.iter().any(|f| f.name == "00001.mts"));
    }

    #[test]
    fn results_are_filtered_and_ordered_before_they_are_cut() {
        use vuna_core::MediaId;
        use vuna_library::{SearchFilter, SearchSort};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(dir.join("Clips/sub")).unwrap();
        std::fs::create_dir_all(dir.join("Other")).unwrap();
        let root = dunce::canonicalize(dir.join("Clips")).unwrap();
        let other = dunce::canonicalize(dir.join("Other")).unwrap();
        for f in ["a.mp4", "b.mp4", "c.mp4", "sub/d.mp4"] {
            std::fs::write(root.join(f), vec![0u8; 10]).unwrap();
        }
        std::fs::write(other.join("e.mp4"), b"x").unwrap();
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        // a: 15 min, b: 1 min, d: 30 min and a favorite, e: 5 min outside the sidebar folder;
        // c was never opened (no known length).
        for (n, (path, secs)) in [
            (root.join("a.mp4"), 900.0),
            (root.join("b.mp4"), 60.0),
            (root.join("sub/d.mp4"), 1800.0),
            (other.join("e.mp4"), 300.0),
        ]
        .into_iter()
        .enumerate()
        {
            let id = MediaId::v1(n as u64 + 1, n as u128 + 1);
            lib.record_open(&id, &path, "", Some(secs)).unwrap();
            if n == 2 {
                lib.set_favorite(&id, true).unwrap();
            }
        }
        let roots = [root.clone()];
        let names = |entries: &[VideoEntry]| -> Vec<String> {
            entries.iter().map(|e| e.title.clone()).collect()
        };

        let (entries, summary) = results(&lib, "mp4", &SearchFilter::default(), &roots);
        assert_eq!(summary.total, 5);
        assert_eq!(entries.len(), 5);
        assert_eq!(summary.unknown_length, 0);
        // The sidebar folder first (with what is inside its subfolder), then the folder outside.
        let folders: Vec<(String, usize)> = summary
            .folders
            .iter()
            .map(|f| (f.name.clone(), f.count))
            .collect();
        assert_eq!(folders, [("Clips".into(), 4), ("Other".into(), 1)]);

        // At least 10 minutes: c has no known length and is left out, and the note says so.
        let long = SearchFilter {
            min_secs: Some(600),
            ..SearchFilter::default()
        };
        let (entries, summary) = results(&lib, "mp4", &long, &roots);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.unknown_length, 1);
        let mut got = names(&entries);
        got.sort();
        assert_eq!(got, ["a.mp4", "d.mp4"]);
        // The folder counts ignore the folder choice but keep the other conditions.
        assert_eq!(summary.folders.len(), 1);
        assert_eq!(summary.folders[0].count, 2);

        // Longest first: unknown lengths last.
        let longest = SearchFilter {
            sort: SearchSort::Longest,
            ..SearchFilter::default()
        };
        let (entries, _) = results(&lib, "mp4", &longest, &roots);
        let got = names(&entries);
        assert_eq!(&got[..4], ["d.mp4", "a.mp4", "e.mp4", "b.mp4"]);
        assert_eq!(got[4], "c");

        // A folder (the sidebar one as the sidebar spells it) and favorites together.
        let mixed = SearchFilter {
            folders: vec![root.clone()],
            favorite: true,
            ..SearchFilter::default()
        };
        let (entries, summary) = results(&lib, "mp4", &mixed, &roots);
        assert_eq!(names(&entries), ["d.mp4"]);
        assert_eq!(summary.total, 1);
        // Only folders holding a favorite are offered.
        assert_eq!(summary.folders.len(), 1);
    }

    #[test]
    fn memos_and_tags_find_files_of_every_kind_after_the_name_matches() {
        use vuna_core::MediaId;
        let tmp = tempfile::tempdir().unwrap();
        let dir = dunce::canonicalize(tmp.path()).unwrap();
        let file = |name: &str| {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            p
        };
        let lib = Library::open(&dir.join("library.sqlite3")).unwrap();
        let named = file("Travel diary.mp4");
        let memo_video = file("clip.mp4");
        let photo = file("beach.jpg");
        let song = file("song.mp3");
        let id = |n: u64| MediaId::v1(n, n as u128);
        lib.record_open(&id(1), &named, "", Some(60.0)).unwrap();
        lib.set_memo(
            StoredKind::Video,
            &id(2),
            &memo_video,
            "0:00 intro\n1:30 the train to the ＴＲＡＶＥＬ fair, a long line that goes on and on and on past the room a row has",
        )
        .unwrap();
        lib.add_tag(StoredKind::Image, &id(3), &photo, "Travel")
            .unwrap();
        lib.add_tag(StoredKind::Audio, &id(4), &song, "travel")
            .unwrap();
        let filter = SearchFilter::default();
        let (rows, summary) = results(&lib, "travel", &filter, &[]);
        let paths: Vec<&Path> = rows.iter().map(|e| e.path.as_path()).collect();
        // The name match first, as before; then the notes matches.
        assert_eq!(paths[0], named.as_path());
        assert_eq!(paths.len(), 4);
        for p in [&memo_video, &photo, &song] {
            assert!(paths.contains(&p.as_path()), "{p:?} missing");
        }
        let kinds: Vec<_> = rows.iter().map(|e| e.kind).collect();
        assert!(kinds.contains(&crate::photo::EntryKind::Photo));
        assert!(kinds.contains(&crate::photo::EntryKind::Audio));
        // The tag is offered, with how many files have it.
        assert_eq!(
            summary.tags,
            [TagChip {
                name: "Travel".into(),
                count: 2
            }]
        );
        // The memo line around the match, cut; a tag-only match says the tag.
        let memo = &summary.snippets[&memo_video];
        assert!(
            memo.starts_with('…') && memo.contains("ＴＲＡＶＥＬ fair"),
            "{memo}"
        );
        assert!(memo.ends_with('…'));
        assert_eq!(summary.snippets[&photo], "#Travel");
        assert!(!summary.snippets.contains_key(&named));
        // Several words: each may match a different field (the name and the memo).
        let (rows, _) = results(&lib, "clip train", &filter, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, memo_video);
        // Full width and case typed.
        let (rows, _) = results(&lib, "ＴＲＡＩＮ", &filter, &[]);
        assert_eq!(rows.len(), 1);
        // The suggestions look for a one-letter word by name only, and give up when told to.
        let in_notes = |q: &str| find_suggestions(&lib, q, &[], &|| true).known.len();
        assert_eq!(in_notes("tr"), 4);
        assert_eq!(in_notes("t"), 1);
        assert!(
            find_suggestions(&lib, "travel", &[], &|| false)
                .known
                .is_empty()
        );
        // `#travel` lists the tag's files and offers no chips.
        let (rows, summary) = results(&lib, "#travel", &filter, &[]);
        assert_eq!(rows.len(), 2);
        assert!(summary.tags.is_empty());
    }

    #[test]
    fn a_memo_snippet_is_the_line_around_the_match() {
        let keys = |w: &[&str]| -> Vec<String> { w.iter().map(|s| s.to_string()).collect() };
        assert_eq!(
            memo_snippet("first\n  Second Line  ", &keys(&["second"])).as_deref(),
            Some("Second Line")
        );
        assert_eq!(memo_snippet("nothing here", &keys(&["x"])), None);
        let long = format!("{}needle{}", "a".repeat(40), "b".repeat(100));
        let got = memo_snippet(&long, &keys(&["needle"])).unwrap();
        assert!(got.starts_with('…') && got.ends_with('…'));
        assert!(got.contains("needle"));
        assert_eq!(got.chars().count(), SNIPPET_CHARS + 2);
        // Half-width katakana in the memo matches the folded word.
        assert_eq!(
            memo_snippet("ｶﾞｲﾄﾞ", &keys(&["ガイド"])).as_deref(),
            Some("ｶﾞｲﾄﾞ")
        );
    }

    #[test]
    fn every_match_is_kept_for_saving_not_only_the_rows_the_page_lists() {
        use vuna_library::SearchFilter;
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("Many");
        std::fs::create_dir_all(&root).unwrap();
        let count = MAX_RESULTS + 30;
        for n in 0..count {
            std::fs::write(root.join(format!("clip{n:03}.mp4")), b"x").unwrap();
        }
        std::fs::write(root.join("clip.jpg"), b"x").unwrap();
        let lib = Library::open(&tmp.path().join("library.sqlite3")).unwrap();
        let roots = [root];
        let filter = SearchFilter::default();
        let (rows, summary) = results(&lib, "clip", &filter, &roots);
        assert_eq!(rows.len(), MAX_RESULTS);
        assert_eq!(summary.total, count);
        let all = video_paths(&lib, "clip", &filter, &roots, SAVE_LIMIT);
        assert_eq!(all.len(), count);
        // The same order the page lists, so the page's rows are the head of what is saved.
        let head: Vec<_> = rows.iter().map(|e| e.path.clone()).collect();
        assert_eq!(all[..MAX_RESULTS], head[..]);
        // The stop is a limit on videos, not on rows.
        assert_eq!(video_paths(&lib, "clip", &filter, &roots, 7).len(), 7);
    }
}
