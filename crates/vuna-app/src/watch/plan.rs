//! Which folders to hold a watch on.
//!
//! The kernel's inotify watches one folder at a time, so the folders under a watched root are
//! picked here, breadth first, within a depth and a budget. The functions are pure: the
//! listing of subfolders is passed in.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

/// A folder the app wants to hear about, and how many levels below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub root: PathBuf,
    /// 0 is the folder alone, 1 adds its subfolders, and so on.
    pub depth: usize,
}

/// What to change to get from the folders watched now to the ones wanted.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub add: Vec<PathBuf>,
    pub remove: Vec<PathBuf>,
    /// The budget ran out before every wanted folder had a watch: the tree is only partly
    /// covered, so what the watches say cannot be trusted to be everything.
    pub truncated: bool,
}

/// `wants` without the ones another want already covers (a folder inside a wanted folder, with
/// no more levels than that one reaches), in a fixed order, so equal sets compare equal.
pub fn normalize(wants: &[Want]) -> Vec<Want> {
    let mut sorted: Vec<Want> = wants.to_vec();
    // Shortest paths first, deeper reach first, so a covering want comes before what it covers.
    sorted.sort_by(|a, b| {
        (
            a.root.components().count(),
            &a.root,
            std::cmp::Reverse(a.depth),
        )
            .cmp(&(
                b.root.components().count(),
                &b.root,
                std::cmp::Reverse(b.depth),
            ))
    });
    let mut kept: Vec<Want> = Vec::new();
    for w in sorted {
        if !kept.iter().any(|k| covers(k, &w.root, w.depth)) {
            kept.push(w);
        }
    }
    kept.sort_by(|a, b| a.root.cmp(&b.root));
    kept
}

/// Whether `want` reaches `dir` and `extra` levels below it.
fn covers(want: &Want, dir: &Path, extra: usize) -> bool {
    dir.strip_prefix(&want.root)
        .is_ok_and(|rel| rel.components().count() + extra <= want.depth)
}

/// How many more levels below `dir` the wants reach (the most of any want that covers it), or
/// `None` when no want reaches `dir`.
pub fn reach_below(wants: &[Want], dir: &Path) -> Option<usize> {
    wants
        .iter()
        .filter_map(|w| {
            let rel = dir.strip_prefix(&w.root).ok()?;
            w.depth.checked_sub(rel.components().count())
        })
        .max()
}

/// The folders to watch for `wants`, breadth first across all of them (so every root gets its
/// own watch before any gets a deep one), at most `budget`. `children` lists the subfolders of
/// a folder. The second value is whether the budget cut the list short.
pub fn expand(
    wants: &[Want],
    budget: usize,
    children: &mut dyn FnMut(&Path) -> Vec<PathBuf>,
) -> (Vec<PathBuf>, bool) {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<(PathBuf, usize)> =
        wants.iter().map(|w| (w.root.clone(), w.depth)).collect();
    while let Some((dir, left)) = queue.pop_front() {
        if !seen.insert(dir.clone()) {
            continue;
        }
        if out.len() >= budget {
            return (out, true);
        }
        out.push(dir.clone());
        if left > 0 {
            for child in children(&dir) {
                queue.push_back((child, left - 1));
            }
        }
    }
    (out, false)
}

