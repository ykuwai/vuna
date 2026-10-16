//! The hidden temporary files an export writes next to the user's video, noted in a small file
//! of the app's own so that the ones left by a crash or a kill can be removed later.
//!
//! The user's folders are never searched for leftovers. Only paths written into the ledger by an
//! export are looked at, and a path is removed only when all of this holds: the process that
//! wrote it has ended, its name is still that of a temporary file of that process
//! (`.NAME.vuna-tmp-PID-N`), and it is a plain file (not a folder, not a link). Anything else
//! is only taken off the list.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// At most this many entries are kept (the oldest go first). Entries stay while their process
/// runs or their folder cannot be reached (a drive that is not plugged in).
const MAX_ENTRIES: usize = 256;

/// The temporary files of exports, in memory and (with a file) on disk.
#[derive(Clone, Debug, Default)]
pub struct TempLedger(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    /// The ledger on disk, `None` for one that only lives in memory.
    file: Option<PathBuf>,
    /// The files of this ledger that exist now, as far as it knows.
    live: Mutex<Vec<PathBuf>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Book {
    files: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    pid: u32,
    /// Tells this run of the process from an earlier one that had the same id.
    run: u64,
    path: String,
}

/// What the start-up sweep does with one entry.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// The process still runs, or the file cannot be looked at now.
    Keep,
    /// Taken off the list, the file is left alone.
    Forget,
    /// The file is a leftover: removed, then taken off the list.
    Remove,
}

impl TempLedger {
    /// A ledger written to `file` (created when needed).
    pub fn new(file: PathBuf) -> TempLedger {
        TempLedger(Arc::new(Inner {
            file: Some(file),
            live: Mutex::default(),
        }))
    }

    /// Notes a temporary file that was just made: on disk first, then in memory, so a file
    /// [`TempLedger::live`] lists is already on the ledger.
    pub(crate) fn record(&self, path: &Path) {
        if let Some(file) = &self.0.file {
            match path.to_str() {
                Some(text) => {
                    let (pid, run) = me();
                    update(file, |book| {
                        book.files.push(Entry {
                            pid,
                            run,
                            path: text.to_string(),
                        });
                    });
                }
                // Not UTF-8: it cannot be written down, so a crash would leave it behind.
                None => tracing::debug!("temporary file not noted: {}", path.display()),
            }
        }
        lock(&self.0.live).push(path.to_path_buf());
    }

    /// Takes a file off the list once it is gone (removed, or published under its new name).
    pub(crate) fn forget(&self, path: &Path) {
        lock(&self.0.live).retain(|p| p != path);
        let Some(file) = &self.0.file else { return };
        let Some(text) = path.to_str() else { return };
        let (pid, run) = me();
        update(file, |book| {
            book.files
                .retain(|e| !(e.pid == pid && e.run == run && e.path == text));
        });
    }

    /// The files this ledger made that are still there.
    pub fn live(&self) -> Vec<PathBuf> {
        lock(&self.0.live).clone()
    }

    /// Removes the files of this ledger that are still there (an export that did not clean up
    /// after itself in time). A file that cannot be removed (still open on Windows) stays on the
    /// list for the next start.
    pub fn remove_live(&self) {
        for path in self.live() {
            match fs::remove_file(&path) {
                Ok(()) => self.forget(&path),
                Err(e) if e.kind() == io::ErrorKind::NotFound => self.forget(&path),
                Err(e) => tracing::warn!("temporary file {} not removed: {e}", path.display()),
            }
        }
    }
}

/// Removes the leftovers listed in the ledger `file` whose process has ended. `allowed` says
/// which paths may be looked at now (the others wait for a later sweep). Returns what was
/// removed.
pub fn sweep(file: &Path, allowed: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    sweep_with(file, me(), allowed, pid_alive)
}

