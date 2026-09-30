//! Search (`/`): videos vuna knows (the library: titles, file names, bookmark titles and
//! notes) and the video files inside the sidebar folders, matched by name and folder.
//!
//! The sidebar folders are walked once into a small in-memory index (file paths only) that
//! later keystrokes reuse. The walk is bounded (depth, count, time), follows no symlinks,
//! skips hidden and unreadable folders, and is rebuilt when the folders change or it gets old.

use crate::app::is_video_file;
use crate::folder::{
    canonical, file_name, natural_cmp, now_secs, outermost, stem_title, title_or_name,
};
use crate::home::{NotInterested, VideoEntry, file_entry, known_entries};
use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_library::{Candidate, Facts, KnownMedia, Library, SearchFilter};

/// Results shown at most.
pub const MAX_RESULTS: usize = 120;
/// Folder levels below a sidebar folder that are searched.
const MAX_DEPTH: usize = 12;
/// Files and folders the walk looks at before it stops (a sidebar folder can be a whole drive).
const MAX_ENTRIES: usize = 60_000;
/// How long one walk may take.
const MAX_WALK: Duration = Duration::from_secs(3);
/// How long an index is reused before it is walked again (files come and go).
const INDEX_TTL: Duration = Duration::from_secs(60);

/// A file found in a sidebar folder, with its path as it is matched: lowercased and folded,
/// from the sidebar folder's own name down (so a folder name finds everything inside it).
struct Indexed {
    path: PathBuf,
    /// Folded file name (without the folders).
    name: String,
    /// Folded path from the sidebar folder's name, "downloads/lectures/lesson1.mp4".
    key: String,
}

struct Index {
    roots: Vec<PathBuf>,
    built: Instant,
    files: Arc<Vec<Indexed>>,
}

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

/// Blocking (database and, the first time, a walk of the sidebar folders): call on a worker.
pub fn find(lib: &Library, query: &str, roots: &[PathBuf]) -> Found {
    find_within(lib, query, roots, MAX_RESULTS, MAX_RESULTS)
}

/// Like [`find`], but without stopping at the first [`MAX_RESULTS`]: the results page filters and
/// orders everything that matches (D-059) and only then cuts the list. Blocking, like `find`.
pub fn find_all(lib: &Library, query: &str, roots: &[PathBuf]) -> Found {
    find_within(lib, query, roots, POOL_KNOWN, POOL_ALL)
}

/// At most `known_cap` known videos and `cap` videos in all.
fn find_within(
    lib: &Library,
    query: &str,
    roots: &[PathBuf],
    known_cap: usize,
    cap: usize,
) -> Found {
    let words = terms(query);
    if words.is_empty() {
        return Found {
            known: Vec::new(),
            files: Vec::new(),
        };
    }
    let known = known_matching(lib, &words, known_cap);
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
}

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

/// The results page: everything `query` finds, narrowed and ordered by `filter`, with the
/// first [`MAX_RESULTS`] made into rows. Blocking: call on a worker.
pub fn results(
    lib: &Library,
    query: &str,
    filter: &SearchFilter,
    roots: &[PathBuf],
) -> (Vec<VideoEntry>, SearchSummary) {
    let found = find_all(lib, query, roots);
    let hidden = NotInterested::load(lib);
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
    };

    let mut entries = Vec::new();
    for &i in picked.iter().take(MAX_RESULTS) {
        let entry = match found.known.get(i) {
            Some(k) => known_entries(lib, vec![k.clone()]).pop(),
            None => Some(file_entry(&found.files[i - found.known.len()])),
        };
        if let Some(mut e) = entry {
            e.not_interested = items[i].facts.not_interested || hidden.has_entry(&e);
            entries.push(e);
        }
    }
    (entries, summary)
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

/// Known videos matching every word. The library matches one phrase at a time, so each word is
/// looked up and only videos found for all of them are kept (in the first word's order).
fn known_matching(lib: &Library, words: &[String], cap: usize) -> Vec<KnownMedia> {
    const PER_WORD: usize = 2_000;
    let mut found: Option<Vec<KnownMedia>> = None;
    for word in words {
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
    let mut known = found.unwrap_or_default();
    // Files that moved away or sit on a disconnected drive can't be opened.
    known.retain(|k| k.path.is_file());
    known.truncate(cap);
    known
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

/// The index of `roots`, walking them if there is none yet, it is for other folders, or old.
fn index_for(roots: &[PathBuf]) -> Arc<Vec<Indexed>> {
    let mut slot = INDEX.locked();
    if let Some(index) = slot.as_ref()
        && index.roots == roots
        && index.built.elapsed() < INDEX_TTL
    {
        return index.files.clone();
    }
    let files = Arc::new(walk(roots));
    *slot = Some(Index {
        roots: roots.to_vec(),
        built: Instant::now(),
        files: files.clone(),
    });
    files
}

/// Video files under `roots` (breadth first, so a huge tree still yields its upper folders).
fn walk(roots: &[PathBuf]) -> Vec<Indexed> {
    let started = Instant::now();
    let mut out = Vec::new();
    let mut looked = 0usize;
    // Paths as the library records them (canonical: the real case on Windows, no symlinked
    // folder or mapped drive in between), so a video vuna knows is recognised in the index.
    // The folder keeps the name it has in the sidebar.
    let roots: Vec<(PathBuf, String)> = roots
        .iter()
        .map(|r| (canonical(r), fold(&file_name(r))))
        .collect();
    // A sidebar folder inside another one would be listed twice.
    let kept = outermost(roots, |(r, _)| r);
    'roots: for (root, base) in kept {
        let mut queue = std::collections::VecDeque::from([(root, base, 0usize)]);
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
                looked += 1;
                if looked > MAX_ENTRIES || started.elapsed() > MAX_WALK {
                    tracing::info!("search index stopped early after {looked} entries");
                    break 'roots;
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
                    if depth < MAX_DEPTH {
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
    }
    out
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
        let files = walk(std::slice::from_ref(&root));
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
        assert_eq!(walk(&[root.clone(), root.join("Rust Basics")]).len(), 3);
        // A sidebar folder reached through a symlink: its files get their real paths (as the
        // library records them) but keep the sidebar name; symlinks inside aren't followed.
        #[cfg(unix)]
        {
            let link = dir.join("Linked");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            std::os::unix::fs::symlink(root.join("Rust Basics"), root.join("loop")).unwrap();
            let files = walk(std::slice::from_ref(&link));
            assert_eq!(files.len(), 3);
            let real = dunce::canonicalize(&root).unwrap();
            assert!(files.iter().all(|f| f.path.starts_with(&real)));
            assert!(files.iter().any(|f| f.key == "linked/intro.mp4"));
        }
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
        let files = walk(std::slice::from_ref(&root));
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
}
