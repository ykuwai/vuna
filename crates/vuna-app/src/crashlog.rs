//! `crash.log`: a panic anywhere (any thread) is appended to a file in the profile's data
//! folder with its message, place, thread and backtrace, so a crash that leaves no system
//! report can still be looked into. The normal panic output (and abort/unwind behaviour) is
//! kept: the earlier hook runs after the line is written.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The file panics are appended to.
pub fn log_path() -> Option<PathBuf> {
    Some(vuna_library::profile::profile()?.data.join("crash.log"))
}

/// Past this size the file starts over, so it cannot grow without end.
const MAX_BYTES: u64 = 512 * 1024;

/// One entry of the log.
fn entry(info: &std::panic::PanicHookInfo<'_>, thread: &str, backtrace: &str) -> String {
    let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_owned()
    };
    let place = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "(unknown place)".to_owned());
    format!(
        "=== {} vuna {} panic in thread '{thread}' at {place}\n{message}\n{backtrace}\n\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        env!("CARGO_PKG_VERSION"),
    )
}

fn append(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::remove_file(path);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(text.as_bytes())
}

/// Installs the hook. Failing to write the log is ignored.
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(path) = log_path() {
            let thread = std::thread::current();
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();
            let _ = append(&path, &entry(info, thread.name().unwrap_or("?"), &backtrace));
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_appended_with_message_place_and_backtrace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data").join("crash.log");
        let captured = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let sink = captured.clone();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            *sink.lock().unwrap() = entry(info, "t", "BT");
        }));
        let _ = std::panic::catch_unwind(|| panic!("boom {}", 7));
        std::panic::set_hook(previous);
        let text = captured.lock().unwrap().clone();
        append(&path, &text).unwrap();
        append(&path, &text).unwrap();
        let log = std::fs::read_to_string(&path).unwrap();
        assert_eq!(log.matches("boom 7").count(), 2);
        assert!(log.contains("crashlog.rs"));
        assert!(log.contains("thread 't'"));
    }
}
