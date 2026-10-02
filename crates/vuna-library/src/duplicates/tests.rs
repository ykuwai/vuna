//! Duplicate detection and cleanup on synthetic files in temp directories. Nothing here reads
//! anything but the files it creates, and the fake trash is a temp directory too.

use super::*;
use crate::paths::path_to_db;
use crate::test_support::{bytes, open_temp, write};
use crate::{Library, fingerprint};
use std::cell::RefCell;
use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering};

const MIB: usize = 1024 * 1024;

fn set_mtime(path: &Path, secs: u64) {
    let t = UNIX_EPOCH + Duration::from_secs(secs);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

struct Run<'a> {
    cancel: &'a AtomicBool,
    roots: Vec<PathBuf>,
    probes: RefCell<usize>,
}

fn scan(lib: &Library, files: &[PathBuf], run: &Run) -> Scan {
    let probe = |_: &Path| {
        *run.probes.borrow_mut() += 1;
        Some(FileInfo {
            width: Some(1920),
            height: Some(1080),
            codec: Some("h264".into()),
            duration: Some(10.0),
        })
    };
    lib.find_duplicates(
        files,
        &ScanContext {
            cancel: run.cancel,
            paused: &|| false,
            progress: &|_| {},
            probe: &probe,
            roots: &run.roots,
            throttle: Throttle::NONE,
            photos: None,
        },
    )
    .unwrap()
}

fn quick(lib: &Library, files: &[PathBuf], roots: Vec<PathBuf>) -> Scan {
    let cancel = AtomicBool::new(false);
    scan(
        lib,
        files,
        &Run {
            cancel: &cancel,
            roots,
            probes: RefCell::new(0),
        },
    )
}

fn names(g: &Group) -> Vec<String> {
    g.copies
        .iter()
        .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// A tree with every kind of pair the finder has to tell apart.
struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
    all: Vec<PathBuf>,
}

fn tree() -> Tree {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let base = bytes(5 * MIB, 0);
    let mut all = Vec::new();
    // Byte-identical copies in different folders.
    all.push(write(&root.join("a/movie.mp4"), &base));
    all.push(write(&root.join("b/movie copy.mp4"), &base));
    // The same size and the same v1 sample (differs at 1.5 MiB, outside head, middle and tail)
    // but a different content.
    let mut sneaky = base.clone();
    sneaky[MIB + MIB / 2] ^= 0xff;
    all.push(write(&root.join("c/sneaky.mp4"), &sneaky));
    // A re-encoded lookalike: another size altogether.
    all.push(write(&root.join("c/reencoded.mp4"), &bytes(3 * MIB, 9)));
    // Two tiny identical files (the whole file is inside v1's sample).
    all.push(write(&root.join("a/tiny.mp4"), b"tiny video"));
    all.push(write(&root.join("b/tiny.mp4"), b"tiny video"));
    // Empty files are never duplicates.
    all.push(write(&root.join("a/empty.mp4"), b""));
    all.push(write(&root.join("b/empty.mp4"), b""));
    Tree {
        _dir: dir,
        root,
        all,
    }
}

#[test]
fn identical_files_group_and_lookalikes_do_not() {
    let (_d, lib) = open_temp();
    let t = tree();
    let found = quick(&lib, &t.all, vec![]);
    assert!(!found.cancelled);
    let mut sets: Vec<Vec<String>> = found.groups.iter().map(names).collect();
    sets.iter_mut().for_each(|s| s.sort());
    sets.sort();
    assert_eq!(
        sets,
        vec![
            vec!["movie copy.mp4".to_string(), "movie.mp4".to_string()],
            vec!["tiny.mp4".to_string(), "tiny.mp4".to_string()],
        ]
    );
    // The sneaky file shares the movie's v1 fingerprint (that is the hole the full hash closes).
    let a = fingerprint(&t.root.join("a/movie.mp4")).unwrap();
    let s = fingerprint(&t.root.join("c/sneaky.mp4")).unwrap();
    assert_eq!(a, s);
    let movie = found
        .groups
        .iter()
        .find(|g| g.size == (5 * MIB) as u64)
        .unwrap();
    assert!(movie.copies.iter().all(|c| !c.path.ends_with("sneaky.mp4")));
    assert_eq!(movie.media, Some(a));
    // Sorted by what can be freed.
    assert_eq!(found.groups[0].size, (5 * MIB) as u64);
    assert_eq!(found.groups[0].reclaimable(), (5 * MIB) as u64);
    assert_eq!(found.groups[1].reclaimable(), 10);
}

