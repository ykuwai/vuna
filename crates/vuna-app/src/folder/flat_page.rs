//! A folder page's list when it includes the subfolders (D-132): what the walk of `flat` finds,
//! joined with what the library knows, kept in the order the files arrived and handed out in
//! whatever order and for whatever kinds the page asks.

use super::flat::{DirFiles, Keys};
use super::{KnownLengths, MediaKinds, canonical, file_name, stem_title};
use crate::home::{FolderSort, NotInterested, VideoEntry};
use crate::photo::scan::{PhotoFile, join_rows};
use crate::photo::{EntryKind, PhotoFacts};
use std::path::{Path, PathBuf};
use vuna_library::{ImageOrder, Library};

struct Row {
    entry: VideoEntry,
    keys: Keys,
}

/// The files found so far.
pub struct FlatPage<'a> {
    lib: &'a Library,
    hidden: &'a NotInterested,
    root: PathBuf,
    real_root: PathBuf,
    rows: Vec<Row>,
    /// The photos the library has no valid record of, for the scan.
    todo: Vec<PhotoFile>,
    present: MediaKinds,
    lengths: Option<KnownLengths>,
}

/// The list the page shows now.
pub struct Snapshot {
    /// In the order asked for, the videos marked not interested last.
    pub entries: Vec<VideoEntry>,
    /// The kinds among all the files found, which decides the chips.
    pub present: MediaKinds,
}

/// The key a folder's shuffled order is kept under when the page includes its subfolders, so the
/// order of the plain page is left alone.
pub fn shuffle_key(root: &Path) -> PathBuf {
    root.join("\u{1}subfolders")
}

impl<'a> FlatPage<'a> {
    pub fn new(lib: &'a Library, hidden: &'a NotInterested, root: &Path) -> Self {
        FlatPage {
            lib,
            hidden,
            root: root.to_path_buf(),
            real_root: canonical(root),
            rows: Vec::new(),
            todo: Vec::new(),
            present: MediaKinds::NONE,
            lengths: None,
        }
    }

    /// How many files there are.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// The root as the library spells it, where the scan files its records.
    pub fn real_root(&self) -> &Path {
        &self.real_root
    }

    /// The photos still to be scanned.
    pub fn take_todo(&mut self) -> Vec<PhotoFile> {
        std::mem::take(&mut self.todo)
    }

    /// Takes in the files of one folder, with what the library knows of its photos.
    pub fn add_dir(&mut self, found: DirFiles) {
        let real_dir = found
            .rel
            .split('/')
            .filter(|s| !s.is_empty())
            .fold(self.real_root.clone(), |dir, name| dir.join(name));
        let mut photos: Vec<(PhotoFile, &super::flat::FlatFile)> = Vec::new();
        let mut videos: Vec<&super::flat::FlatFile> = Vec::new();
        let mut audio: Vec<&super::flat::FlatFile> = Vec::new();
        for f in &found.files {
            match f.kind {
                super::MediaKind::Image => photos.push((
                    PhotoFile {
                        path: f.path.clone(),
                        size: f.size,
                        mtime_ns: f.mtime_ns,
                    },
                    f,
                )),
                super::MediaKind::Audio => audio.push(f),
                _ => videos.push(f),
            }
        }
        // The library answers for the whole folder in one query.
        let facts = if photos.is_empty() {
            Vec::new()
        } else {
            let listed: Vec<PhotoFile> = photos.iter().map(|(p, _)| p.clone()).collect();
            let rows = self
                .lib
                .images_in_folder(&real_dir, ImageOrder::NewestFirst)
                .unwrap_or_default();
            let (facts, todo) = join_rows(&listed, rows);
            self.todo
                .extend(todo.into_iter().map(|i| listed[i].clone()));
            facts
        };
        let paths: Vec<PathBuf> = videos.iter().map(|f| f.path.clone()).collect();
        let marked = self.hidden.in_folder(&found.dir, &paths);
        for (f, marked) in videos.into_iter().zip(marked) {
            self.present = self.present.union(MediaKinds::VIDEO);
            self.rows.push(Row {
                entry: VideoEntry {
                    title: stem_title(&f.path),
                    folder: found.rel.clone(),
                    not_interested: marked,
                    disk: Some(disk_facts(f)),
                    ..VideoEntry::bare(&f.path)
                },
                keys: Keys {
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                    taken: None,
                    duration: None,
                },
            });
        }
        for ((_, f), facts) in photos.into_iter().zip(facts) {
            self.present = self.present.union(MediaKinds::IMAGE);
            self.rows.push(Row {
                entry: photo_entry(f, found.rel.clone(), facts),
                keys: Keys {
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                    taken: facts.taken,
                    duration: None,
                },
            });
        }
        // The songs, with what the music scan knows of them (one more query for the folder).
        let paths: Vec<PathBuf> = audio.iter().map(|f| f.path.clone()).collect();
        let cards = crate::music::cards::entries(self.lib, &found.dir, &real_dir, &paths);
        for (f, mut entry) in audio.into_iter().zip(cards) {
            self.present = self.present.union(MediaKinds::AUDIO);
            entry.folder = found.rel.clone();
            entry.disk = Some(disk_facts(f));
            self.rows.push(Row {
                keys: Keys {
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                    taken: None,
                    duration: entry.duration,
                },
                entry,
            });
        }
        // Every kind of the folder in one name order, as a plain folder page has them.
        let from = self.rows.len() - found.files.len();
        self.rows[from..].sort_by(|a, b| {
            let (x, y) = (file_name(&a.entry.path), file_name(&b.entry.path));
            super::natural_cmp(&x, &y).then_with(|| x.cmp(&y))
        });
    }

