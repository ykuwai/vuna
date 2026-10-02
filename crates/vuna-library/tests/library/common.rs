//! Helpers shared by the test modules.

pub use std::path::{Path, PathBuf};
pub use std::sync::Arc;
pub use vuna_core::{BookmarkKind, MediaId};
pub use vuna_library::{
    AddedWithin, Candidate, Error, Facts, FolderEntry, ImageEntry, ImageMeta, ImageOrder,
    KnownMedia, Library, SearchFilter, SearchSort, StoredKind, StoredKinds, WatchStates, select,
};

pub fn id(n: u128) -> MediaId {
    MediaId::v1(1000 + n as u64, n)
}

pub fn open_temp() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(&dir.path().join("library.sqlite3")).unwrap();
    (dir, lib)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub fn media_of(hits: &[KnownMedia]) -> Vec<MediaId> {
    hits.iter().map(|h| h.media.clone()).collect()
}

/// a: "/videos/Holiday Trip.mkv" titled "Summer 2024"
/// b: "/videos/lecture-01.mp4" titled "Linear Algebra", bookmark note "eigenvalues"
/// c: "/videos/Ärger.webm" titled "" (opened last)
pub fn sample(lib: &Library) -> (MediaId, MediaId, MediaId) {
    let (a, b, c) = (id(1), id(2), id(3));
    lib.record_open(
        &a,
        Path::new("/videos/Holiday Trip.mkv"),
        "Summer 2024",
        Some(90.0),
    )
    .unwrap();
    lib.record_open(
        &b,
        Path::new("/videos/lecture-01.mp4"),
        "Linear Algebra",
        None,
    )
    .unwrap();
    let bm = lib.add_bookmark(&b, 42.0, None).unwrap();
    lib.update_bookmark(bm.id, None, Some("Eigenvalues explained"))
        .unwrap();
    // A bookmark with NULL title and note must not break matching.
    lib.add_bookmark(&a, 1.0, None).unwrap();
    lib.record_open(&c, Path::new("/videos/Ärger.webm"), "", None)
        .unwrap();
    (a, b, c)
}

pub fn folders(entries: &[FolderEntry]) -> Vec<PathBuf> {
    entries.iter().map(|e| e.path.clone()).collect()
}

pub fn paths(list: &[&str]) -> Vec<PathBuf> {
    list.iter().map(PathBuf::from).collect()
}

pub fn open_all(lib: &Library, media: &[&MediaId]) {
    for m in media {
        lib.record_open(m, Path::new(&format!("/v/{}.mkv", m.as_str())), "", None)
            .unwrap();
    }
}
