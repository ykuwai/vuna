//! What the App Sandbox lets vuna keep: the files and folders the user picked, opened or dropped.
//!
//! In the sandbox (the Mac App Store's vuna.app) a folder the user chose in a dialog is open to
//! vuna only until it quits. To have it again at the next launch, vuna keeps a security-scoped
//! bookmark of it (`com.apple.security.files.bookmarks.app-scope`) in `folder-access.json` in
//! the profile's data folder, and opens every one of them at startup. Outside the sandbox there
//! is nothing to keep and all of this does nothing.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The file in the profile's data folder.
const FILE: &str = "folder-access.json";

/// The most bookmarks kept: the system opens only so many at a time for one process, and a
/// folder covers everything inside it. The oldest go first.
const MOST: usize = 400;

/// One kept file or folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    path: PathBuf,
    /// The bookmark, in hex.
    bookmark: String,
}

/// What is kept now, loaded by [`restore`].
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

fn file() -> Option<PathBuf> {
    vuna_library::profile::profile().map(|p| p.data.join(FILE))
}

/// At startup: opens again every file and folder kept by an earlier run. A bookmark the system
/// calls stale (the folder was moved or renamed) is made again from where it is now; one that
/// no longer resolves (the folder is gone, the disk is not there) is kept for when it comes back.
pub fn restore() {
    if !vuna_core::sandbox::sandboxed() {
        return;
    }
    let Some(file) = file() else { return };
    let mut kept: Vec<Kept> = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut changed = false;
    let mut opened = 0;
    for entry in &mut kept {
        let Some(data) = from_hex(&entry.bookmark) else {
            continue;
        };
        match mac::open(&data) {
            Some(opened_now) => {
                opened += 1;
                if opened_now.path != entry.path || opened_now.fresh.is_some() {
                    entry.path = opened_now.path;
                    if let Some(fresh) = opened_now.fresh {
                        entry.bookmark = to_hex(&fresh);
                    }
                    changed = true;
                }
            }
            None => tracing::info!("folder access: {} is not there", entry.path.display()),
        }
    }
    tracing::info!("folder access: {opened} of {} opened again", kept.len());
    *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = kept;
    if changed {
        save();
    }
}

/// After the user picked, opened or dropped `path`: keeps it for later launches. Call it while
/// the grant is fresh (from the dialog's answer, the drop, the Finder's open). Does nothing
/// outside the sandbox, for a path a kept folder already holds, and for one the sandbox opens
/// anyway (the container, Movies, Music, Pictures, Downloads).
pub fn keep(path: &Path) {
    if !vuna_core::sandbox::sandboxed() || !path.exists() || always_open(path) {
        return;
    }
    {
        let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if kept.iter().any(|k| path.starts_with(&k.path)) {
            return;
        }
    }
    let Some(data) = mac::bookmark(path) else {
        return;
    };
    {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        add(&mut kept, path.to_path_buf(), to_hex(&data));
    }
    tracing::info!("folder access: keeping {}", path.display());
    save();
}

/// [`keep`] for every path.
pub fn keep_all<'a>(paths: impl IntoIterator<Item = &'a Path>) {
    for path in paths {
        keep(path);
    }
}

/// Adds `path` to `kept`: what it holds goes (it covers them), and the oldest go past [`MOST`].
fn add(kept: &mut Vec<Kept>, path: PathBuf, bookmark: String) {
    kept.retain(|k| !k.path.starts_with(&path));
    kept.push(Kept { path, bookmark });
    let over = kept.len().saturating_sub(MOST);
    kept.drain(..over);
}

/// Whether the sandbox lets vuna in without a bookmark: its own container and the folders its
/// entitlements name.
fn always_open(path: &Path) -> bool {
    let path = vuna_core::sandbox::real_path(path);
    if let Some(home) = std::env::var_os("HOME")
        && path.starts_with(&home)
    {
        return true;
    }
    let Some(real) = vuna_core::sandbox::real_home() else {
        return false;
    };
    ["Movies", "Music", "Pictures", "Downloads"]
        .iter()
        .any(|dir| path.starts_with(real.join(dir)))
}

fn save() {
    let Some(file) = file() else { return };
    let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Ok(text) = serde_json::to_vec_pretty(&kept) else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let temp = file.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, &file)) {
        tracing::warn!("folder access: saving {}: {e}", file.display());
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// What opening a bookmark gave.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
struct Opened {
    /// Where the file or folder is now.
    path: PathBuf,
    /// A new bookmark, when the system called the old one stale.
    fresh: Option<Vec<u8>>,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};

    use objc2::runtime::Bool;
    use objc2_foundation::{
        NSData, NSString, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
    };

    use super::Opened;

    /// A security-scoped bookmark of `path`, which vuna can open now.
    pub(super) fn bookmark(path: &Path) -> Option<Vec<u8>> {
        let url = unsafe { NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())) };
        let made = unsafe {
            url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::NSURLBookmarkCreationWithSecurityScope,
                None,
                None,
            )
        };
        match made {
            Ok(data) => Some(data.bytes().to_vec()),
            Err(e) => {
                tracing::warn!("folder access: no bookmark for {}: {e}", path.display());
                None
            }
        }
    }

    /// Resolves a bookmark and opens what it names for as long as vuna runs (it is never
    /// closed: the system closes it when the process ends).
    pub(super) fn open(data: &[u8]) -> Option<Opened> {
        let data = NSData::with_bytes(data);
        let mut stale = Bool::NO;
        let url = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &data,
                NSURLBookmarkResolutionOptions::NSURLBookmarkResolutionWithSecurityScope
                    | NSURLBookmarkResolutionOptions::NSURLBookmarkResolutionWithoutUI,
                None,
                &mut stale,
            )
        }
        .ok()?;
        if !unsafe { url.startAccessingSecurityScopedResource() } {
            return None;
        }
        let path = PathBuf::from(unsafe { url.path() }?.to_string());
        let fresh = if stale.as_bool() {
            bookmark(&path)
        } else {
            None
        };
        Some(Opened { path, fresh })
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    use std::path::Path;

    use super::Opened;

    pub(super) fn bookmark(_: &Path) -> Option<Vec<u8>> {
        None
    }

    pub(super) fn open(_: &[u8]) -> Option<Opened> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bookmark_survives_its_hex() {
        let bytes = vec![0, 1, 0xab, 0xff, 0x10];
        assert_eq!(from_hex(&to_hex(&bytes)), Some(bytes));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }

    #[test]
    fn a_folder_covers_what_it_holds() {
        let mut kept = Vec::new();
        add(
            &mut kept,
            PathBuf::from("/Volumes/SD/DCIM/a.mp4"),
            "01".into(),
        );
        add(
            &mut kept,
            PathBuf::from("/Users/me/Desktop/b.mp4"),
            "02".into(),
        );
        add(&mut kept, PathBuf::from("/Volumes/SD"), "03".into());
        let paths: Vec<_> = kept.iter().map(|k| k.path.clone()).collect();
        assert_eq!(
            paths,
            [
                PathBuf::from("/Users/me/Desktop/b.mp4"),
                PathBuf::from("/Volumes/SD")
            ]
        );
    }

    #[test]
    fn the_oldest_go_past_the_most_kept() {
        let mut kept = Vec::new();
        for i in 0..MOST + 3 {
            add(&mut kept, PathBuf::from(format!("/f/{i}")), String::new());
        }
        assert_eq!(kept.len(), MOST);
        assert_eq!(kept[0].path, PathBuf::from("/f/3"));
    }
}
