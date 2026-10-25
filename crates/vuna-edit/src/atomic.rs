//! Writing a new file safely: the bytes go to a temporary name in the same directory, are
//! flushed to disk, and only then appear under the final name. A crash leaves either nothing or
//! a stray temporary file, never a half written picture. A user's file is never replaced
//! ([`write_new_file_atomic`]); only the app's own small files are, with [`replace_file_atomic`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `dest`, which must not exist (`ErrorKind::AlreadyExists` otherwise, and
/// the existing file is left alone). The directory of `dest` must exist.
///
/// The name appears in one step: a hard link from the finished temporary file, which fails if
/// `dest` exists. On a file system without hard links (FAT, some network shares) the name is
/// first reserved with an exclusive create and the temporary file is renamed over that empty
/// reservation; there another process can see an empty file for an instant.
pub fn write_new_file_atomic(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = write_temp(dest, bytes)?;
    publish_new_file(&tmp, dest).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Writes `bytes` as the file `dest` (its folder made when missing), replacing it if it exists,
/// in one step: the bytes go to a
/// hidden temporary file in the same directory, are flushed, and are then renamed over `dest`,
/// so a reader (or a crash) sees the old file or the new one, never half of either. For the
/// app's own small files (a sidecar, an index); a user's picture or video is never replaced this
/// way (see [`write_new_file_atomic`]).
pub fn replace_file_atomic(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    // The folder of an app file may not be there yet (a first start).
    fs::create_dir_all(dir_of(dest))?;
    let tmp = write_temp(dest, bytes)?;
    rename_over(&tmp, dest).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    sync_dir(dir_of(dest));
    Ok(())
}

/// The folder `dest` is in (the current one for a bare name).
fn dir_of(dest: &Path) -> &Path {
    dest.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// `bytes` in a new temporary file next to `dest`, flushed to disk; nothing is left on an error.
fn write_temp(dest: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let name = dest
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
        .to_string_lossy();
    let (tmp, mut file) = create_temp_file(dir_of(dest), &name)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    match written {
        Ok(()) => Ok(tmp),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Renames `tmp` over `dest`. On Windows a file another program holds open for a moment (the
/// virus scanner, the search indexer, a sync client) makes the rename fail with "access
/// denied" (5) or "sharing violation" (32): it is tried again a few times before giving up.
fn rename_over(tmp: &Path, dest: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(tmp, dest) {
            Err(e) if cfg!(windows) && tries < 10 && is_transient(&e) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(50 * tries));
            }
            other => return other,
        }
    }
}

/// An error a moment later may not repeat: the file is held by another program (Windows).
fn is_transient(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5 | 32))
}

/// Gives the finished file `tmp` the name `dest`, which must not exist (`ErrorKind::AlreadyExists`
/// otherwise, and the existing file is left alone). On success `tmp` is gone. On any error `tmp`
/// is left for the caller to remove. Same hard link, then reservation and rename, as
/// [`write_new_file_atomic`].
pub fn publish_new_file(tmp: &Path, dest: &Path) -> io::Result<()> {
    match fs::hard_link(tmp, dest) {
        Ok(()) => {
            let _ = fs::remove_file(tmp);
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => reserve_and_rename(tmp, dest)?,
    }
    sync_dir(dir_of(dest));
    Ok(())
}

fn reserve_and_rename(tmp: &Path, dest: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).create_new(true).open(dest)?;
    rename_over(tmp, dest).inspect_err(|_| {
        let _ = fs::remove_file(dest);
    })
}

/// Creates a new, empty, hidden temporary file in `dir` (named after `name`, with an extension
/// that is not a media kind) and returns it opened for writing. The caller removes it.
pub fn create_temp_file(dir: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    for _ in 0..100 {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.vuna-tmp-{}-{n}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free temporary name",
    ))
}

/// Makes the new directory entry durable. Best effort, and a no-op where directories cannot be
/// opened for syncing (Windows).
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// The word an edited copy's name gets.
pub const EDITED: &str = "edited";
/// The word a resized copy's name gets.
pub const RESIZED: &str = "resized";

/// The name of the `n`th copy of a picture called `stem`, marked with `word`: `IMG_1234
/// edited.jpg`, then `IMG_1234 edited (2).jpg`, `(3)`, the pattern of the video editor's cuts. A
/// stem that already ends in ` word` or ` word (k)` (the picture is itself such a copy) is not
/// extended again.
pub fn copy_file_name(stem: &str, word: &str, extension: &str, n: u32) -> String {
    let base = strip_suffix(stem, word);
    if n <= 1 {
        format!("{base} {word}.{extension}")
    } else {
        format!("{base} {word} ({n}).{extension}")
    }
}

