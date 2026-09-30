//! Lexical path matching: which volume does a path live on. Purely textual, so it never touches
//! the file system (which may be a hung volume) and works for paths that do not exist.

use std::path::Path;

use crate::VolumeInfo;

/// How a path is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathStyle {
    /// `/` separators and a leading `/` for absolute paths.
    Unix,
    /// `\` and `/` separators, `X:` drive prefixes, `\\?\` and `\\server\share` prefixes.
    Windows,
}

/// Compares two path components.
pub type Comparer = fn(&str, &str) -> bool;

/// Exact comparison.
pub fn exact(a: &str, b: &str) -> bool {
    a == b
}

/// Case-insensitive comparison (Unicode lower casing). It does not normalise NFC and NFD; APFS
/// keeps the spelling it was given, so the mount paths we compare are what the OS reported.
pub fn case_insensitive(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// The two knobs of path matching, injectable so tests can check every OS's rules on any host.
#[derive(Clone, Copy, Debug)]
pub struct PathRules {
    /// How paths are split.
    pub style: PathStyle,
    /// How components are compared.
    pub cmp: Comparer,
}

impl PathRules {
    /// The rules of the OS this build targets: Windows is case-insensitive with `\`, macOS is
    /// case-insensitive (the default APFS and HFS+ setup), everything else is exact.
    pub fn native() -> Self {
        if cfg!(windows) {
            Self {
                style: PathStyle::Windows,
                cmp: case_insensitive,
            }
        } else if cfg!(target_os = "macos") {
            Self {
                style: PathStyle::Unix,
                cmp: case_insensitive,
            }
        } else {
            Self {
                style: PathStyle::Unix,
                cmp: exact,
            }
        }
    }
}

/// Splits an absolute path into components. `None` for relative paths. `.` and empty components
/// vanish and `..` pops one component, lexically (never above the root, drive or share). On
/// Windows the `\\?\` prefix is dropped (`\\?\UNC\server\share` becomes `\\server\share`) and the
/// drive or share is the first component.
pub(crate) fn components(path: &str, style: PathStyle) -> Option<Vec<String>> {
    match style {
        PathStyle::Unix => Some(finish_components(Vec::new(), path.strip_prefix('/')?)),
        PathStyle::Windows => {
            let mut p = path;
            for verbatim in ["\\\\?\\", "\\\\.\\", "//?/", "//./"] {
                if let Some(r) = p.strip_prefix(verbatim) {
                    p = r;
                    break;
                }
            }
            let unc = ["UNC\\", "UNC/", "unc\\", "unc/"]
                .iter()
                .find_map(|u| p.strip_prefix(u));
            if let Some(r) = unc
                .or_else(|| p.strip_prefix("\\\\"))
                .or_else(|| p.strip_prefix("//"))
            {
                let (share, rest) = split_share(r)?;
                return Some(finish_components(vec![share], rest));
            }
            let bytes = p.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                let rest = &p[2..];
                // "C:foo" is drive relative, not absolute.
                if !rest.is_empty() && !rest.starts_with(['\\', '/']) {
                    return None;
                }
                return Some(finish_components(vec![p[..2].to_owned()], rest));
            }
            None
        }
    }
}

/// Splits `server\share\rest` into (`\\server\share`, `rest`).
fn split_share(s: &str) -> Option<(String, &str)> {
    let is_sep = |c: char| c == '\\' || c == '/';
    let s = s.trim_start_matches(is_sep);
    let end = s.find(is_sep)?;
    let (server, after) = s.split_at(end);
    let after = after.trim_start_matches(is_sep);
    let end = after.find(is_sep).unwrap_or(after.len());
    let (share, rest) = after.split_at(end);
    if server.is_empty() || share.is_empty() {
        return None;
    }
    Some((format!("\\\\{server}\\{share}"), rest))
}

fn finish_components(mut out: Vec<String>, rest: &str) -> Vec<String> {
    let floor = out.len();
    for part in rest.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                if out.len() > floor {
                    out.pop();
                }
            }
            other => out.push(other.to_owned()),
        }
    }
    out
}

/// The number of leading components of `path` that equal `prefix`, or `None` when `prefix` is not
/// a component-wise prefix.
fn prefix_len(prefix: &[String], path: &[String], cmp: Comparer) -> Option<usize> {
    if prefix.len() > path.len() {
        return None;
    }
    prefix
        .iter()
        .zip(path)
        .all(|(a, b)| cmp(a, b))
        .then_some(prefix.len())
}

