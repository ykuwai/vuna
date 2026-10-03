//! Why a video could not be played, in the three classes the person is told about: the file is
//! not there, vuna cannot play what is in it, or the file cannot be read. mpv reports an error
//! code only (see `vuna_player::LoadFailure`), which says "loading failed" for a file that is
//! missing and for one that is damaged alike, so the file itself is looked at too.

use std::path::Path;

/// mpv's `MPV_ERROR_LOADING_FAILED`: the file could not be read.
const LOADING_FAILED: i32 = -13;

/// What the person is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The file was moved or deleted, or its drive is not connected.
    Missing,
    /// The format or codec is not one vuna can play, or the file is damaged or empty.
    Unsupported,
    /// The file is there but reading it failed (no permission, an input or output error).
    Unreadable,
}

impl Kind {
    /// The number the window's strings switch on.
    pub fn code(self) -> i32 {
        match self {
            Kind::Missing => 1,
            Kind::Unsupported => 2,
            Kind::Unreadable => 3,
        }
    }
}

/// What looking at the file showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Probe {
    pub exists: bool,
    /// It could be opened for reading.
    pub readable: bool,
}

impl Probe {
    pub fn of(path: &Path) -> Self {
        match std::fs::File::open(path) {
            Ok(_) => Probe {
                exists: true,
                readable: true,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Probe {
                exists: false,
                readable: false,
            },
            // A directory opens on some systems and not on others; either way it is not a
            // video, which `Unsupported` says.
            Err(_) if path.is_dir() => Probe {
                exists: true,
                readable: true,
            },
            Err(_) => Probe {
                exists: true,
                readable: false,
            },
        }
    }
}

/// The class for mpv's error `code` on a file that looked like `probe`.
pub fn kind(code: i32, probe: Probe) -> Kind {
    if !probe.exists {
        Kind::Missing
    } else if !probe.readable || code == LOADING_FAILED {
        Kind::Unreadable
    } else {
        Kind::Unsupported
    }
}

/// [`kind`] after looking at `path`.
pub fn classify(code: i32, path: &Path) -> Kind {
    kind(code, Probe::of(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNKNOWN_FORMAT: i32 = -17;

    #[test]
    fn a_file_that_is_not_there_is_missing_whatever_mpv_said() {
        let gone = Probe {
            exists: false,
            readable: false,
        };
        assert_eq!(kind(LOADING_FAILED, gone), Kind::Missing);
        assert_eq!(kind(UNKNOWN_FORMAT, gone), Kind::Missing);
    }

    #[test]
    fn a_file_that_cannot_be_opened_or_read_is_unreadable() {
        let shut = Probe {
            exists: true,
            readable: false,
        };
        assert_eq!(kind(UNKNOWN_FORMAT, shut), Kind::Unreadable);
        let there = Probe {
            exists: true,
            readable: true,
        };
        assert_eq!(kind(LOADING_FAILED, there), Kind::Unreadable);
    }

    #[test]
    fn a_readable_file_mpv_does_not_know_is_unsupported() {
        let there = Probe {
            exists: true,
            readable: true,
        };
        assert_eq!(kind(UNKNOWN_FORMAT, there), Kind::Unsupported);
        assert_eq!(kind(-16, there), Kind::Unsupported);
    }

    #[test]
    fn probing_real_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let empty = dir.path().join("empty.mp4");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(classify(UNKNOWN_FORMAT, &empty), Kind::Unsupported);
        assert_eq!(
            classify(LOADING_FAILED, &dir.path().join("none.mp4")),
            Kind::Missing
        );
        assert_eq!(classify(UNKNOWN_FORMAT, dir.path()), Kind::Unsupported);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_without_permission_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let shut = dir.path().join("shut.mp4");
        std::fs::write(&shut, b"x").unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Running as root opens it anyway: nothing to check then.
        if std::fs::File::open(&shut).is_ok() {
            return;
        }
        assert_eq!(classify(UNKNOWN_FORMAT, &shut), Kind::Unreadable);
    }

    #[test]
    fn codes_are_distinct_and_not_zero() {
        let all = [Kind::Missing, Kind::Unsupported, Kind::Unreadable];
        let mut codes: Vec<i32> = all.iter().map(|k| k.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), 3);
        assert!(codes.iter().all(|c| *c > 0));
    }
}