    /// The list for the kinds the chip chose and the order `sort` names.
    pub fn snapshot(&mut self, chip: MediaKinds, sort: FolderSort) -> Snapshot {
        let present = self.present;
        let shown = chip.shown_in(present);
        let sort = sort.within(shown);
        let at: Vec<usize> = (0..self.rows.len())
            .filter(|&i| shown.overlaps(kind_bit(self.rows[i].entry.kind)))
            .collect();
        if sort.key() == crate::home::SortKey::Length {
            self.fill_lengths();
        }
        let keys: Vec<Keys> = at.iter().map(|&i| self.rows[i].keys).collect();
        let order = if sort == FolderSort::Shuffle {
            let paths: Vec<PathBuf> = at
                .iter()
                .map(|&i| self.rows[i].entry.path.clone())
                .collect();
            crate::shuffle::arrange(&shuffle_key(&self.root), &paths)
        } else {
            super::flat::order(sort, &keys)
        };
        let mut entries: Vec<VideoEntry> = order
            .into_iter()
            .map(|k| self.rows[at[k]].entry.clone())
            .collect();
        // Stable: each part keeps the chosen order.
        entries.sort_by_key(|e| e.not_interested);
        Snapshot { entries, present }
    }

    /// The lengths vuna has seen, for the videos found so far (the library is asked once).
    fn fill_lengths(&mut self) {
        let lengths = self
            .lengths
            .get_or_insert_with(|| KnownLengths::load(self.lib, &self.root));
        for row in &mut self.rows {
            if row.entry.kind == EntryKind::Video && row.keys.duration.is_none() {
                row.keys.duration = lengths.get_below(&self.root, &row.entry.path);
            }
        }
    }
}

fn disk_facts(f: &super::flat::FlatFile) -> crate::home::DiskFacts {
    crate::home::DiskFacts {
        size: f.size,
        mtime_ns: f.mtime_ns,
    }
}

fn kind_bit(kind: EntryKind) -> MediaKinds {
    match kind {
        EntryKind::Video => MediaKinds::VIDEO,
        EntryKind::Photo => MediaKinds::IMAGE,
        EntryKind::Audio => MediaKinds::AUDIO,
    }
}

fn photo_entry(f: &super::flat::FlatFile, rel: String, facts: PhotoFacts) -> VideoEntry {
    VideoEntry {
        title: stem_title(&f.path),
        folder: rel,
        kind: EntryKind::Photo,
        photo: facts,
        disk: Some(disk_facts(f)),
        ..VideoEntry::bare(&f.path)
    }
}

#[cfg(test)]
mod tests {
    use super::super::flat::{Limits, walk};
    use super::*;