/// [`copy_file_name`] for an edited copy.
pub fn edited_file_name(stem: &str, extension: &str, n: u32) -> String {
    copy_file_name(stem, EDITED, extension, n)
}

fn strip_suffix<'a>(stem: &'a str, word: &str) -> &'a str {
    let plain = format!(" {word}");
    if let Some(s) = stem.strip_suffix(plain.as_str()) {
        return s;
    }
    let open = format!(" {word} (");
    if let Some(rest) = stem.strip_suffix(')')
        && let Some((s, n)) = rest.rsplit_once(open.as_str())
        && !n.is_empty()
        && n.bytes().all(|c| c.is_ascii_digit())
    {
        return s;
    }
    stem
}

/// Writes `bytes` into `dir` under the first free copy name for `stem` and `word` (see
/// [`copy_file_name`]) and returns the path. Existing files, including ones that appear while
/// this runs, are never touched.
pub fn write_copy(
    dir: &Path,
    stem: &str,
    word: &str,
    extension: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    for n in 1..=9999 {
        let dest = dir.join(copy_file_name(stem, word, extension, n));
        match write_new_file_atomic(&dest, bytes) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free copy name",
    ))
}

/// [`write_copy`] for an edited copy.
pub fn write_edited_copy(
    dir: &Path,
    stem: &str,
    extension: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    write_copy(dir, stem, EDITED, extension, bytes)
}

/// Gives the finished temporary file `tmp` the first free copy name for `stem` and `word` in
/// `dir`. On an error other than a taken name `tmp` is left for the caller.
pub fn publish_copy(
    tmp: &Path,
    dir: &Path,
    stem: &str,
    word: &str,
    extension: &str,
) -> io::Result<PathBuf> {
    for n in 1..=9999 {
        let dest = dir.join(copy_file_name(stem, word, extension, n));
        match publish_new_file(tmp, &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no free copy name",
    ))
}

#[cfg(test)]
mod tests {

