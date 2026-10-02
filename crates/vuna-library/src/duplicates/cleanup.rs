//! The one destructive step: sending copies to the OS trash, after fresh checks.

use super::scan::hash_file_now;
use super::{FileCopy, Group, mtime_ns, same_file};
use crate::Library;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// The only thing that can be done to a file here: send it to the OS trash, from where the user
/// can restore it. There is deliberately no way to delete, and the implementation must never
/// fall back to deleting when the trash is unavailable.
pub trait Trasher {
    fn send_to_trash(&self, path: &Path) -> std::result::Result<(), String>;
}

/// Why a cleanup was refused or a copy left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing was chosen to trash.
    NothingChosen,
    /// The file to keep is not one of the group's copies.
    KeepNotInGroup,
    /// A chosen file is not one of the group's copies.
    NotInGroup(PathBuf),
    /// The file to keep was chosen for trashing.
    KeepChosen,
    /// Trashing all of them would leave no copy.
    WouldRemoveLastCopy,
    /// The file has other names (a hard link or symlink), so removing this one frees nothing
    /// or leaves a dangling link.
    Linked(PathBuf),
    /// The file is open in a tab or window.
    Playing(PathBuf),
    /// The file is gone.
    Missing(PathBuf),
    /// Its size or modification time is not what the scan saw.
    Changed(PathBuf),
    /// Its content is not the same as the kept file's.
    ContentDiffers(PathBuf),
    /// It is the same file as the kept one.
    SameAsKept(PathBuf),
}

/// A checked choice: keep `keep`, trash `victims`.
#[derive(Debug, Clone, PartialEq)]
pub struct CleanupPlan {
    pub keep: PathBuf,
    pub victims: Vec<PathBuf>,
    /// Bytes the victims take.
    pub bytes: u64,
}

/// Checks a choice against the group's data, without touching any file: at least one copy is
/// left (the kept one), none chosen is the kept one, is linked or is `playing`.
pub fn plan_cleanup(
    group: &Group,
    keep: &Path,
    victims: &[PathBuf],
    playing: &dyn Fn(&Path) -> bool,
) -> std::result::Result<CleanupPlan, Refusal> {
    let kept = group
        .copies
        .iter()
        .find(|c| c.path == keep)
        .ok_or(Refusal::KeepNotInGroup)?;
    if victims.is_empty() {
        return Err(Refusal::NothingChosen);
    }
    let mut bytes = 0;
    let mut chosen: Vec<&FileCopy> = Vec::new();
    for v in victims {
        let copy = group
            .copies
            .iter()
            .find(|c| c.path == *v)
            .ok_or_else(|| Refusal::NotInGroup(v.clone()))?;
        if copy.path == kept.path {
            return Err(Refusal::KeepChosen);
        }
        if chosen.iter().any(|c| c.path == copy.path) {
            continue;
        }
        if copy.linked() {
            return Err(Refusal::Linked(copy.path.clone()));
        }
        if playing(&copy.path) || copy.aliases.iter().any(|a| playing(a)) {
            return Err(Refusal::Playing(copy.path.clone()));
        }
        bytes += copy.size;
        chosen.push(copy);
    }
    // The kept copy is never among the chosen, so this only fails for a corrupt group, but the
    // rule is worth stating where it is enforced.
    if chosen.len() >= group.copies.len() {
        return Err(Refusal::WouldRemoveLastCopy);
    }
    Ok(CleanupPlan {
        keep: kept.path.clone(),
        victims: chosen.iter().map(|c| c.path.clone()).collect(),
        bytes,
    })
}

/// What [`execute_cleanup`] did, per file.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub trashed: Vec<PathBuf>,
    /// Not touched, and why.
    pub refused: Vec<(PathBuf, Refusal)>,
    /// The trash failed; the file is untouched.
    pub failed: Vec<(PathBuf, String)>,
}