fn sweep_with(
    file: &Path,
    me: (u32, u64),
    allowed: impl Fn(&Path) -> bool,
    alive: impl Fn(u32) -> bool,
) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    update(file, |book| {
        book.files.retain(|e| {
            let path = Path::new(&e.path);
            match judge(e, me, &allowed, &alive) {
                Verdict::Keep => true,
                Verdict::Forget => false,
                Verdict::Remove => match fs::remove_file(path) {
                    Ok(()) => {
                        tracing::info!("removed a leftover export file: {}", path.display());
                        removed.push(path.to_path_buf());
                        false
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => false,
                    Err(err) => {
                        tracing::warn!("leftover {} not removed: {err}", path.display());
                        true
                    }
                },
            }
        });
    });
    removed
}

fn judge(
    e: &Entry,
    me: (u32, u64),
    allowed: &impl Fn(&Path) -> bool,
    alive: &impl Fn(u32) -> bool,
) -> Verdict {
    let path = Path::new(&e.path);
    if !path.is_absolute() || !is_temp_name_of(path, e.pid) {
        return Verdict::Forget;
    }
    if e.pid == me.0 && e.run == me.1 {
        // An export of this very process.
        return Verdict::Keep;
    }
    // The same id with another run is an earlier process whose id came round again.
    if e.pid != me.0 && alive(e.pid) {
        return Verdict::Keep;
    }
    if !allowed(path) {
        return Verdict::Keep;
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => Verdict::Remove,
        Ok(_) => Verdict::Forget,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // Gone with its folder too: the drive may only be unplugged for now.
            if path.parent().is_some_and(Path::exists) {
                Verdict::Forget
            } else {
                Verdict::Keep
            }
        }
        Err(_) => Verdict::Keep,
    }
}

/// Whether the name of `path` is that of a temporary file made by process `pid`.
fn is_temp_name_of(path: &Path, pid: u32) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(temp_name)
        .is_some_and(|(_, p)| p == pid)
}

/// `(NAME, PID)` of the name of a temporary file, `.NAME.vuna-tmp-PID-N` (see
/// `vuna_edit::create_temp_file`).
pub(crate) fn temp_name(name: &str) -> Option<(&str, u32)> {
    let (head, tail) = name.rsplit_once(".vuna-tmp-")?;
    let base = head.strip_prefix('.').filter(|b| !b.is_empty())?;
    let (pid, n) = tail.split_once('-')?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((base, pid.parse().ok()?))
}

/// This process: its id and a number for this run of it.
fn me() -> (u32, u64) {
    static RUN: OnceLock<u64> = OnceLock::new();
    let run = *RUN.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        nanos.max(1)
    });
    (std::process::id(), run)
}

/// Locks `m`, taking the data of a poisoned mutex as it is: nothing here is left half-updated.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads the ledger, changes it and writes it back, one thread of this process at a time. An
/// unreadable ledger counts as empty. Writes go through a new file and a rename.
fn update(file: &Path, change: impl FnOnce(&mut Book)) {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = lock(&TURN);
    let before: Book = fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let mut book = before.clone();
    change(&mut book);
    if book.files.len() > MAX_ENTRIES {
        let extra = book.files.len() - MAX_ENTRIES;
        book.files.drain(..extra);
    }
    if book == before {
        return;
    }
    if let Err(e) = write(file, &book) {
        tracing::warn!("export ledger {} not written: {e}", file.display());
    }
}

fn write(file: &Path, book: &Book) -> io::Result<()> {
    if book.files.is_empty() {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(book).map_err(io::Error::other)?;
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".new-{}", std::process::id()));
    let new = PathBuf::from(name);
    fs::write(&new, text)?;
    fs::rename(&new, file).inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

/// Whether process `pid` runs. When in doubt, yes: nothing of a running process is removed.
#[cfg(unix)]
pub(crate) fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    if pid <= 0 {
        return true;
    }
    // SAFETY: signal 0 only checks that the process exists and may be signalled.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(windows)]