#[test]
fn a_file_seen_twice_or_missing_is_not_a_duplicate() {
    let (_d, lib) = open_temp();
    let t = tree();
    let one = t.root.join("a/movie.mp4");
    let found = quick(&lib, &[one.clone(), one, t.root.join("nope.mp4")], vec![]);
    assert!(found.groups.is_empty());
}

#[cfg(unix)]
#[test]
fn hard_links_and_symlinks_are_one_file_not_duplicates() {
    let (_d, lib) = open_temp();
    let t = tree();
    let movie = t.root.join("a/movie.mp4");
    let hard = t.root.join("a/movie hard.mp4");
    std::fs::hard_link(&movie, &hard).unwrap();
    let soft = t.root.join("a/movie soft.mp4");
    std::os::unix::fs::symlink(&movie, &soft).unwrap();
    // Only the file, its hard link and its symlink: one file, three names.
    let only = quick(&lib, &[movie.clone(), hard.clone(), soft.clone()], vec![]);
    assert!(only.groups.is_empty());
    assert!(same_file(&movie, &hard) && same_file(&movie, &soft));

    // Next to a real copy elsewhere: two files, and the names of the first are its aliases.
    let copy = t.root.join("b/movie copy.mp4");
    let found = quick(
        &lib,
        &[movie.clone(), hard.clone(), soft.clone(), copy.clone()],
        vec![],
    );
    assert_eq!(found.groups.len(), 1);
    let g = &found.groups[0];
    assert_eq!(g.copies.len(), 2);
    let linked = g.copies.iter().find(|c| c.linked()).unwrap();
    assert_eq!(linked.aliases.len(), 2);
    // A hard link frees nothing: only the real copy counts.
    let plain = g.copies.iter().find(|c| !c.linked()).unwrap();
    assert_eq!(plain.path, copy);
    // A symlink alone (its target not among the candidates) is nobody's duplicate.
    let lone = quick(&lib, &[soft, copy], vec![]);
    assert!(lone.groups.is_empty());
}

#[test]
fn keep_proposal_prefers_resolution_bitrate_registered_folder_age_then_path() {
    let info = |w, h, d| FileInfo {
        width: Some(w),
        height: Some(h),
        codec: None,
        duration: Some(d),
    };
    let copy = |name: &str, i: FileInfo, size: u64, registered: bool, mtime: i64| FileCopy {
        path: PathBuf::from(name),
        aliases: vec![],
        size,
        mtime_ns: mtime,
        info: i,
        registered,
        content: None,
    };
    let mut c = [
        copy("/z/registered-old", info(1280, 720, 10.0), 100, true, 1),
        copy("/z/sharp", info(1920, 1080, 10.0), 100, false, 9),
        copy("/z/fat", info(1280, 720, 10.0), 900, false, 5),
        copy("/z/unknown", FileInfo::default(), 100, true, 0),
    ];
    c.sort_by(keep_order);
    let order: Vec<_> = c.iter().map(|c| c.path.to_str().unwrap()).collect();
    // Picture first, then bitrate (the same length, more bytes), then the registered folder.
    assert_eq!(
        order,
        ["/z/sharp", "/z/fat", "/z/registered-old", "/z/unknown"]
    );

    // Equal in everything measurable: registered folder, then the older, then the path.
    let same = |name: &str, registered: bool, mtime: i64| {
        copy(name, FileInfo::default(), 10, registered, mtime)
    };
    let mut e = [
        same("/b", false, 1),
        same("/a-new", true, 9),
        same("/a-old", true, 2),
        same("/c", false, 1),
    ];
    e.sort_by(keep_order);
    let order: Vec<_> = e.iter().map(|c| c.path.to_str().unwrap()).collect();
    assert_eq!(order, ["/a-old", "/a-new", "/b", "/c"]);
}

#[test]
fn a_copy_in_a_registered_folder_is_proposed_and_mtime_does_not_split_a_group() {
    let (_d, lib) = open_temp();
    let t = tree();
    let old = t.root.join("a/movie.mp4");
    let new = t.root.join("b/movie copy.mp4");
    set_mtime(&old, 2_000_000_000);
    set_mtime(&new, 1_000_000_000);
    // Different modification times, same content: still one group; the older is proposed.
    let found = quick(&lib, &[old.clone(), new.clone()], vec![]);
    assert_eq!(found.groups.len(), 1);
    assert_eq!(found.groups[0].copies[0].path, new);
    // With the newer one in a registered folder, that one wins.
    let found = quick(&lib, &[old.clone(), new], vec![t.root.join("a")]);
    assert_eq!(found.groups[0].copies[0].path, old);
    assert!(found.groups[0].copies[0].registered);
}

