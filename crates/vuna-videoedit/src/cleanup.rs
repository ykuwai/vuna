//! Tidying the app's own scratch files: the preview mixes a vuna that is gone left behind, and
//! files a player still holds open (Windows refuses to delete those until it lets go).

use std::io;
use std::path::{Path, PathBuf};

/// The preview mix files are named `mix-<pid>-<n>.wav` (see the editor's sound preview).
fn mix_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("mix-")?;
    let (pid, tail) = rest.split_once('-')?;
    let wav = tail.len() > 4 && tail[tail.len() - 4..].eq_ignore_ascii_case(".wav");
    if !wav {
        return None;
    }
    pid.parse().ok()
}

/// Removes the preview mixes (`mix-<pid>-<n>.wav`) in `dir` left by vuna processes that are no
/// longer running (a crash, a kill). Those of running processes, this one included, and every
/// other file are left alone. Call it at start-up and on quit. Returns how many were removed;
/// a missing folder is 0.
pub fn sweep_preview_dir(dir: &Path) -> io::Result<usize> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let me = std::process::id();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(mix_pid) else {
            continue;
        };
        if pid == me || crate::leftovers::pid_alive(pid) {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_file())
            && std::fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Files to delete that may still be open elsewhere: on Windows a file mpv still plays (it
/// lets go a moment after `audio-remove`) cannot be deleted yet. [`DeferredDeletes::remove`]
/// tries at once and keeps what failed; [`DeferredDeletes::retry`] (on a later tick) tries
/// those again, and gives a file up after [`DeferredDeletes::MAX_TRIES`] (a start-up sweep
/// gets it then).
#[derive(Debug, Default)]
pub struct DeferredDeletes {
    pending: Vec<(PathBuf, u32)>,
}

impl DeferredDeletes {
    /// Tries per file before it is given up.
    pub const MAX_TRIES: u32 = 50;

    pub fn new() -> DeferredDeletes {
        DeferredDeletes::default()
    }

    /// Deletes `path` now, or keeps it for [`DeferredDeletes::retry`]. A file that is not
    /// there is done. Returns whether it is gone.
    pub fn remove(&mut self, path: impl Into<PathBuf>) -> bool {
        let path = path.into();
        if try_remove(&path) {
            return true;
        }
        if !self.pending.iter().any(|(p, _)| *p == path) {
            self.pending.push((path, 1));
        }
        false
    }

    /// Tries the kept files again. Returns how many are still waiting.
    pub fn retry(&mut self) -> usize {
        self.pending.retain_mut(|(p, tries)| {
            if try_remove(p) {
                return false;
            }
            *tries += 1;
            if *tries >= DeferredDeletes::MAX_TRIES {
                tracing::warn!("{} not deleted, given up", p.display());
                return false;
            }
            true
        });
        self.pending.len()
    }

    /// The files still waiting.
    pub fn pending(&self) -> Vec<&Path> {
        self.pending.iter().map(|(p, _)| p.as_path()).collect()
    }

    /// Whether `path` is waiting to be deleted (so it is not reused meanwhile).
    pub fn is_pending(&self, path: &Path) -> bool {
        self.pending.iter().any(|(p, _)| p == path)
    }
}

fn try_remove(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_mixes_of_processes_that_are_gone_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join(format!("mix-{}-3.wav", std::process::id()));
        let dead = dir.path().join("mix-99999999-1.wav");
        let other = dir.path().join("mix-notes.wav");
        let user = dir.path().join("song.wav");
        for p in [&mine, &dead, &other, &user] {
            std::fs::write(p, b"RIFF").unwrap();
        }
        assert_eq!(sweep_preview_dir(dir.path()).unwrap(), 1);
        assert!(!dead.exists());
        assert!(mine.exists() && other.exists() && user.exists());
        assert_eq!(sweep_preview_dir(&dir.path().join("none")).unwrap(), 0);
    }

    #[test]
    fn a_file_that_cannot_go_yet_is_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = DeferredDeletes::new();
        let gone = dir.path().join("a.wav");
        std::fs::write(&gone, b"x").unwrap();
        assert!(d.remove(&gone));
        assert!(!gone.exists());
        // A folder cannot be removed as a file: it stands for a file still held open.
        let held = dir.path().join("held.wav");
        std::fs::create_dir(&held).unwrap();
        assert!(!d.remove(&held));
        assert!(d.is_pending(&held));
        assert_eq!(d.retry(), 1);
        std::fs::remove_dir(&held).unwrap();
        assert_eq!(d.retry(), 0, "gone meanwhile: done");
    }
}
