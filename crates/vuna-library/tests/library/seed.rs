//! A helper for looking at the app by eye, not a test: it fills a library file with history for
//! the synthetic videos of `testdata/`, so a screenshot session starts with recent cards.
//!
//! ```text
//! VUNA_SEED_DB=<fake home>/.local/share/vuna/library.sqlite3 \
//! VUNA_SEED_LIST=<text file, one video path per line, oldest first> \
//!   cargo test -p vuna-library --release --test library seed_history -- --ignored
//! ```
//!
//! Every listed file is opened once (so it is in the history, the last line the newest), and
//! every other one gets a resume position so its card shows a progress bar. A line with `!` in
//! front is a video watched to the end (the "next episode" row follows from it).

use crate::common::*;

#[test]
#[ignore = "fills the library file named by VUNA_SEED_DB; run by hand"]
fn seed_history() {
    let (Ok(db), Ok(list)) = (
        std::env::var("VUNA_SEED_DB"),
        std::env::var("VUNA_SEED_LIST"),
    ) else {
        panic!("set VUNA_SEED_DB and VUNA_SEED_LIST");
    };
    let db = PathBuf::from(db);
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let lib = Library::open(&db).unwrap();
    let lines = std::fs::read_to_string(list).unwrap();
    for (n, line) in lines.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let (finished, path) = match line.strip_prefix('!') {
            Some(rest) => (true, PathBuf::from(rest.trim())),
            None => (false, PathBuf::from(line.trim())),
        };
        let id = vuna_library::fingerprint(&path).unwrap();
        let title = path.file_stem().unwrap().to_string_lossy().into_owned();
        lib.record_open(&id, &path, &title, Some(60.0)).unwrap();
        if finished {
            lib.save_position(&id, 59.0, Some(60.0), true).unwrap();
        } else if n % 2 == 0 {
            lib.save_position(&id, 12.0 + n as f64, Some(60.0), true)
                .unwrap();
        }
    }
}