#[test]
fn results_are_cached_by_size_and_mtime_and_reused() {
    let (_d, lib) = open_temp();
    let t = tree();
    let files = vec![t.root.join("a/movie.mp4"), t.root.join("b/movie copy.mp4")];
    let cancel = AtomicBool::new(false);
    let run = Run {
        cancel: &cancel,
        roots: vec![],
        probes: RefCell::new(0),
    };
    let first = scan(&lib, &files, &run);
    assert_eq!(*run.probes.borrow(), 1, "one probe per group");
    assert_ne!(first.groups[0].hash, "cached-marker");

    // Plant a marker where the hash is cached: a second scan must return it, not read the file.
    lib.lock()
        .execute("UPDATE file_scan SET full = 'cached-marker'", [])
        .unwrap();
    let second = scan(&lib, &files, &run);
    assert_eq!(second.groups[0].hash, "cached-marker");
    assert_eq!(*run.probes.borrow(), 1, "the probe result is cached too");

    // A file that changed (new modification time) is read again, so it no longer carries the
    // marker and no longer matches the other one, which still does.
    set_mtime(&files[0], 1_500_000_000);
    let third = scan(&lib, &files, &run);
    assert!(third.groups.is_empty());
    let real: Option<String> = lib
        .lock()
        .query_row(
            "SELECT full FROM file_scan WHERE path LIKE '%movie.mp4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(real.unwrap(), first.groups[0].hash);
}

#[test]
fn a_cancelled_scan_stops_and_the_next_one_resumes_from_the_cache() {
    let (_d, lib) = open_temp();
    let t = tree();
    let files = vec![
        t.root.join("a/movie.mp4"),
        t.root.join("b/movie copy.mp4"),
        t.root.join("a/tiny.mp4"),
        t.root.join("b/tiny.mp4"),
    ];
    let cancel = AtomicBool::new(false);
    let probe = |_: &Path| None;
    let result = lib
        .find_duplicates(
            &files,
            &ScanContext {
                cancel: &cancel,
                paused: &|| false,
                // Stop as soon as the first file has been hashed.
                progress: &|p| {
                    if p.phase == Phase::Hashing && p.done >= 1 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
                probe: &probe,
                roots: &[],
                throttle: Throttle::NONE,
                photos: None,
            },
        )
        .unwrap();
    assert!(result.cancelled && result.groups.is_empty());
    let hashed: i64 = lib
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM file_scan WHERE full IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hashed >= 1, "what was hashed stays cached");

    cancel.store(false, Ordering::Relaxed);
    let again = quick(&lib, &files, vec![]);
    assert_eq!(again.groups.len(), 2);
}

#[test]
fn pausing_waits_and_throttling_still_finishes() {
    let (_d, lib) = open_temp();
    let t = tree();
    let files = vec![t.root.join("a/tiny.mp4"), t.root.join("b/tiny.mp4")];
    let cancel = AtomicBool::new(false);
    let polls = RefCell::new(0);
    let probe = |_: &Path| None;
    let found = lib
        .find_duplicates(
            &files,
            &ScanContext {
                cancel: &cancel,
                // Paused twice, then it goes on.
                paused: &|| {
                    *polls.borrow_mut() += 1;
                    *polls.borrow() <= 2
                },
                progress: &|_| {},
                probe: &probe,
                roots: &[],
                throttle: Throttle { duty: 0.5 },
                photos: None,
            },
        )
        .unwrap();
    assert_eq!(found.groups.len(), 1);
    assert!(*polls.borrow() > 2);
}

fn group_of(t: &Tree, lib: &Library, roots: Vec<PathBuf>) -> Group {
    let files = vec![t.root.join("a/movie.mp4"), t.root.join("b/movie copy.mp4")];
    let mut found = quick(lib, &files, roots);
    found.groups.remove(0)
}

/// Moves a file into a directory instead of deleting it, like a trash can.
struct FakeTrash {
    dir: PathBuf,
    calls: RefCell<Vec<PathBuf>>,
    fail: bool,
}

impl Trasher for FakeTrash {
    fn send_to_trash(&self, path: &Path) -> std::result::Result<(), String> {
        self.calls.borrow_mut().push(path.to_path_buf());
        if self.fail {
            return Err("no trash here".into());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        std::fs::rename(path, self.dir.join(path.file_name().unwrap())).map_err(|e| e.to_string())
    }
}

fn fake_trash(t: &Tree, fail: bool) -> FakeTrash {
    FakeTrash {
        dir: t.root.join("trash-can"),
        calls: RefCell::new(Vec::new()),
        fail,
    }
}

#[test]
fn plan_never_leaves_no_copy_and_refuses_kept_linked_and_playing() {
    let (_d, lib) = open_temp();
    let t = tree();
    let g = group_of(&t, &lib, vec![]);
    let (a, b) = (g.copies[0].path.clone(), g.copies[1].path.clone());
    let idle = |_: &Path| false;

    // The ordinary case.
    let plan = plan_cleanup(&g, &a, std::slice::from_ref(&b), &idle).unwrap();
    assert_eq!(plan.victims, std::slice::from_ref(&b));
    assert_eq!(plan.bytes, (5 * MIB) as u64);

    // Every copy chosen: the kept one is among them, or nothing would be left.
    assert_eq!(
        plan_cleanup(&g, &a, &[a.clone(), b.clone()], &idle),
        Err(Refusal::KeepChosen)
    );
    assert_eq!(
        plan_cleanup(&g, &a, std::slice::from_ref(&a), &idle),
        Err(Refusal::KeepChosen)
    );
    // Nothing chosen, unknown files.
    assert_eq!(
        plan_cleanup(&g, &a, &[], &idle),
        Err(Refusal::NothingChosen)
    );
    assert_eq!(
        plan_cleanup(&g, Path::new("/elsewhere"), std::slice::from_ref(&b), &idle),
        Err(Refusal::KeepNotInGroup)
    );
    assert_eq!(
        plan_cleanup(&g, &a, &[PathBuf::from("/elsewhere")], &idle),
        Err(Refusal::NotInGroup(PathBuf::from("/elsewhere")))
    );
    // A file open in a tab or window.
    let playing_b = |p: &Path| p == b;
    assert_eq!(
        plan_cleanup(&g, &a, std::slice::from_ref(&b), &playing_b),
        Err(Refusal::Playing(b.clone()))
    );
    // A copy with other names.
    let mut linked = g.clone();
    linked.copies[1]
        .aliases
        .push(PathBuf::from("/other/name.mp4"));
    assert_eq!(
        plan_cleanup(&linked, &a, std::slice::from_ref(&b), &idle),
        Err(Refusal::Linked(b.clone()))
    );
    // A group left with a single copy can never be cleaned up.
    let mut one = g.clone();
    one.copies.truncate(1);
    assert_eq!(
        plan_cleanup(&one, &a, &[b], &idle),
        Err(Refusal::NotInGroup(g.copies[1].path.clone()))
    );
}

#[test]
fn cleanup_trashes_the_victim_only_and_the_library_follows_the_kept_copy() {
    let (_d, lib) = open_temp();
    let t = tree();
    let g = group_of(&t, &lib, vec![]);
    let (keep, victim) = (g.copies[0].path.clone(), g.copies[1].path.clone());
    let media = g.media.clone().unwrap();
    // The victim is the one that was watched, with a history entry and a bookmark.
    lib.record_open(&media, &victim, "Movie", Some(10.0))
        .unwrap();
    lib.add_bookmark(&media, 3.0, Some("scene")).unwrap();
    lib.set_favorite(&media, true).unwrap();

    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&victim), &|_| false).unwrap();
    let trash = fake_trash(&t, false);
    let out = execute_cleanup(&lib, &g, &plan, &trash, &|_| false, &AtomicBool::new(false));
    assert_eq!(out.trashed, std::slice::from_ref(&victim));
    assert!(out.refused.is_empty() && out.failed.is_empty());
    assert!(!victim.exists() && keep.exists());
    assert!(
        t.root
            .join("trash-can")
            .join(victim.file_name().unwrap())
            .exists()
    );

    // Same media, now at the kept path; bookmark and favorite untouched; scan cache forgotten.
    assert_eq!(lib.paths(&media).unwrap(), std::slice::from_ref(&keep));
    assert_eq!(lib.bookmarks(&media).unwrap().len(), 1);
    assert!(lib.is_favorite(&media).unwrap());
    let cached: i64 = lib
        .lock()
        .query_row(
            "SELECT COUNT(*) FROM file_scan WHERE path = ?1",
            [path_to_db(&victim)],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cached, 0);
}

