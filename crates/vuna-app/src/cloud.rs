//! Files that a cloud folder (OneDrive, iCloud Drive, Dropbox, ...) lists but has not stored on
//! this computer yet. Reading one makes the system download it first, which can take minutes and
//! is cancelled by a picture maker that gives up; so the page leaves such a file alone until it
//! is on the disk, and looks again now and then.

use std::path::Path;

/// Whether `path` is a placeholder: listed, but its content is still in the cloud.
pub fn is_placeholder(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    placeholder(&meta)
}

#[cfg(target_os = "macos")]
fn placeholder(meta: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    /// `SF_DATALESS` in `st_flags`: the file system holds the name, not the data.
    const SF_DATALESS: u32 = 0x4000_0000;
    meta.st_flags() & SF_DATALESS != 0
}

#[cfg(windows)]
fn placeholder(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x4_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    meta.file_attributes()
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

#[cfg(not(any(target_os = "macos", windows)))]
fn placeholder(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_file_is_not_a_placeholder() {
        let dir = std::env::temp_dir().join(format!("vuna-cloud-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.mp4");
        std::fs::write(&file, b"x").unwrap();
        assert!(!is_placeholder(&file));
        assert!(!is_placeholder(&dir.join("missing.mp4")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