/// Sends the plan's victims to the trash, one by one, each only after a fresh check that does
/// not use the cache: the kept file still exists with the size and modification time the scan
/// saw and hashes (now) to the group's hash; the victim does too and is not the same file as
/// the kept one; and `playing` says it is not open. Anything that fails a check is left where
/// it is. After a copy is trashed the library's records of its path follow the kept copy (the
/// history and favorites keep pointing at a file that exists).
///
/// In a group of similar photos the files do not share a hash, so each file (the kept one and
/// every victim) is checked against the hash it had when the scan listed it: what goes to the
/// trash is exactly the file the user was shown. The records follow the kept copy only for a
/// victim whose bytes are the kept file's; a different picture keeps its own.
///
/// Blocking (it reads the files): call on a worker thread.
pub fn execute_cleanup(
    lib: &Library,
    group: &Group,
    plan: &CleanupPlan,
    trasher: &dyn Trasher,
    playing: &dyn Fn(&Path) -> bool,
    cancel: &AtomicBool,
) -> Outcome {
    let mut out = Outcome::default();
    let Some(kept) = group.copies.iter().find(|c| c.path == plan.keep) else {
        out.refused.extend(
            plan.victims
                .iter()
                .map(|v| (v.clone(), Refusal::KeepNotInGroup)),
        );
        return out;
    };
    // The file that stays must be exactly what the group says.
    let expected = |c: &FileCopy| -> Option<String> {
        if group.similar {
            c.content.clone()
        } else {
            Some(group.hash.clone())
        }
    };
    let keep_ok = matches_scan(&kept.path, kept)
        && expected(kept).is_some_and(|h| {
            hash_file_now(&kept.path, kept.size, cancel).as_deref() == Some(h.as_str())
        });
    if !keep_ok {
        let reason = if std::fs::metadata(&kept.path).is_err() {
            Refusal::Missing(kept.path.clone())
        } else {
            Refusal::Changed(kept.path.clone())
        };
        out.refused
            .extend(plan.victims.iter().map(|v| (v.clone(), reason.clone())));
        return out;
    }
    let mut remaining = group.copies.len();
    for victim in &plan.victims {
        let refuse = |out: &mut Outcome, why: Refusal| out.refused.push((victim.clone(), why));
        // Never the last copy, whatever the plan says.
        if remaining <= 1 {
            refuse(&mut out, Refusal::WouldRemoveLastCopy);
            continue;
        }
        let Some(copy) = group.copies.iter().find(|c| c.path == *victim) else {
            refuse(&mut out, Refusal::NotInGroup(victim.clone()));
            continue;
        };
        if copy.linked() {
            refuse(&mut out, Refusal::Linked(victim.clone()));
            continue;
        }
        if playing(victim) {
            refuse(&mut out, Refusal::Playing(victim.clone()));
            continue;
        }
        if same_file(victim, &kept.path) {
            refuse(&mut out, Refusal::SameAsKept(victim.clone()));
            continue;
        }
        let Ok(meta) = std::fs::metadata(victim) else {
            refuse(&mut out, Refusal::Missing(victim.clone()));
            continue;
        };
        if !meta.is_file() || !matches_scan(victim, copy) {
            refuse(&mut out, Refusal::Changed(victim.clone()));
            continue;
        }
        let hash_ok = expected(copy).is_some_and(|h| {
            hash_file_now(victim, copy.size, cancel).as_deref() == Some(h.as_str())
        });
        if !hash_ok {
            refuse(&mut out, Refusal::ContentDiffers(victim.clone()));
            continue;
        }
        // The last look before the move: a video may have been opened while hashing.
        if playing(victim) {
            refuse(&mut out, Refusal::Playing(victim.clone()));
            continue;
        }
        match trasher.send_to_trash(victim) {
            Ok(()) => {
                remaining -= 1;
                out.trashed.push(victim.clone());
                // Another picture keeps its own bookmarks and place: they are not the kept
                // file's to take over.
                if (!group.similar || copy.content == kept.content)
                    && let Err(e) = lib.rename_path(victim, &kept.path)
                {
                    tracing::warn!("cleanup: library update for {}: {e}", victim.display());
                }
                if let Err(e) = lib.forget_scan_path(victim) {
                    tracing::warn!("cleanup: scan cache for {}: {e}", victim.display());
                }
            }
            Err(e) => out.failed.push((victim.clone(), e)),
        }
    }
    out
}

/// The file at `path` has the size and modification time recorded in `copy`.
fn matches_scan(path: &Path, copy: &FileCopy) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|m| m.is_file() && m.len() == copy.size && mtime_ns(&m) == copy.mtime_ns)
}