#[test]
fn a_failing_trash_leaves_the_file_and_the_library_alone() {
    let (_d, lib) = open_temp();
    let t = tree();
    let g = group_of(&t, &lib, vec![]);
    let (keep, victim) = (g.copies[0].path.clone(), g.copies[1].path.clone());
    let media = g.media.clone().unwrap();
    lib.record_open(&media, &victim, "Movie", None).unwrap();
    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&victim), &|_| false).unwrap();
    let trash = fake_trash(&t, true);
    let out = execute_cleanup(&lib, &g, &plan, &trash, &|_| false, &AtomicBool::new(false));
    assert!(out.trashed.is_empty());
    assert_eq!(out.failed.len(), 1);
    assert!(victim.exists() && keep.exists());
    assert_eq!(lib.paths(&media).unwrap(), [victim]);
}

#[test]
fn stale_data_is_caught_right_before_trashing() {
    let (_d, lib) = open_temp();
    let t = tree();
    let g = group_of(&t, &lib, vec![]);
    let (keep, victim) = (g.copies[0].path.clone(), g.copies[1].path.clone());
    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&victim), &|_| false).unwrap();
    let go = |g: &Group, plan: &CleanupPlan| {
        let trash = fake_trash(&t, false);
        let out = execute_cleanup(&lib, g, plan, &trash, &|_| false, &AtomicBool::new(false));
        assert!(trash.calls.borrow().len() == out.trashed.len());
        out
    };

    // 1. The victim changed size.
    let original = std::fs::read(&victim).unwrap();
    std::fs::write(&victim, [&original[..], b"x"].concat()).unwrap();
    let out = go(&g, &plan);
    assert_eq!(
        out.refused,
        [(victim.clone(), Refusal::Changed(victim.clone()))]
    );
    assert!(victim.exists());

    // 2. Same size and same modification time but different content: only a fresh hash sees it.
    let mut other = original.clone();
    other[100] ^= 1;
    let ns = g.copies[1].mtime_ns as u64;
    std::fs::write(&victim, &other).unwrap();
    let restore = |path: &Path| {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(
                UNIX_EPOCH + Duration::new(ns / 1_000_000_000, (ns % 1_000_000_000) as u32),
            )
            .unwrap();
    };
    restore(&victim);
    let out = go(&g, &plan);
    assert_eq!(
        out.refused,
        [(victim.clone(), Refusal::ContentDiffers(victim.clone()))]
    );
    assert!(victim.exists());

    // 3. The victim is gone.
    std::fs::remove_file(&victim).unwrap();
    let out = go(&g, &plan);
    assert_eq!(
        out.refused,
        [(victim.clone(), Refusal::Missing(victim.clone()))]
    );

    // 4. The file to keep changed or is gone: nothing is trashed, even a good copy.
    write(&victim, &original);
    restore(&victim);
    std::fs::write(&keep, b"replaced").unwrap();
    let out = go(&g, &plan);
    assert!(out.trashed.is_empty() && out.refused.len() == 1);
    assert_eq!(out.refused[0].1, Refusal::Changed(keep.clone()));
    std::fs::remove_file(&keep).unwrap();
    let out = go(&g, &plan);
    assert_eq!(out.refused[0].1, Refusal::Missing(keep.clone()));
    assert!(victim.exists());
}

