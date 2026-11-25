//! The macOS App Sandbox (the Mac App Store's vuna.app, `cargo xtask dist --app-store`).
//!
//! Inside it vuna may read and write only its own container, the Movies, Music, Pictures and
//! Downloads folders, and what the user picked, opened or dropped; it may run only the programs
//! inside vuna.app. `$HOME` is the container (`~/Library/Containers/<id>/Data`), whose Movies,
//! Music, Pictures, Downloads and Desktop are links to the real folders of the same name.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The variable the system sets in a sandboxed process.
const CONTAINER_ID: &str = "APP_SANDBOX_CONTAINER_ID";

/// The folders the container links to the user's own, by their name in the home folder.
const LINKED: [&str; 6] = [
    "Movies",
    "Music",
    "Pictures",
    "Downloads",
    "Desktop",
    "Documents",
];

/// Whether vuna runs in the App Sandbox.
pub fn sandboxed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(CONTAINER_ID).is_some_and(|v| !v.is_empty()))
}

/// The user's real home folder: the container's owner when sandboxed (`$HOME` is then the
/// container), else `$HOME`.
pub fn real_home() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
    if sandboxed() {
        return Some(container_owner(&home).unwrap_or(home));
    }
    Some(home)
}

/// `path` with the container's link to one of the user's folders replaced by the folder itself
/// (`…/Containers/<id>/Data/Movies/a.mp4` is `~/Movies/a.mp4`), so a folder has one path
/// whichever way it was reached. Anything else is returned as it is.
pub fn real_path(path: &Path) -> PathBuf {
    if !sandboxed() {
        return path.to_path_buf();
    }
    match std::env::var_os("HOME") {
        Some(home) => unlink(path, Path::new(&home)),
        None => path.to_path_buf(),
    }
}

/// [`real_path`] with the container's home folder given.
fn unlink(path: &Path, container: &Path) -> PathBuf {
    let Some(owner) = container_owner(container) else {
        return path.to_path_buf();
    };
    let Ok(rest) = path.strip_prefix(container) else {
        return path.to_path_buf();
    };
    match rest.components().next() {
        Some(first) if LINKED.iter().any(|l| first.as_os_str() == *l) => owner.join(rest),
        _ => path.to_path_buf(),
    }
}

/// `/Users/me` for the container `/Users/me/Library/Containers/<id>/Data`.
fn container_owner(container: &Path) -> Option<PathBuf> {
    let mut parts = container.ancestors();
    let data = parts.next()?;
    if data.file_name()? != "Data" {
        return None;
    }
    let _id = parts.next()?;
    let containers = parts.next()?;
    let library = parts.next()?;
    if containers.file_name()? != "Containers" || library.file_name()? != "Library" {
        return None;
    }
    parts.next().map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: &str = "/Users/me/Library/Containers/dev.vuna.player/Data";

    #[test]
    fn the_container_belongs_to_the_home_folder_it_sits_in() {
        assert_eq!(
            container_owner(Path::new(C)),
            Some(PathBuf::from("/Users/me"))
        );
        assert_eq!(container_owner(Path::new("/Users/me")), None);
        assert_eq!(container_owner(Path::new("/Users/me/Data")), None);
    }

    #[test]
    fn a_linked_folder_is_named_by_its_real_path() {
        let c = Path::new(C);
        assert_eq!(
            unlink(&c.join("Movies/trip/a.mp4"), c),
            PathBuf::from("/Users/me/Movies/trip/a.mp4")
        );
        assert_eq!(
            unlink(&c.join("Downloads"), c),
            PathBuf::from("/Users/me/Downloads")
        );
        // The container's own files stay where they are.
        let own = c.join("Library/Application Support/vuna");
        assert_eq!(unlink(&own, c), own);
        assert_eq!(
            unlink(Path::new("/Volumes/SD/a.mp4"), c),
            PathBuf::from("/Volumes/SD/a.mp4")
        );
    }
}