    fn touch(root: &Path, rel: &str, bytes: &[u8]) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let rgba = vec![180u8; (w * h * 4) as usize];
        vuna_image::encode_jpeg(&rgba, w, h, 80, [255, 255, 255]).unwrap()
    }

    fn limits() -> Limits {
        Limits {
            max_items: 1000,
            max_dirs: 1000,
            max_depth: 20,
            skip: Vec::new(),
            pause: std::time::Duration::ZERO,
        }
    }

    fn page_of<'a>(lib: &'a Library, hidden: &'a NotInterested, root: &Path) -> FlatPage<'a> {
        let mut page = FlatPage::new(lib, hidden, root);
        walk(
            root,
            MediaKinds::ALL_VISUAL,
            &limits(),
            || true,
            |d| page.add_dir(d),
        );
        page
    }

    fn names(s: &Snapshot) -> Vec<String> {
        s.entries
            .iter()
            .map(|e| crate::folder::flat::relative_name(&e.folder, &file_name(&e.path)))
            .collect()
    }

    fn fixture() -> (tempfile::TempDir, Library) {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        touch(&root, "tree/b.jpg", &jpeg(40, 30));
        touch(&root, "tree/a.mp4", b"v");
        touch(&root, "tree/2020/c.jpg", &jpeg(30, 40));
        touch(&root, "tree/2020/d.mp4", b"vv");
        touch(&root, "tree/2021/deep/e.jpg", &jpeg(20, 20));
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        (tmp, lib)
    }

    #[test]
    fn every_file_below_the_folder_is_listed_by_folder_then_name() {
        let (tmp, lib) = fixture();
        let hidden = NotInterested::default();
        let root = canonical(tmp.path()).join("tree");
        let mut page = page_of(&lib, &hidden, &root);
        let snap = page.snapshot(MediaKinds::ALL_VISUAL, FolderSort::Name);
        assert_eq!(
            names(&snap),
            [
                "a.mp4",
                "b.jpg",
                "2020/c.jpg",
                "2020/d.mp4",
                "2021/deep/e.jpg"
            ]
        );
        assert_eq!(snap.present, MediaKinds::ALL_VISUAL);
        // A file says its folder in the entry, and the root's own files say nothing.
        assert_eq!(snap.entries[0].folder, "");
        assert_eq!(snap.entries[4].folder, "2021/deep");
    }

    #[test]
    fn the_chip_narrows_the_kinds_and_the_sort_follows_the_facts_of_the_walk() {
        let (tmp, lib) = fixture();
        let hidden = NotInterested::default();
        let root = canonical(tmp.path()).join("tree");
        let mut page = page_of(&lib, &hidden, &root);
        let photos = page.snapshot(MediaKinds::IMAGE, FolderSort::Name);
        assert_eq!(names(&photos), ["b.jpg", "2020/c.jpg", "2021/deep/e.jpg"]);
        // The kinds present are those of the whole tree, whatever the chip says.
        assert_eq!(photos.present, MediaKinds::ALL_VISUAL);
        let by_size = page.snapshot(MediaKinds::ALL_VISUAL, FolderSort::Size);
        let sizes: Vec<u64> = by_size
            .entries
            .iter()
            .map(|e| std::fs::metadata(&e.path).unwrap().len())
            .collect();
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "{sizes:?}");
    }

    #[test]
    fn a_tree_of_one_kind_shows_that_kind_whatever_the_chip_says() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical(tmp.path());
        touch(&root, "t/x/a.mp4", b"v");
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let hidden = NotInterested::default();
        let mut page = page_of(&lib, &hidden, &root.join("t"));
        let snap = page.snapshot(MediaKinds::IMAGE, FolderSort::Name);
        assert_eq!(names(&snap), ["x/a.mp4"]);
        assert_eq!(snap.present, MediaKinds::VIDEO);
    }

    #[test]
    fn what_the_library_knows_about_photos_is_used_and_the_rest_is_left_to_scan() {
        let (tmp, lib) = fixture();
        let root = canonical(tmp.path()).join("tree");
        let hidden = NotInterested::default();
        // Scan only the photo of the subfolder, filed under the library's spelling.
        let mut first = page_of(&lib, &hidden, &root);
        let todo = first.take_todo();
        assert_eq!(todo.len(), 3);
        let one: Vec<PhotoFile> = todo
            .into_iter()
            .filter(|f| f.path.ends_with("2020/c.jpg"))
            .collect();
        crate::photo::scan::scan_files_in(&lib, &root, Some(&root), &one, || true, |_| true);
        let mut again = page_of(&lib, &hidden, &root);
        let snap = again.snapshot(MediaKinds::IMAGE, FolderSort::Name);
        let known: Vec<(String, bool, u32, u32)> = snap
            .entries
            .iter()
            .map(|e| {
                (
                    file_name(&e.path),
                    e.photo.scanned,
                    e.photo.width,
                    e.photo.height,
                )
            })
            .collect();
        assert_eq!(
            known,
            [
                ("b.jpg".to_owned(), false, 0, 0),
                ("c.jpg".to_owned(), true, 30, 40),
                ("e.jpg".to_owned(), false, 0, 0)
            ]
        );
        assert_eq!(again.take_todo().len(), 2);
    }

    #[test]
    fn videos_marked_not_interested_go_last() {
        let (tmp, lib) = fixture();
        let root = canonical(tmp.path()).join("tree");
        let marked = vuna_core::MediaId::v1(7, 7);
        lib.record_open(&marked, &root.join("a.mp4"), "", None)
            .unwrap();
        lib.set_not_interested(&marked, true).unwrap();
        let hidden = NotInterested::load(&lib);
        let mut page = page_of(&lib, &hidden, &root);
        let snap = page.snapshot(MediaKinds::ALL_VISUAL, FolderSort::Name);
        let last = snap.entries.last().unwrap();
        assert_eq!(file_name(&last.path), "a.mp4");
        assert!(last.not_interested);
        assert!(
            snap.entries[..snap.entries.len() - 1]
                .iter()
                .all(|e| !e.not_interested)
        );
    }

    #[test]
    fn shuffle_keeps_everyone_and_its_order_holds_while_more_files_arrive() {
        let (tmp, lib) = fixture();
        let root = canonical(tmp.path()).join("tree");
        let hidden = NotInterested::default();
        crate::shuffle::reshuffle(&shuffle_key(&root));
        let mut page = page_of(&lib, &hidden, &root);
        let a = page.snapshot(MediaKinds::ALL_VISUAL, FolderSort::Shuffle);
        let b = page.snapshot(MediaKinds::ALL_VISUAL, FolderSort::Shuffle);
        assert_eq!(names(&a).len(), 5);
        assert_eq!(names(&a), names(&b));
        let mut sorted = names(&a);
        sorted.sort();
        let mut plain = names(&page.snapshot(MediaKinds::ALL_VISUAL, FolderSort::Name));
        plain.sort();
        assert_eq!(sorted, plain);
    }
}