#[test]
fn playing_is_checked_again_when_the_work_starts() {
    let (_d, lib) = open_temp();
    let t = tree();
    let g = group_of(&t, &lib, vec![]);
    let (keep, victim) = (g.copies[0].path.clone(), g.copies[1].path.clone());
    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&victim), &|_| false).unwrap();
    // A tab opened the file between the confirmation and the trashing.
    let trash = fake_trash(&t, false);
    let v = victim.clone();
    let out = execute_cleanup(
        &lib,
        &g,
        &plan,
        &trash,
        &move |p| p == v,
        &AtomicBool::new(false),
    );
    assert!(trash.calls.borrow().is_empty());
    assert_eq!(out.refused, [(victim.clone(), Refusal::Playing(victim))]);
}

#[cfg(unix)]
#[test]
fn a_victim_that_is_the_same_file_as_the_kept_one_is_never_trashed() {
    let (_d, lib) = open_temp();
    let t = tree();
    let mut g = group_of(&t, &lib, vec![]);
    let (keep, victim) = (g.copies[0].path.clone(), g.copies[1].path.clone());
    // A stale group that lists a hard link of the kept file as a second copy.
    let link = t.root.join("a/hard.mp4");
    std::fs::hard_link(&keep, &link).unwrap();
    g.copies[1].path = link.clone();
    let plan = plan_cleanup(&g, &keep, std::slice::from_ref(&link), &|_| false).unwrap();
    let trash = fake_trash(&t, false);
    let out = execute_cleanup(&lib, &g, &plan, &trash, &|_| false, &AtomicBool::new(false));
    assert!(trash.calls.borrow().is_empty());
    assert_eq!(out.refused, [(link.clone(), Refusal::SameAsKept(link))]);
    assert!(victim.exists());
}