    #[test]
    fn an_app_file_is_replaced_whole_in_a_folder_made_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a").join("b").join("settings.json");
        replace_file_atomic(&file, b"{\"one\": 1}").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"{\"one\": 1}");
        replace_file_atomic(&file, b"{}").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"{}");
        assert_eq!(
            names(file.parent().unwrap()),
            ["settings.json"],
            "no temporary file left"
        );
    }

    #[test]
    fn a_replace_that_fails_leaves_the_old_file_and_no_temporary_one() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the file should be: the rename over it fails.
        let dest = dir.path().join("index.json");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("inside"), b"kept").unwrap();
        assert!(replace_file_atomic(&dest, b"new").is_err());
        assert_eq!(fs::read(dest.join("inside")).unwrap(), b"kept");
        assert_eq!(names(dir.path()), ["index.json"]);
    }

    #[test]
    fn replaces_at_the_same_time_end_with_one_of_them_whole() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("edits.json");
        let (a, b) = (vec![b'a'; 64 * 1024], vec![b'b'; 32 * 1024]);
        std::thread::scope(|s| {
            for bytes in [&a, &b] {
                let dest = &dest;
                s.spawn(move || {
                    for _ in 0..20 {
                        replace_file_atomic(dest, bytes).unwrap();
                    }
                });
            }
        });
        let got = fs::read(&dest).unwrap();
        assert!(
            got == a || got == b,
            "one of the two, never a mix ({} bytes)",
            got.len()
        );
        assert_eq!(names(dir.path()), ["edits.json"]);
    }

    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn writes_a_new_file_and_leaves_no_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.jpg");
        write_new_file_atomic(&dest, b"hello").unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"hello");
        assert_eq!(names(dir.path()), ["a.jpg"]);
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.jpg");
        fs::write(&dest, b"original").unwrap();
        let err = write_new_file_atomic(&dest, b"new").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert_eq!(
            names(dir.path()),
            ["a.jpg"],
            "temporary file must be cleaned up"
        );
    }

    #[test]
    fn missing_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(write_new_file_atomic(&dir.path().join("nope").join("a.jpg"), b"x").is_err());
    }

    #[test]
    fn the_reservation_fallback_works_too() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("b.png");
        let (tmp, mut f) = create_temp_file(dir.path(), "b.png").unwrap();
        f.write_all(b"data").unwrap();
        drop(f);
        reserve_and_rename(&tmp, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"data");
        // The name is taken now: a second reservation fails and removes nothing.
        let (tmp2, mut f) = create_temp_file(dir.path(), "b.png").unwrap();
        f.write_all(b"other").unwrap();
        drop(f);
        assert!(reserve_and_rename(&tmp2, &dest).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"data");
    }

    #[test]
    fn publish_moves_a_temporary_file_to_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let (tmp, mut f) = create_temp_file(dir.path(), "v.mp4").unwrap();
        f.write_all(b"video").unwrap();
        drop(f);
        let dest = dir.path().join("v cut.mp4");
        publish_new_file(&tmp, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"video");
        assert_eq!(names(dir.path()), ["v cut.mp4"]);
    }

    #[test]
    fn publish_refuses_an_existing_name_and_keeps_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("v cut.mp4");
        fs::write(&dest, b"original").unwrap();
        let (tmp, mut f) = create_temp_file(dir.path(), "v.mp4").unwrap();
        f.write_all(b"video").unwrap();
        drop(f);
        let err = publish_new_file(&tmp, &dest).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert_eq!(fs::read(&tmp).unwrap(), b"video");
    }

    #[test]
    fn temporary_names_are_hidden_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        let (a, _fa) = create_temp_file(dir.path(), "x.mp4").unwrap();
        let (b, _fb) = create_temp_file(dir.path(), "x.mp4").unwrap();
        assert_ne!(a, b);
        assert!(a.file_name().unwrap().to_string_lossy().starts_with('.'));
        assert!(a.exists() && b.exists());
    }

    #[test]
    fn edited_names() {
        assert_eq!(
            edited_file_name("IMG_1234", "jpg", 1),
            "IMG_1234 edited.jpg"
        );
        assert_eq!(
            edited_file_name("IMG_1234", "jpg", 2),
            "IMG_1234 edited (2).jpg"
        );
        assert_eq!(
            edited_file_name("IMG_1234 edited", "jpg", 1),
            "IMG_1234 edited.jpg"
        );
        assert_eq!(
            edited_file_name("IMG_1234 edited (3)", "png", 1),
            "IMG_1234 edited.png"
        );
        assert_eq!(
            edited_file_name("a edited x", "jpg", 1),
            "a edited x edited.jpg"
        );
        assert_eq!(
            edited_file_name("a edited ()", "jpg", 1),
            "a edited () edited.jpg"
        );
        assert_eq!(edited_file_name("写真", "webp", 1), "写真 edited.webp");
        assert_eq!(
            copy_file_name("trip", RESIZED, "jpg", 3),
            "trip resized (3).jpg"
        );
        // A resized copy of an edited copy keeps both words.
        assert_eq!(
            copy_file_name("trip edited", RESIZED, "jpg", 1),
            "trip edited resized.jpg"
        );
    }

    #[test]
    fn a_finished_file_takes_the_first_free_copy_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("p resized.png"), b"old").unwrap();
        let (tmp, mut f) = create_temp_file(dir.path(), "p.png").unwrap();
        f.write_all(b"new").unwrap();
        drop(f);
        let dest = publish_copy(&tmp, dir.path(), "p", RESIZED, "png").unwrap();
        assert_eq!(dest.file_name().unwrap(), "p resized (2).png");
        assert_eq!(fs::read(dir.path().join("p resized.png")).unwrap(), b"old");
        assert!(!tmp.exists());
    }

    #[test]
    fn free_names_are_found_in_order() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("IMG_1.jpg"), b"orig").unwrap();
        let a = write_edited_copy(dir.path(), "IMG_1", "jpg", b"1").unwrap();
        let b = write_edited_copy(dir.path(), "IMG_1", "jpg", b"2").unwrap();
        let c = write_edited_copy(dir.path(), "IMG_1 edited", "jpg", b"3").unwrap();
        assert_eq!(a.file_name().unwrap(), "IMG_1 edited.jpg");
        assert_eq!(b.file_name().unwrap(), "IMG_1 edited (2).jpg");
        assert_eq!(c.file_name().unwrap(), "IMG_1 edited (3).jpg");
        assert_eq!(fs::read(dir.path().join("IMG_1.jpg")).unwrap(), b"orig");
        assert_eq!(fs::read(&a).unwrap(), b"1");
        assert_eq!(names(dir.path()).len(), 4);
    }
}
