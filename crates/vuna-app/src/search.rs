//! Search (`/`): videos vuna knows (the library: titles, file names, bookmark titles and
//! notes) and the video files inside the sidebar folders, matched by name and folder.
//!
//! The sidebar folders are walked once into a small in-memory index (file paths only) that
//! later keystrokes reuse. The walk is bounded (depth, count, time), follows no symlinks,
//! skips hidden and unreadable folders, and is rebuilt when the folders change or it gets old.

use crate::VIDEO_EXTENSIONS;
use crate::app::has_extension;
use crate::folder::{file_name, natural_cmp};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_library::{KnownMedia, Library};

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

/// Blocking (database and, the first time, a walk of the sidebar folders): call on a worker.
pub fn find(lib: &Library, query: &str, roots: &[PathBuf]) -> Found {
    let words = terms(query);
    if words.is_empty() {
        return Found {
            known: Vec::new(),
            files: Vec::new(),
        };
    }
    let known = known_matching(lib, &words);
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
    let room = MAX_RESULTS.saturating_sub(known.len());
    let files = by_name
        .into_iter()
        .chain(by_folder)
        .take(room)
        .map(|f| f.path.clone())
        .collect();
    Found { known, files }
}

/// Known videos matching every word. The library matches one phrase at a time, so each word is
/// looked up and only videos found for all of them are kept (in the first word's order).
fn known_matching(lib: &Library, words: &[String]) -> Vec<KnownMedia> {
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
    known.truncate(MAX_RESULTS);
    known
}

/// Starts building the index in the background (when the search box gets focus), so the
/// first keystroke finds it ready.
pub fn warm(roots: Vec<PathBuf>) {
    std::thread::spawn(move || {
        index_for(&roots);
    });
}

/// The index of `roots`, walking them if there is none yet, it is for other folders, or old.
fn index_for(roots: &[PathBuf]) -> Arc<Vec<Indexed>> {
    let mut slot = INDEX.lock().unwrap_or_else(|e| e.into_inner());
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
    let mut roots: Vec<(PathBuf, String)> = roots
        .iter()
        .map(|r| {
            let real = dunce::canonicalize(r).unwrap_or_else(|_| r.clone());
            (real, fold(&file_name(r)))
        })
        .collect();
    // A sidebar folder inside another one would be listed twice.
    roots.sort_by_key(|(r, _)| r.components().count());
    let mut kept: Vec<(PathBuf, String)> = Vec::new();
    for (r, name) in roots {
        if !kept.iter().any(|(k, _)| r.starts_with(k)) {
            kept.push((r, name));
        }
    }
    'roots: for (root, base) in kept {
        let mut queue = std::collections::VecDeque::from([(root, base, 0usize)]);
        while let Some((dir, prefix, depth)) = queue.pop_front() {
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
                    if has_extension(&path, VIDEO_EXTENSIONS) {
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
        let dir = std::env::temp_dir().join(format!("vuna-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