#[test]
fn the_last_copy_is_never_trashed_even_if_the_plan_says_so() {
    let (_d, lib) = open_temp();
    let t = tree();
    let mut g = group_of(&t, &lib, vec![]);
    let keep = g.copies[0].path.clone();
    let victim = g.copies[1].path.clone();
    // A hand-made plan that skips `plan_cleanup`, against a group of a single copy.
    g.copies.truncate(1);
    let plan = CleanupPlan {
        keep: keep.clone(),
        victims: vec![victim.clone()],
        bytes: 0,
    };
    let trash = fake_trash(&t, false);
    let out = execute_cleanup(&lib, &g, &plan, &trash, &|_| false, &AtomicBool::new(false));
    assert!(trash.calls.borrow().is_empty());
    assert_eq!(out.refused.len(), 1);
    assert!(keep.exists() && victim.exists());
}

#[test]
fn bookmarks_position_and_favorite_are_shared_by_every_copy() {
    // D2: they hang on the v1 fingerprint, and identical files have the same one.
    let (_d, lib) = open_temp();
    let t = tree();
    let (a, b) = (t.root.join("a/movie.mp4"), t.root.join("b/movie copy.mp4"));
    let (ia, ib) = (fingerprint(&a).unwrap(), fingerprint(&b).unwrap());
    assert_eq!(ia, ib);
    lib.record_open(&ia, &a, "Movie", Some(100.0)).unwrap();
    lib.save_position(&ia, 42.0, Some(100.0), true).unwrap();
    lib.add_bookmark(&ia, 12.5, Some("Great scene")).unwrap();
    lib.set_favorite(&ia, true).unwrap();
    // Opened from the other copy.
    lib.record_open(&ib, &b, "", None).unwrap();
    assert_eq!(lib.playback(&ib).unwrap().unwrap().position, 42.0);
    assert_eq!(lib.bookmarks(&ib).unwrap().len(), 1);
    assert!(lib.is_favorite(&ib).unwrap());
    let mut paths = lib.paths(&ib).unwrap();
    paths.sort();
    assert_eq!(paths, [a, b]);
}

#[test]
fn empty_files_directories_and_missing_paths_are_skipped() {
    let (_d, lib) = open_temp();
    let t = tree();
    let files = vec![
        t.root.join("a"),
        t.root.join("missing.mp4"),
        t.root.join("a/empty.mp4"),
        t.root.join("b/empty.mp4"),
    ];
    assert!(quick(&lib, &files, vec![]).groups.is_empty());
}

#[test]
fn a_recorded_probe_is_found_until_the_file_changes() {
    let (d, lib) = open_temp();
    let file = write(&d.path().join("clip.mp4"), &bytes(2000, 1));
    assert_eq!(lib.probed_info(&file).unwrap(), None);

    let info = FileInfo {
        width: Some(640),
        height: Some(360),
        codec: Some("h264".into()),
        duration: Some(83.5),
    };
    lib.record_probe(&file, &info).unwrap();
    assert_eq!(lib.probed_info(&file).unwrap(), Some(info));

    // The file grew (a copy still running, an edit): the old length must not be shown.
    write(&file, &bytes(3000, 1));
    assert_eq!(lib.probed_info(&file).unwrap(), None);

    // A probe that found nothing is remembered too, so the file is not opened again and again.
    lib.record_probe(&file, &FileInfo::default()).unwrap();
    assert_eq!(lib.probed_info(&file).unwrap(), Some(FileInfo::default()));
}
