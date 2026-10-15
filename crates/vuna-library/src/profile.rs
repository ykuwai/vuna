//! Where vuna keeps its settings, library and caches.
//!
//! Normally the folders the OS names for it. With `VUNA_PROFILE_DIR` set, all three live under
//! that folder instead (`config/`, `data/`, `cache/`), so a test run never touches the real
//! settings and library. Pair it with `VUNA_INSTANCE_PORT` and `VUNA_MCP_PORT` to also keep
//! clear of a vuna that is already running.

use std::path::PathBuf;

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
        cache: dirs.cache_dir().to_path_buf(),
    })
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
}