pub(crate) fn pid_alive(pid: u32) -> bool {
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
pub(crate) fn pid_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: (u32, u64) = (4242, 7);
    const DEAD: u32 = 999_001;

    fn temp(dir: &Path, pid: u32, n: u32) -> PathBuf {
        dir.join(format!(".clip edit.mp4.vuna-tmp-{pid}-{n}"))
    }

    fn book_of(file: &Path) -> Book {
        fs::read_to_string(file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn put(file: &Path, entries: &[(u32, u64, &Path)]) {
        let book = Book {
            files: entries
                .iter()
                .map(|(pid, run, p)| Entry {
                    pid: *pid,
                    run: *run,
                    path: p.to_str().unwrap().to_string(),
                })
                .collect(),
        };
        write(file, &book).unwrap();
    }

    fn sweep_test(file: &Path) -> Vec<PathBuf> {
        sweep_with(file, ME, |_| true, |pid| pid == 1)
    }

    #[test]
    fn names_of_temporary_files() {
        let d = Path::new("/videos");
        assert!(is_temp_name_of(&temp(d, 12, 0), 12));
        assert!(is_temp_name_of(
            &d.join(".clip edit.mp4.part3.vuna-tmp-12-40"),
            12
        ));
        assert!(!is_temp_name_of(&temp(d, 12, 0), 13));
        assert!(!is_temp_name_of(&d.join("clip.mp4"), 12));
        assert!(!is_temp_name_of(&d.join("clip edit.mp4.vuna-tmp-12-0"), 12));
        assert!(!is_temp_name_of(&d.join(".vuna-tmp-12-0"), 12));
        assert!(!is_temp_name_of(&d.join(".a.vuna-tmp-12-"), 12));
        assert!(!is_temp_name_of(&d.join(".a.vuna-tmp-12-1x"), 12));
        assert!(!is_temp_name_of(&d.join(".a.vuna-tmp-12"), 12));
    }

    #[test]
    fn a_dead_process_leftover_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state").join("ledger.json");
        let left = temp(dir.path(), DEAD, 3);
        fs::write(&left, b"half a video").unwrap();
        put(&file, &[(DEAD, 1, &left)]);
        assert_eq!(sweep_test(&file), std::slice::from_ref(&left));
        assert!(!left.exists());
        // Nothing is left to note: the ledger goes.
        assert!(!file.exists());
    }

    #[test]
    fn only_listed_leftovers_are_touched() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let listed = temp(dir.path(), DEAD, 1);
        let unlisted = temp(dir.path(), DEAD, 2);
        fs::write(&listed, b"x").unwrap();
        fs::write(&unlisted, b"x").unwrap();
        put(&file, &[(DEAD, 1, &listed)]);
        sweep_test(&file);
        assert!(!listed.exists());
        assert!(unlisted.exists());
    }

    #[test]
    fn an_ordinary_file_is_never_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let video = dir.path().join("clip.mp4");
        let wrong_pid = temp(dir.path(), DEAD + 1, 0);
        fs::write(&video, b"the user's video").unwrap();
        fs::write(&wrong_pid, b"x").unwrap();
        put(&file, &[(DEAD, 1, &video), (DEAD, 1, &wrong_pid)]);
        assert!(sweep_test(&file).is_empty());
        assert!(video.exists());
        assert!(wrong_pid.exists());
        assert!(book_of(&file).files.is_empty());
    }

    #[test]
    fn relative_paths_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let rel = PathBuf::from(format!(".clip.mp4.vuna-tmp-{DEAD}-0"));
        put(&file, &[(DEAD, 1, &rel)]);
        assert!(sweep_test(&file).is_empty());
        assert!(book_of(&file).files.is_empty());
    }

    #[test]
    fn folders_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let folder = temp(dir.path(), DEAD, 0);
        fs::create_dir(&folder).unwrap();
        put(&file, &[(DEAD, 1, &folder)]);
        assert!(sweep_test(&file).is_empty());
        assert!(folder.is_dir());
        assert!(book_of(&file).files.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let video = dir.path().join("clip.mp4");
        fs::write(&video, b"the user's video").unwrap();
        let link = temp(dir.path(), DEAD, 0);
        std::os::unix::fs::symlink(&video, &link).unwrap();
        put(&file, &[(DEAD, 1, &link)]);
        assert!(sweep_test(&file).is_empty());
        assert!(video.exists());
        assert!(fs::symlink_metadata(&link).is_ok());
    }

    #[test]
    fn running_processes_keep_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let other = temp(dir.path(), 1, 0);
        let mine = temp(dir.path(), ME.0, 0);
        let earlier = temp(dir.path(), ME.0, 1);
        for p in [&other, &mine, &earlier] {
            fs::write(p, b"x").unwrap();
        }
        // Process 1 runs; this process wrote `mine`; an earlier run with the same id wrote
        // `earlier`.
        put(
            &file,
            &[(1, 5, &other), (ME.0, ME.1, &mine), (ME.0, 3, &earlier)],
        );
        assert_eq!(sweep_test(&file), std::slice::from_ref(&earlier));
        assert!(other.exists());
        assert!(mine.exists());
        assert_eq!(book_of(&file).files.len(), 2);
    }

    #[test]
    fn unreachable_folders_wait() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let unplugged = temp(&dir.path().join("drive-not-here"), DEAD, 0);
        let gone = temp(dir.path(), DEAD, 1);
        let not_now = temp(dir.path(), DEAD, 2);
        fs::write(&not_now, b"x").unwrap();
        put(
            &file,
            &[(DEAD, 1, &unplugged), (DEAD, 1, &gone), (DEAD, 1, &not_now)],
        );
        let removed = sweep_with(&file, ME, |p| p != not_now, |_| false);
        assert!(removed.is_empty());
        assert!(not_now.exists());
        let left: Vec<String> = book_of(&file).files.into_iter().map(|e| e.path).collect();
        assert_eq!(
            left,
            [
                unplugged.to_str().unwrap().to_string(),
                not_now.to_str().unwrap().to_string()
            ]
        );
        // Allowed later: removed then.
        assert_eq!(
            sweep_with(&file, ME, |_| true, |_| false),
            std::slice::from_ref(&not_now)
        );
    }

    #[test]
    fn a_ledger_records_and_forgets() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let ledger = TempLedger::new(file.clone());
        let a = temp(dir.path(), std::process::id(), 1);
        let b = temp(dir.path(), std::process::id(), 2);
        fs::write(&a, b"x").unwrap();
        fs::write(&b, b"x").unwrap();
        ledger.record(&a);
        ledger.record(&b);
        assert_eq!(book_of(&file).files.len(), 2);
        assert_eq!(ledger.live(), [a.clone(), b.clone()]);
        // The sweep of a running process leaves both.
        assert!(sweep(&file, |_| true).is_empty());
        ledger.forget(&a);
        assert_eq!(book_of(&file).files.len(), 1);
        ledger.remove_live();
        assert!(!b.exists());
        assert!(a.exists());
        assert!(ledger.live().is_empty());
        assert!(!file.exists());
    }

    #[test]
    fn a_broken_ledger_counts_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        fs::write(&file, b"{ not json").unwrap();
        assert!(sweep_test(&file).is_empty());
        let ledger = TempLedger::new(file.clone());
        let a = temp(dir.path(), std::process::id(), 1);
        ledger.record(&a);
        assert_eq!(book_of(&file).files.len(), 1);
    }

    #[test]
    fn the_list_has_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ledger.json");
        let ledger = TempLedger::new(file.clone());
        for n in 0..(MAX_ENTRIES as u32 + 10) {
            ledger.record(&temp(dir.path(), std::process::id(), n));
        }
        let book = book_of(&file);
        assert_eq!(book.files.len(), MAX_ENTRIES);
        assert!(book.files[0].path.ends_with("-10"));
    }

    #[test]
    fn this_process_is_alive_and_a_made_up_one_is_not() {
        assert!(pid_alive(std::process::id()));
        #[cfg(unix)]
        {
            // A child that has ended and been waited for is gone.
            let mut child = std::process::Command::new("true").spawn().unwrap();
            let pid = child.id();
            child.wait().unwrap();
            assert!(!pid_alive(pid));
        }
    }
}
