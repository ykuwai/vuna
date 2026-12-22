//! The names of videos the library has never seen, for the mix list suggestions: the folders the
//! user added (and the folders of the videos the library knows) are listed, names only. Nothing
//! is opened or probed. The listing of each folder is kept with the folder's modified time, so
//! asking again is one `stat` per folder until something in it changes.

use crate::folder::flat::Limits;
use crate::folder::media_tree::is_system_folder;
use crate::folder::{file_name, is_video_file};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime};

/// The deepest folder below a saved folder that is read.
pub const MAX_DEPTH: usize = 8;
/// The most folders one scan reads (cached ones count too).
pub const MAX_DIRS: usize = 4_000;
/// The most files one scan returns.
pub const MAX_FILES: usize = 30_000;

/// What one folder held when it was last read.
#[derive(Clone)]
struct Listing {
    modified: SystemTime,
    videos: Vec<PathBuf>,
    folders: Vec<PathBuf>,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, Listing>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Listing>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// A folder to read, and how many levels below it are read too.
pub struct Root {
    pub dir: PathBuf,
    pub depth: usize,
}

/// The video files in `roots` and below, as far as the limits and `deadline` allow. `allowed`
/// says whether a folder may be read at all (a removable volume the user did not add is not,
/// D-084). Symlinked folders are not followed, and a folder is read once.
pub fn videos(roots: &[Root], allowed: impl Fn(&Path) -> bool, deadline: Instant) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut dirs = 0;
    for root in roots {
        let skip = Limits::for_root(&root.dir).skip;
        let mut stack = vec![(root.dir.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if Instant::now() >= deadline || dirs >= MAX_DIRS || out.len() >= MAX_FILES {
                return out;
            }
            if !seen.insert(dir.clone()) || !allowed(&dir) {
                continue;
            }
            if skip
                .iter()
                .any(|s| crate::folder::canonical(&dir).starts_with(s))
            {
                continue;
            }
            dirs += 1;
            let Some(listing) = list(&dir) else {
                continue;
            };
            out.extend(listing.videos);
            if depth < root.depth.min(MAX_DEPTH) {
                stack.extend(listing.folders.into_iter().rev().map(|d| (d, depth + 1)));
            }
        }
    }
    out
}

/// One folder, from the cache while its modified time is the same.
fn list(dir: &Path) -> Option<Listing> {
    let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok()?;
    if let Some(hit) = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(dir)
        .filter(|l| l.modified == modified)
    {
        return Some(hit.clone());
    }
    // An eject waits for this read to end.
    let _reading = crate::volumes::read_guard(dir);
    let entries = std::fs::read_dir(dir).ok()?;
    let mut listing = Listing {
        modified,
        videos: Vec::new(),
        folders: Vec::new(),
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = file_name(&path);
        if name.starts_with('.') {
            continue;
        }
        if kind.is_file() && is_video_file(&path) {
            listing.videos.push(path);
        } else if kind.is_dir() && !is_system_folder(&name) {
            listing.folders.push(path);
        }
    }
    listing.videos.sort();
    listing.folders.sort();
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dir.to_path_buf(), listing.clone());
    Some(listing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Sets a folder's modified time. Windows opens a folder only with backup semantics, and
    /// changing its times needs the right to write its attributes.
    fn set_dir_modified(dir: &Path, t: SystemTime) {
        #[cfg(windows)]
        let f = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            std::fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(dir)
                .unwrap()
        };
        #[cfg(not(windows))]
        let f = std::fs::File::open(dir).unwrap();
        f.set_modified(t).unwrap();
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[test]
    fn names_are_listed_below_a_root_to_its_depth_and_only_videos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&root.join("a.mp4"));
        touch(&root.join("notes.txt"));
        touch(&root.join("sub/b.mkv"));
        touch(&root.join("sub/deeper/c.mp4"));
        touch(&root.join(".hidden/d.mp4"));
        let all = |depth| {
            let mut v: Vec<String> = videos(
                &[Root {
                    dir: root.to_path_buf(),
                    depth,
                }],
                |_| true,
                far(),
            )
            .iter()
            .map(|p| file_name(p))
            .collect();
            v.sort();
            v
        };
        assert_eq!(all(0), ["a.mp4"]);
        assert_eq!(all(1), ["a.mp4", "b.mkv"]);
        assert_eq!(all(5), ["a.mp4", "b.mkv", "c.mp4"]);
    }

    #[test]
    fn a_folder_that_is_not_allowed_is_not_read_and_a_changed_folder_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&root.join("a.mp4"));
        touch(&root.join("off/b.mp4"));
        let roots = [Root {
            dir: root.to_path_buf(),
            depth: 3,
        }];
        let off = root.join("off");
        let found = videos(&roots, |d| d != off, far());
        assert_eq!(found.len(), 1);
        // A new file changes the folder's modified time (set apart explicitly, as a quick test
        // may land in the same clock tick).
        touch(&root.join("c.mp4"));
        let later = SystemTime::now() + Duration::from_secs(5);
        set_dir_modified(root, later);
        assert_eq!(videos(&roots, |d| d != off, far()).len(), 2);
    }

    #[test]
    fn a_passed_deadline_ends_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("a.mp4"));
        let roots = [Root {
            dir: dir.path().to_path_buf(),
            depth: 3,
        }];
        assert!(videos(&roots, |_| true, Instant::now()).is_empty());
    }
}
