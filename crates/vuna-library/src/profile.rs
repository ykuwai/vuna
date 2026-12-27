//! Where vuna keeps its settings, library and caches.
//!
//! Normally the folders the OS names for it. With `VUNA_PROFILE_DIR` set, all three live under
//! that folder instead (`config/`, `data/`, `cache/`), so a test run never touches the real
//! settings and library. Pair it with `VUNA_INSTANCE_PORT` and `VUNA_MCP_PORT` to also keep
//! clear of a vuna that is already running.

use std::path::{Path, PathBuf};

/// The three folders of one profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
}

/// The folders to use now, or `None` when the OS names no home directory.
pub fn profile() -> Option<Profile> {
    if let Some(base) = std::env::var_os("VUNA_PROFILE_DIR").filter(|v| !v.is_empty()) {
        return Some(under(PathBuf::from(base)));
    }
    let dirs = directories::ProjectDirs::from("", "", "vuna")?;
    Some(Profile {
        config: dirs.config_dir().to_path_buf(),
        data: dirs.data_dir().to_path_buf(),
        cache: if cfg!(windows) {
            beside_the_program(dirs.cache_dir())?
        } else {
            dirs.cache_dir().to_path_buf()
        },
    })
}

/// Windows: the cache's own folder, `vuna-cache` in the local AppData. The folder named for it is
/// `vuna\cache`, and `vuna` there is where the installer puts the program: a cache left in it by a
/// vuna that was never installed made the installer say that vuna is installed already, and
/// installing again deleted the cache.
fn beside_the_program(named: &Path) -> Option<PathBuf> {
    Some(named.parent()?.with_file_name("vuna-cache"))
}

/// Windows: moves the cache of vuna 0.1.2 and before to where it is now. Call once at the start,
/// before anything uses the cache. Whatever fails only leaves pictures to be made again.
pub fn move_old_cache() {
    if !cfg!(windows) || std::env::var_os("VUNA_PROFILE_DIR").is_some_and(|v| !v.is_empty()) {
        return;
    }
    if let Some(dirs) = directories::ProjectDirs::from("", "", "vuna")
        && let Some(new) = beside_the_program(dirs.cache_dir())
    {
        move_cache(dirs.cache_dir(), &new);
    }
}

/// Moves the folder `old` to `new` unless there is one already, and then removes the folder `old`
/// was in if nothing else is in it (an installed vuna is).
fn move_cache(old: &Path, new: &Path) {
    if !old.is_dir() || new.exists() {
        return;
    }
    if let Err(e) = std::fs::rename(old, new) {
        tracing::warn!("the cache stays in {}: {e}", old.display());
        return;
    }
    if let Some(parent) = old.parent() {
        // Only ever removes an empty folder.
        let _ = std::fs::remove_dir(parent);
    }
}

fn under(base: PathBuf) -> Profile {
    Profile {
        config: base.join("config"),
        data: base.join("data"),
        cache: base.join("cache"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_dir_holds_the_three_folders() {
        let p = under(PathBuf::from("base"));
        assert_eq!(p.config, PathBuf::from("base").join("config"));
        assert_eq!(p.data, PathBuf::from("base").join("data"));
        assert_eq!(p.cache, PathBuf::from("base").join("cache"));
    }

    #[test]
    fn the_windows_cache_is_outside_the_programs_folder() {
        let local = Path::new("Local");
        assert_eq!(
            beside_the_program(&local.join("vuna").join("cache")),
            Some(local.join("vuna-cache"))
        );
    }

    #[test]
    fn the_old_cache_moves_once_and_leaves_an_installed_vuna_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (root, new) = (dir.path().join("vuna"), dir.path().join("vuna-cache"));
        let old = root.join("cache");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a.png"), "a").unwrap();
        move_cache(&old, &new);
        assert_eq!(std::fs::read(new.join("a.png")).unwrap(), b"a");
        assert!(!root.exists(), "nothing else was in it");

        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("b.png"), "b").unwrap();
        move_cache(&old, &new);
        assert!(old.join("b.png").exists(), "there is a new cache already");

        std::fs::remove_dir_all(&new).unwrap();
        std::fs::write(root.join("Update.exe"), "").unwrap();
        move_cache(&old, &new);
        assert!(new.join("b.png").exists());
        assert!(root.join("Update.exe").exists());
    }
}