/// The changes that make `watched` equal what `wants` ask for.
pub fn plan(
    wants: &[Want],
    watched: &HashSet<PathBuf>,
    budget: usize,
    children: &mut dyn FnMut(&Path) -> Vec<PathBuf>,
) -> Plan {
    let (target, truncated) = expand(wants, budget, children);
    let target_set: HashSet<&PathBuf> = target.iter().collect();
    let mut remove: Vec<PathBuf> = watched
        .iter()
        .filter(|w| !target_set.contains(w))
        .cloned()
        .collect();
    remove.sort();
    let add = target
        .into_iter()
        .filter(|d| !watched.contains(d))
        .collect();
    Plan {
        add,
        remove,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up tree: each folder lists the names below it.
    fn tree(spec: &[(&str, &[&str])]) -> impl FnMut(&Path) -> Vec<PathBuf> {
        let map: Vec<(PathBuf, Vec<PathBuf>)> = spec
            .iter()
            .map(|(d, kids)| {
                (
                    PathBuf::from(d),
                    kids.iter().map(|k| Path::new(d).join(k)).collect(),
                )
            })
            .collect();
        move |dir: &Path| {
            map.iter()
                .find(|(d, _)| d == dir)
                .map(|(_, k)| k.clone())
                .unwrap_or_default()
        }
    }

    fn want(root: &str, depth: usize) -> Want {
        Want {
            root: root.into(),
            depth,
        }
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn expands_breadth_first_down_to_the_depth() {
        let mut kids = tree(&[("/a", &["b", "c"]), ("/a/b", &["d"]), ("/a/b/d", &["e"])]);
        let (got, cut) = expand(&[want("/a", 2)], 100, &mut kids);
        assert_eq!(got, paths(&["/a", "/a/b", "/a/c", "/a/b/d"]));
        assert!(!cut);
        let (got, _) = expand(&[want("/a", 0)], 100, &mut kids);
        assert_eq!(got, paths(&["/a"]));
    }

    #[test]
    fn the_budget_cuts_the_deep_folders_first_and_says_so() {
        let mut kids = tree(&[("/a", &["b", "c"]), ("/a/b", &["d"]), ("/x", &["y"])]);
        // Every root gets its own watch before any root's children do.
        let (got, cut) = expand(&[want("/a", 5), want("/x", 5)], 3, &mut kids);
        assert_eq!(got, paths(&["/a", "/x", "/a/b"]));
        assert!(cut);
        let (got, cut) = expand(&[want("/a", 5), want("/x", 5)], 6, &mut kids);
        assert_eq!(got.len(), 6);
        assert!(!cut);
    }

    #[test]
    fn plan_adds_what_is_missing_and_removes_what_is_not_wanted() {
        let mut kids = tree(&[("/a", &["b"]), ("/a/b", &[])]);
        let watched: HashSet<PathBuf> = paths(&["/a", "/gone", "/old/sub"]).into_iter().collect();
        let p = plan(&[want("/a", 3)], &watched, 100, &mut kids);
        assert_eq!(p.add, paths(&["/a/b"]));
        assert_eq!(p.remove, paths(&["/gone", "/old/sub"]));
        assert!(!p.truncated);
        // Nothing to do when the watches are what was asked for.
        let same: HashSet<PathBuf> = paths(&["/a", "/a/b"]).into_iter().collect();
        assert_eq!(
            plan(&[want("/a", 3)], &same, 100, &mut kids),
            Plan::default()
        );
    }

    #[test]
    fn a_folder_reached_twice_is_watched_once() {
        let mut kids = tree(&[("/a", &["b"]), ("/a/b", &["c"])]);
        let (got, _) = expand(&[want("/a", 5), want("/a/b", 5)], 100, &mut kids);
        assert_eq!(got, paths(&["/a", "/a/b", "/a/b/c"]));
    }

    #[test]
    fn normalize_drops_wants_that_another_one_covers() {
        let wants = [
            want("/a/b", 1),
            want("/a", 3),
            want("/a/b/c/d", 5),
            want("/z", 0),
            want("/a/b/c", 0),
        ];
        // /a/b (1) and /a/b/c (0) lie within /a's three levels; /a/b/c/d reaches 5 more levels
        // from 3 down, which /a does not.
        assert_eq!(
            normalize(&wants),
            vec![want("/a", 3), want("/a/b/c/d", 5), want("/z", 0)]
        );
        // The order does not matter.
        let mut rev = wants.to_vec();
        rev.reverse();
        assert_eq!(normalize(&rev), normalize(&wants));
    }

    #[test]
    fn reach_below_is_what_is_left_of_the_deepest_covering_want() {
        let wants = [want("/a", 4), want("/a/b", 9)];
        assert_eq!(reach_below(&wants, Path::new("/a")), Some(4));
        assert_eq!(reach_below(&wants, Path::new("/a/x/y")), Some(2));
        assert_eq!(reach_below(&wants, Path::new("/a/b/c")), Some(8));
        assert_eq!(reach_below(&wants, Path::new("/a/1/2/3/4/5")), None);
        assert_eq!(reach_below(&wants, Path::new("/other")), None);
    }
}
