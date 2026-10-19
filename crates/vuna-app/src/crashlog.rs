//! `crash.log`: a panic anywhere (any thread) is appended to a file in the profile's data
//! folder with its message, place, thread and backtrace, so a crash that leaves no system
//! report can still be looked into. The normal panic output (and abort/unwind behaviour) is
//! kept: the earlier hook runs first, then the entry is written.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The file panics are appended to.
pub fn log_path() -> Option<PathBuf> {
    Some(vuna_library::profile::profile()?.data.join("crash.log"))
}

/// Past this size the file is moved to `crash.log.1` (replacing the one before) and a new one
/// starts, so it cannot grow without end and the last entries are not lost.
const MAX_BYTES: u64 = 512 * 1024;

/// One append at a time: two threads panicking together would mix their lines.
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    /// How many [`caught`] calls this thread is inside: a panic there is expected (a decoder on a
    /// damaged file) and is logged in one short entry, without the backtrace.
    static CAUGHT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `std::panic::catch_unwind` for a panic that is expected and dealt with (a decoder giving up
/// on a damaged file): the crash log notes it briefly instead of as a crash.
pub fn caught<R>(f: impl FnOnce() -> R + std::panic::UnwindSafe) -> std::thread::Result<R> {
    CAUGHT.with(|c| c.set(c.get() + 1));
    let out = std::panic::catch_unwind(f);
    CAUGHT.with(|c| c.set(c.get().saturating_sub(1)));
    out
}

/// The message of a panic's payload.
fn message_of(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_owned()
    }
}

/// One entry of the log. The time is UTC: the local time zone is not looked up in a panic.
fn entry(message: &str, place: &str, thread: &str, backtrace: &str) -> String {
    format!(
        "=== {} UTC vuna {} panic in thread '{thread}' at {place}\n{message}\n{backtrace}\n\n",
        chrono::Utc::now().format("%Y-%m-%d %H:%M:%S"),
        env!("CARGO_PKG_VERSION"),
    )
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    let _one = WRITING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let mut older = path.as_os_str().to_owned();
        older.push(".1");
        let _ = std::fs::rename(path, PathBuf::from(older));
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

/// Installs the hook. Failing to write the log is ignored.
///
/// The earlier hook (the usual message on stderr) runs first: a panic while the entry is made
/// (a panic inside a panic hook ends the process at once) can no longer lose the message.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let Some(path) = log_path() else {
            return;
        };
        let message = message_of(info.payload());
        let place = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "(unknown place)".to_owned());
        let expected = CAUGHT.try_with(|c| c.get() > 0).unwrap_or(false);
        let backtrace = if expected {
            "(caught and dealt with)".to_owned()
        } else {
            std::backtrace::Backtrace::force_capture().to_string()
        };
        let thread = std::thread::current();
        let _ = append(
            &path,
            &entry(&message, &place, thread.name().unwrap_or("?"), &backtrace),
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No panic hook is swapped here (other tests run at the same time).
    #[test]
    fn a_panic_is_appended_with_message_place_and_backtrace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("crash.log");
        let boxed: Box<dyn std::any::Any + Send> = Box::new(format!("boom {}", 7));
        let text = entry(&message_of(&*boxed), "src/crashlog.rs:1:1", "t", "BT");
        append(&path, &text).unwrap();
        append(&path, &text).unwrap();
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.matches("boom 7").count(), 2);
        assert!(log.contains("crashlog.rs"));
        assert!(log.contains("thread 't'"));
        assert_eq!(message_of(&"plain"), "plain");
    }

    #[test]
    fn a_full_log_moves_aside_instead_of_being_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash.log");
        std::fs::write(&path, vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        append(&path, "new entry").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new entry");
        let older = dir.path().join("crash.log.1");
        assert_eq!(std::fs::metadata(older).unwrap().len(), MAX_BYTES + 1);
    }

    #[test]
    fn caught_counts_only_while_inside() {
        let out = caught(|| CAUGHT.with(std::cell::Cell::get));
        assert_eq!(out.unwrap(), 1);
        assert_eq!(CAUGHT.with(std::cell::Cell::get), 0);
    }
}