/// The volume that `path` lives on: the one whose mount path is the longest component-wise prefix
/// of `path`. Purely lexical (no `canonicalize`, no `stat`), so nested mounts, trailing slashes and
/// paths that do not exist all work, and a stalled volume is never touched. Relative paths match
/// nothing.
pub fn find_volume<'a>(
    volumes: &'a [VolumeInfo],
    path: &Path,
    rules: PathRules,
) -> Option<&'a VolumeInfo> {
    let target = components(&path.to_string_lossy(), rules.style)?;
    let mut best: Option<(usize, &VolumeInfo)> = None;
    for v in volumes {
        let Some(mount) = components(&v.mount_path.to_string_lossy(), rules.style) else {
            continue;
        };
        if let Some(n) = prefix_len(&mount, &target, rules.cmp)
            && best.is_none_or(|(b, _)| n > b)
        {
            best = Some((n, v));
        }
    }
    best.map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceKind, VolumeId};
    use std::path::PathBuf;

    fn vol(id: &str, mount: &str) -> VolumeInfo {
        VolumeInfo {
            id: VolumeId::new(id),
            label: String::new(),
            capacity: None,
            mount_path: PathBuf::from(mount),
            fs: None,
            kind: DeviceKind::Usb,
            ejectable: true,
            read_only: false,
        }
    }

    const UNIX: PathRules = PathRules {
        style: PathStyle::Unix,
        cmp: exact,
    };
    const MAC: PathRules = PathRules {
        style: PathStyle::Unix,
        cmp: case_insensitive,
    };
    const WIN: PathRules = PathRules {
        style: PathStyle::Windows,
        cmp: case_insensitive,
    };

    fn id(v: Option<&VolumeInfo>) -> Option<&str> {
        v.map(|v| v.id.as_str())
    }

    #[test]
    fn unix_longest_prefix_and_nesting() {
        let vols = [
            vol("stick", "/run/media/a/STICK"),
            vol("inner", "/run/media/a/STICK/mnt/x"),
            vol("other", "/run/media/a/STICK2"),
        ];
        let f = |p: &str| id(find_volume(&vols, Path::new(p), UNIX));
        assert_eq!(f("/run/media/a/STICK/videos/a.mp4"), Some("stick"));
        assert_eq!(f("/run/media/a/STICK/mnt/x/deep/a.mp4"), Some("inner"));
        assert_eq!(f("/run/media/a/STICK/mnt/xy/a.mp4"), Some("stick"));
        // A shared textual prefix is not a path prefix.
        assert_eq!(f("/run/media/a/STICK2/a.mp4"), Some("other"));
        assert_eq!(f("/run/media/a/STICK3/a.mp4"), None);
        assert_eq!(f("/home/a/a.mp4"), None);
    }

    #[test]
    fn trailing_slashes_dots_and_missing_paths() {
        let vols = [vol("stick", "/mnt/usb/")];
        let f = |p: &str| id(find_volume(&vols, Path::new(p), UNIX));
        assert_eq!(f("/mnt/usb"), Some("stick"));
        assert_eq!(f("/mnt/usb/"), Some("stick"));
        assert_eq!(f("/mnt//usb/./a/../b/does/not/exist.mp4"), Some("stick"));
        assert_eq!(f("/mnt/usb/../other"), None);
        assert_eq!(f("relative/path"), None);
        assert_eq!(f(""), None);
        // ".." cannot climb above the root.
        assert_eq!(f("/../mnt/usb/a"), Some("stick"));
    }

    #[test]
    fn case_rules_per_os() {
        let vols = [vol("v", "/Volumes/My Stick")];
        assert_eq!(
            id(find_volume(
                &vols,
                Path::new("/volumes/my stick/A.mp4"),
                MAC
            )),
            Some("v")
        );
        assert_eq!(
            id(find_volume(
                &vols,
                Path::new("/volumes/my stick/A.mp4"),
                UNIX
            )),
            None
        );
    }

    #[test]
    fn windows_drives_and_verbatim_paths() {
        let vols = [
            vol("e", "E:\\"),
            vol("f", "F:\\Mounted\\Disk"),
            vol("net", "\\\\srv\\share"),
        ];
        let f = |p: &str| id(find_volume(&vols, Path::new(p), WIN));
        assert_eq!(f("E:\\Videos\\a.mp4"), Some("e"));
        assert_eq!(f("e:/videos/a.mp4"), Some("e"));
        assert_eq!(f("\\\\?\\E:\\Videos\\a.mp4"), Some("e"));
        assert_eq!(f("E:"), Some("e"));
        assert_eq!(f("E:\\"), Some("e"));
        assert_eq!(f("f:\\mounted\\disk\\x"), Some("f"));
        assert_eq!(f("F:\\Mounted\\Other"), None);
        assert_eq!(f("D:\\a.mp4"), None);
        // Drive relative and plain relative paths match nothing.
        assert_eq!(f("E:videos\\a.mp4"), None);
        assert_eq!(f("videos\\a.mp4"), None);
        assert_eq!(f("\\\\srv\\SHARE\\x"), Some("net"));
        assert_eq!(f("\\\\?\\UNC\\srv\\share\\x"), Some("net"));
        assert_eq!(f("\\\\srv\\other\\x"), None);
    }

    #[test]
    fn components_edge_cases() {
        assert_eq!(components("/", PathStyle::Unix), Some(vec![]));
        assert_eq!(
            components("C:\\", PathStyle::Windows),
            Some(vec!["C:".to_owned()])
        );
        assert_eq!(
            components("C:\\a\\..\\..\\b", PathStyle::Windows),
            Some(vec!["C:".to_owned(), "b".to_owned()])
        );
        assert_eq!(
            components("\\\\srv\\share\\a", PathStyle::Windows),
            Some(vec!["\\\\srv\\share".to_owned(), "a".to_owned()])
        );
        assert_eq!(components("\\\\srv", PathStyle::Windows), None);
    }

    #[test]
    fn native_rules_match_the_target() {
        let r = PathRules::native();
        if cfg!(windows) {
            assert_eq!(r.style, PathStyle::Windows);
        } else {
            assert_eq!(r.style, PathStyle::Unix);
        }
        assert_eq!((r.cmp)("A", "a"), cfg!(any(windows, target_os = "macos")));
    }
}
