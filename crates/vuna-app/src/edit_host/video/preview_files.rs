//! The preview's mix files (`mix-<pid>-<n>.wav` in the cache, see `sound.rs`): removed when they
//! are of no use any more, also when the player still holds one open (Windows refuses to delete
//! a file mpv has open until it has let it go: the removal is tried again on later syncs), and
//! the ones a crashed or killed vuna left behind are swept at start.
//!
//! The sweep is local for now: `vuna-videoedit` is getting a helper of its own for it (and its
//! `pid_alive`); once that is there this can call it instead.

use crate::sync::MutexExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Files that could not be removed yet, tried again on every sync of a window with an editor.
static LATER: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The first mix files the queue keeps (a file that never goes away is not tried forever).
const MAX_QUEUED: usize = 64;

/// Removes `path` now, or later when it cannot be removed yet.
pub(super) fn remove(path: PathBuf) {
    if let Some(p) = try_remove(path) {
        let mut later = LATER.locked();
        if !later.contains(&p) && later.len() < MAX_QUEUED {
            later.push(p);
        }
    }
}

/// `None` when the file is gone (removed now, or not there); the path back when it stays.
fn try_remove(path: PathBuf) -> Option<PathBuf> {
    match std::fs::remove_file(&path) {
        Ok(()) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(path),
    }
}

/// Tries the waiting removals again (cheap when none wait).
pub(super) fn retry() {
    let waiting: Vec<PathBuf> = {
        let mut later = LATER.locked();
        if later.is_empty() {
            return;
        }
        std::mem::take(&mut *later)
    };
    let left: Vec<PathBuf> = waiting.into_iter().filter_map(try_remove).collect();
    let mut later = LATER.locked();
    for p in left {
        if !later.contains(&p) {
            later.push(p);
        }
    }
}

/// How many removals wait (for tests).
#[cfg(test)]
pub(super) fn waiting() -> usize {
    LATER.locked().len()
}

/// The process that made a mix file named `mix-<pid>-<n>.wav`.
fn pid_of(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("mix-")?.strip_suffix(".wav")?;
    let (pid, n) = rest.split_once('-')?;
    n.parse::<u64>().ok()?;
    pid.parse().ok()
}

/// Removes the mix files in `dir` made by processes other than `me` that no longer run
/// (`alive`). Returns how many went. Nothing but `mix-<pid>-<n>.wav` files is looked at.
pub(super) fn sweep(dir: &Path, me: u32, alive: impl Fn(u32) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(pid_of) else {
            continue;
        };
        if pid == me || alive(pid) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Sweeps the preview folder on a worker thread (at start).
pub(super) fn sweep_at_start(dir: PathBuf) {
    crate::spawn::named("vuna-edit-mix-sweep", move || {
        let n = sweep(&dir, std::process::id(), pid_alive);
        if n > 0 {
            tracing::info!("removed {n} preview mix file(s) left by an earlier run");
        }
    });
}

/// Whether process `pid` runs. When in doubt, yes: nothing of a running process is removed.
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    if pid <= 0 {
        return true;
    }
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: plain calls with a handle that is closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // No such process; any other failure (access denied) means it exists.
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut code = 0_u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok == 0 || code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_mix_files_of_processes_that_are_gone_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, b"RIFF").unwrap();
            p
        };
        let mine = file("mix-100-1.wav");
        let dead = file("mix-200-3.wav");
        let dead2 = file("mix-200-4.wav");
        let running = file("mix-300-1.wav");
        let other = file("notes.wav");
        let odd = file("mix-200-x.wav");
        let n = sweep(dir.path(), 100, |pid| pid == 300);
        assert_eq!(n, 2);
        assert!(mine.exists(), "this process's own");
        assert!(running.exists(), "a running process's");
        assert!(!dead.exists() && !dead2.exists());
        assert!(other.exists() && odd.exists(), "nothing else is touched");
        // A folder that is not there is nothing to sweep.
        assert_eq!(sweep(&dir.path().join("none"), 1, |_| false), 0);
        assert!(pid_alive(std::process::id()));
    }

    #[test]
    fn a_file_that_cannot_go_yet_is_tried_again_later() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in the place of the file stands for one the player still holds.
        let held = dir.path().join("mix-1-1.wav");
        std::fs::create_dir(&held).unwrap();
        remove(held.clone());
        assert!(waiting() >= 1);
        assert!(LATER.locked().contains(&held));
        retry();
        assert!(LATER.locked().contains(&held), "still held");
        // Let go: the next sync removes it.
        std::fs::remove_dir(&held).unwrap();
        std::fs::write(&held, b"RIFF").unwrap();
        retry();
        assert!(!held.exists());
        assert!(!LATER.locked().contains(&held));
        // A file that is there goes at once.
        let free = dir.path().join("mix-1-2.wav");
        std::fs::write(&free, b"RIFF").unwrap();
        remove(free.clone());
        assert!(!free.exists());
        assert!(!LATER.locked().contains(&free));
    }
}
