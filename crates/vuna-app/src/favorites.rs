//! Favorites of both kinds for the pages that list them (D-157): the Favorites page, the Library
//! page's strip, and the star drawn on the cards of every listing.
//!
//! A favorite is kept by content (the library's fingerprint), but a listing never fingerprints
//! to learn whether a card is one: [`FavoritePaths`] answers by the paths the library knows the
//! favorites at. A photo's card has no fingerprint at all (D-109).

use crate::folder::{MediaKinds, canonical};
use crate::home::{VideoEntry, file_entry, known_entries};
use crate::photo::scan::PhotoFile;
use crate::photo::{EntryKind, PhotoFacts};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vuna_core::MediaId;
use vuna_library::{ImageEntry, KnownMedia, Library, SceneMedia, StoredKind, StoredKinds};

/// How many unscanned favorite photos one page load reads the header of (the rest are read on
/// the next visit): a favorite was almost always listed in its folder, where it was scanned.
const SCAN_BUDGET: usize = 60;

/// Every path the library knows a favorite at, read once per load.
#[derive(Debug, Default)]
pub struct FavoritePaths {
    paths: HashSet<PathBuf>,
    /// The canonical spelling of folders met so far (the library records canonical paths), so a
    /// listing of thousands of cards canonicalizes each folder once.
    dirs: Mutex<HashMap<PathBuf, PathBuf>>,
}

impl FavoritePaths {
    pub fn load(lib: &Library) -> Self {
        FavoritePaths {
            paths: lib
                .favorite_paths()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            dirs: Mutex::default(),
        }
    }

    /// `path` is a known path of a favorite. Nothing is read from the file.
    pub fn has(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return false;
        }
        if self.paths.contains(path) {
            return true;
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        let real = {
            let mut dirs = self.dirs.lock().unwrap_or_else(|e| e.into_inner());
            dirs.entry(dir.to_path_buf())
                .or_insert_with(|| canonical(dir))
                .clone()
        };
        self.paths.contains(&real.join(name))
    }
}

/// The favorites a page lists.
#[derive(Default)]
pub struct Listed {
    /// The ones of the kinds shown, newest favorite first. Files that are gone are left out.
    pub entries: Vec<VideoEntry>,
    /// The kinds the favorites hold at all (what the chips offer), by the files that exist.
    pub present: MediaKinds,
    /// How many there are of the kinds shown.
    pub total: usize,
    /// Set by [`list_sections`]: `entries[..whole]` are the videos and photos favorited as a
    /// whole, the rest the videos that have favorite scenes (a video can be in both).
    pub whole: Option<usize>,
}

/// Videos and photos together, the newest favorite first, as the kinds chip `chip` asks (a
/// page whose favorites are all of one kind shows that kind whatever the chip says). `allowed`
/// says whether a file may be read at all (a removable drive is not read on its own, D-084).
pub fn list(
    lib: &Library,
    chip: MediaKinds,
    limit: usize,
    allowed: &dyn Fn(&Path) -> bool,
) -> Listed {
    let whole: Vec<KnownMedia> = lib
        .favorites_kinds(StoredKinds::ALL, limit, 0)
        .unwrap_or_default()
        .into_iter()
        .filter(|k| k.path.is_file())
        .collect();
    let times = lib.favorite_times().unwrap_or_default();
    let scenes: Vec<SceneMedia> = lib
        .favorite_scene_media(limit)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.known.path.is_file())
        .collect();
    let cards = merge_cards(whole, &times, scenes);
    let present = MediaKinds::from_counts(
        cards
            .iter()
            .filter(|c| c.known.kind == StoredKind::Video)
            .count(),
        cards
            .iter()
            .filter(|c| c.known.kind == StoredKind::Image)
            .count(),
    );
    let shown = chip.effective(present, true);
    let mut budget = SCAN_BUDGET;
    let entries: Vec<VideoEntry> = cards
        .into_iter()
        .filter_map(|c| match c.known.kind {
            StoredKind::Video if shown.has_videos() => {
                let mut entry = known_entries(lib, vec![c.known]).pop()?;
                entry.scenes = c.scenes;
                Some(entry)
            }
            StoredKind::Image if shown.has_images() => {
                photo_entry(lib, &c.known, allowed, &mut budget)
            }
            _ => None,
        })
        .collect();
    Listed {
        total: entries.len(),
        entries,
        present,
        whole: None,
    }
}

/// The head of the tag page: how many files of each kind have the tag, and the tags it shares
/// files with (most shared first).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TagHead {
    pub videos: usize,
    pub photos: usize,
    pub songs: usize,
    pub related: Vec<String>,
}

/// What [`list_tagged`] gives.
pub struct Tagged {
    pub entries: Vec<VideoEntry>,
    /// The kinds the tag's files hold (what the chips offer).
    pub present: MediaKinds,
    /// `None` when there is no such tag.
    pub head: Option<TagHead>,
}

/// The tag page: the files with the tag `name`, most recently tagged first, of the kinds the
/// chip `chip` shows (All shows every kind, songs included); a photo's card is made as the
/// favorites make it. Blocking: call on a worker.
pub fn list_tagged(
    lib: &Library,
    name: &str,
    chip: MediaKinds,
    limit: usize,
    allowed: &dyn Fn(&Path) -> bool,
) -> Tagged {
    let Some(tag) = lib.tag_named(name).ok().flatten() else {
        return Tagged {
            entries: Vec::new(),
            present: MediaKinds::NONE,
            head: None,
        };
    };
    let kinds = StoredKinds::ALL.with(StoredKind::Audio);
    let files: Vec<KnownMedia> = lib
        .files_with_tag(tag.id, kinds, limit, 0)
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.known)
        .filter(|k| k.path.is_file())
        .collect();
    let counts = lib.tag_kind_counts(tag.id).unwrap_or_default();
    let related = lib
        .related_tags(tag.id, 12)
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.tag.name)
        .collect();
    let count = |k: StoredKind| files.iter().filter(|f| f.kind == k).count();
    let mut present = MediaKinds::from_counts(count(StoredKind::Video), count(StoredKind::Image));
    if count(StoredKind::Audio) > 0 {
        present = present.union(MediaKinds::AUDIO);
    }
    let shown = chip.effective(present, true);
    let all = chip.is_all();
    let mut budget = SCAN_BUDGET;
    let entries = files
        .into_iter()
        .filter_map(|k| match k.kind {
            StoredKind::Video if shown.has_videos() => known_entries(lib, vec![k]).pop(),
            StoredKind::Image if shown.has_images() => photo_entry(lib, &k, allowed, &mut budget),
            StoredKind::Audio if all || shown.has_audio() => Some(VideoEntry {
                kind: EntryKind::Audio,
                title: crate::folder::title_or_name(&k.title, &k.path),
                duration: k.duration,
                media: Some(k.media.clone()),
                ..file_entry(&k.path)
            }),
            _ => None,
        })
        .collect();
    Tagged {
        entries,
        present,
        head: Some(TagHead {
            videos: counts.video,
            photos: counts.image,
            songs: counts.audio,
            related,
        }),
    }
}

/// The Favorites page: two sections in one list. First the videos and photos favorited as a
/// whole, newest favorite first; then the videos that have favorite scenes (each with its
/// times), newest scene first. A video that is both is in both. Chips and `allowed` work as in
/// [`list`]; the scene section holds videos only, so the photos chip leaves it out.
pub fn list_sections(
    lib: &Library,
    chip: MediaKinds,
    limit: usize,
    allowed: &dyn Fn(&Path) -> bool,
) -> Listed {
    let whole: Vec<KnownMedia> = lib
        .favorites_kinds(StoredKinds::ALL, limit, 0)
        .unwrap_or_default()
        .into_iter()
        .filter(|k| k.path.is_file())
        .collect();
    let mut scenes: Vec<SceneMedia> = lib
        .favorite_scene_media(limit)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.known.path.is_file())
        .collect();
    scenes.sort_by_key(|s| std::cmp::Reverse(s.newest));
    let whole_videos = whole.iter().filter(|k| k.kind == StoredKind::Video).count();
    let present = MediaKinds::from_counts(
        whole_videos + scenes.len(),
        whole.iter().filter(|k| k.kind == StoredKind::Image).count(),
    );
    let shown = chip.effective(present, true);
    let mut budget = SCAN_BUDGET;
    let mut entries: Vec<VideoEntry> = whole
        .into_iter()
        .filter_map(|k| match k.kind {
            StoredKind::Video if shown.has_videos() => known_entries(lib, vec![k]).pop(),
            StoredKind::Image if shown.has_images() => photo_entry(lib, &k, allowed, &mut budget),
            _ => None,
        })
        .collect();
    let whole_count = entries.len();
    if shown.has_videos() {
        entries.extend(scenes.into_iter().filter_map(|s| {
            let mut entry = known_entries(lib, vec![s.known]).pop()?;
            entry.scenes = s.times;
            Some(entry)
        }));
    }
    Listed {
        total: entries.len(),
        entries,
        present,
        whole: Some(whole_count),
    }
}

/// One favorite card: a whole favorite, a video with favorite scenes, or both in one.
struct Card {
    known: KnownMedia,
    /// Favorite scene times, sorted; empty for a plain favorite.
    scenes: Vec<f64>,
}

/// The whole favorites (already newest first, with the time each was marked in `times`) and
/// the videos with favorite scenes as one list, newest mark first. A video that is both gets one
/// card, at the newer of its two marks.
fn merge_cards(
    whole: Vec<KnownMedia>,
    times: &HashMap<MediaId, i64>,
    scenes: Vec<SceneMedia>,
) -> Vec<Card> {
    let mut keyed: Vec<(i64, Card)> = whole
        .into_iter()
        .map(|known| {
            let at = times.get(&known.media).copied().unwrap_or(0);
            (
                at,
                Card {
                    known,
                    scenes: Vec::new(),
                },
            )
        })
        .collect();
    for s in scenes {
        match keyed
            .iter_mut()
            .find(|(_, c)| c.known.media == s.known.media)
        {
            Some((at, card)) => {
                *at = (*at).max(s.newest);
                card.scenes = s.times;
            }
            None => keyed.push((
                s.newest,
                Card {
                    known: s.known,
                    scenes: s.times,
                },
            )),
        }
    }
    // Stable: equal marks keep the order the library gave.
    keyed.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    keyed.into_iter().map(|(_, c)| c).collect()
}

/// The card of a favorite photo: what the library's scan of it says, read now (once) when it
/// was never scanned.
/// The card of a file the library knows, by its kind: a video's (with its place and picture), a
/// photo's (its facts read once, within `budget`, from a file `allowed` to be read) or a song's.
/// `None` for a file that is gone. The search results list every kind this way.
pub(crate) fn entry_of_kind(
    lib: &Library,
    k: KnownMedia,
    allowed: &dyn Fn(&Path) -> bool,
    budget: &mut usize,
) -> Option<VideoEntry> {
    match k.kind {
        StoredKind::Video => known_entries(lib, vec![k]).pop(),
        StoredKind::Image => photo_entry(lib, &k, allowed, budget),
        StoredKind::Audio => k.path.is_file().then(|| VideoEntry {
            kind: EntryKind::Audio,
            title: crate::folder::title_or_name(&k.title, &k.path),
            duration: k.duration,
            media: Some(k.media.clone()),
            ..file_entry(&k.path)
        }),
    }
}

/// Photos a list reads the facts of, at most, when it is made.
pub(crate) const PHOTO_SCAN_BUDGET: usize = SCAN_BUDGET;

fn photo_entry(
    lib: &Library,
    k: &KnownMedia,
    allowed: &dyn Fn(&Path) -> bool,
    budget: &mut usize,
) -> Option<VideoEntry> {
    let stat = std::fs::metadata(&k.path).ok().filter(|m| m.is_file())?;
    let (size, mtime_ns) = (stat.len(), vuna_library::mtime_ns(&stat));
    let mut scanned = lib.image_scan(&k.path, size, mtime_ns).ok().flatten();
    if scanned.is_none()
        && *budget > 0
        && allowed(&k.path)
        && !vuna_core::cloud::is_placeholder(&k.path)
    {
        *budget -= 1;
        let meta = vuna_image::read_info(&k.path)
            .map(|info| crate::photo::scan::meta_of(&info))
            .unwrap_or_default();
        let entry = ImageEntry {
            path: k.path.clone(),
            size,
            mtime_ns,
            meta: meta.clone(),
            sort_key: 0,
        };
        if let Err(e) = lib.upsert_image_scan(&entry) {
            tracing::warn!("upsert_image_scan: {e}");
        }
        scanned = Some(meta);
    }
    let facts = match scanned {
        Some(meta) => PhotoFacts {
            width: meta.width,
            height: meta.height,
            taken: meta.taken_unix,
            animated: meta.animated,
            scanned: true,
            ..PhotoFacts::listed(size, mtime_ns)
        },
        None => PhotoFacts::listed(size, mtime_ns),
    };
    Some(VideoEntry {
        kind: EntryKind::Photo,
        photo: facts,
        ..file_entry(&k.path)
    })
}

/// The most files of one size that are fingerprinted to look for one moved favorite.
const RELINK_PER_FAVORITE: usize = 8;

/// Which of `files` may be the favorite photo of each of `lost` (an id and the size its
/// fingerprint carries): the files of exactly that size. A size is cheap to compare, so only
/// these few are ever read.
pub fn relink_candidates(lost: &[(MediaId, u64)], files: &[PhotoFile]) -> Vec<(PathBuf, MediaId)> {
    let mut found = Vec::new();
    for (id, size) in lost {
        found.extend(
            files
                .iter()
                .filter(|f| f.size == *size)
                .take(RELINK_PER_FAVORITE)
                .map(|f| (f.path.clone(), id.clone())),
        );
    }
    found
}

/// A favorite photo that was moved or renamed outside vuna has no file at the paths the library
/// knows. When a listing shows photos of the size of such a favorite, those are fingerprinted (a
/// few MB each at most, and only then), and the one that is the same content is remembered
/// at its new place, so the favorite follows the file. Browsing fingerprints nothing else.
/// Returns how many favorites were found again. Blocking: a worker.
pub fn relink_in_folder(lib: &Library, photos: &[PhotoFile]) -> usize {
    if photos.is_empty() {
        return 0;
    }
    let lost: Vec<(MediaId, u64)> = lib
        .favorite_images()
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, paths)| paths.iter().all(|p| !p.exists()))
        .map(|(id, _)| {
            let size = id.size();
            (id, size)
        })
        .collect();
    if lost.is_empty() {
        return 0;
    }
    let mut found: HashSet<MediaId> = HashSet::new();
    for (path, id) in relink_candidates(&lost, photos) {
        if found.contains(&id) || vuna_core::cloud::is_placeholder(&path) {
            continue;
        }
        let _reading = crate::volumes::read_guard(&path);
        if vuna_library::fingerprint(&path).is_ok_and(|real| real == id) {
            let path = canonical(&path);
            match lib.remember_path_kind(StoredKind::Image, &id, &path) {
                Ok(()) => {
                    found.insert(id);
                }
                Err(e) => tracing::warn!("remember_path_kind: {e}"),
            }
        }
    }
    found.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::file_name;

    fn id(n: u128) -> vuna_core::MediaId {
        vuna_core::MediaId::v1(1000 + n as u64, n)
    }

    fn library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.sqlite3")).unwrap();
        (dir, lib)
    }

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        canonical(&path)
    }

    fn star_photo(lib: &Library, n: u128, path: &Path) {
        lib.remember_path_kind(StoredKind::Image, &id(n), path)
            .unwrap();
        lib.set_favorite(&id(n), true).unwrap();
    }

    fn star_video(lib: &Library, n: u128, path: &Path) {
        lib.record_open(&id(n), path, "", None).unwrap();
        lib.set_favorite(&id(n), true).unwrap();
    }

    fn names(entries: &[VideoEntry]) -> Vec<String> {
        entries.iter().map(|e| file_name(&e.path)).collect()
    }

    #[test]
    fn the_listing_mixes_both_kinds_newest_first_and_follows_the_chip() {
        let (dir, lib) = library();
        let (v1, p1, v2, p2) = (
            touch(dir.path(), "v1.mp4"),
            touch(dir.path(), "p1.jpg"),
            touch(dir.path(), "v2.mp4"),
            touch(dir.path(), "p2.png"),
        );
        star_video(&lib, 1, &v1);
        star_photo(&lib, 2, &p1);
        star_video(&lib, 3, &v2);
        star_photo(&lib, 4, &p2);
        let all = list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!(
            names(&all.entries),
            ["p2.png", "v2.mp4", "p1.jpg", "v1.mp4"]
        );
        assert_eq!(all.present, MediaKinds::ALL_VISUAL);
        assert_eq!(all.total, 4);
        let kinds: Vec<EntryKind> = all.entries.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                EntryKind::Photo,
                EntryKind::Video,
                EntryKind::Photo,
                EntryKind::Video
            ]
        );
        let photos = list(&lib, MediaKinds::IMAGE, 100, &|_| false);
        assert_eq!(names(&photos.entries), ["p2.png", "p1.jpg"]);
        // The chip changes what is shown, not what the chips offer.
        assert_eq!(photos.present, MediaKinds::ALL_VISUAL);
        let videos = list(&lib, MediaKinds::VIDEO, 100, &|_| false);
        assert_eq!(names(&videos.entries), ["v2.mp4", "v1.mp4"]);
    }

    #[test]
    fn one_kind_only_shows_that_kind_and_offers_no_chips() {
        let (dir, lib) = library();
        let p = touch(dir.path(), "p.jpg");
        star_photo(&lib, 1, &p);
        // A stored choice of videos does not empty a page whose favorites are all photos.
        let listed = list(&lib, MediaKinds::VIDEO, 100, &|_| false);
        assert_eq!(names(&listed.entries), ["p.jpg"]);
        assert_eq!(listed.present, MediaKinds::IMAGE);
        assert!(
            list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false).present != MediaKinds::ALL_VISUAL
        );
    }

    #[test]
    fn a_favorite_that_is_gone_is_left_out_and_unstarring_changes_nothing_on_disk() {
        let (dir, lib) = library();
        let (a, b) = (touch(dir.path(), "a.jpg"), touch(dir.path(), "b.jpg"));
        star_photo(&lib, 1, &a);
        star_photo(&lib, 2, &b);
        std::fs::remove_file(&b).unwrap();
        let listed = list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!(names(&listed.entries), ["a.jpg"]);
        lib.set_favorite(&id(1), false).unwrap();
        assert!(a.is_file());
        assert!(
            list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false)
                .entries
                .is_empty()
        );
    }

    #[test]
    fn a_photo_the_library_never_scanned_is_read_once_where_that_is_allowed() {
        let (dir, lib) = library();
        let path = dir.path().join("pic.jpg");
        let img = image::RgbImage::from_pixel(40, 30, image::Rgb([200, 10, 10]));
        img.save(&path).unwrap();
        let path = canonical(&path);
        star_photo(&lib, 1, &path);
        // Not allowed: listed with an unknown shape, and nothing written.
        let blind = list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!(blind.entries[0].photo.width, 0);
        assert!(!blind.entries[0].photo.scanned);
        let seen = list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| true);
        assert_eq!(
            (seen.entries[0].photo.width, seen.entries[0].photo.height),
            (40, 30)
        );
        // Now the library holds the record: no read is needed.
        let again = list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!(
            (again.entries[0].photo.width, again.entries[0].photo.height),
            (40, 30)
        );
        assert!(again.entries[0].photo.scanned);
    }

    #[test]
    fn the_paths_say_which_cards_are_stars_without_reading_a_file() {
        let (dir, lib) = library();
        let (a, b) = (touch(dir.path(), "a.jpg"), touch(dir.path(), "b.mp4"));
        let c = touch(dir.path(), "c.jpg");
        star_photo(&lib, 1, &a);
        star_video(&lib, 2, &b);
        let stars = FavoritePaths::load(&lib);
        assert!(stars.has(&a) && stars.has(&b) && !stars.has(&c));
        assert!(!FavoritePaths::default().has(&a));
        // A folder spelled another way (a symlink) still finds the star.
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(dir.path(), &link).unwrap();
            assert!(stars.has(&link.join("a.jpg")));
            assert!(!stars.has(&link.join("c.jpg")));
        }
    }

    fn file(path: &Path) -> PhotoFile {
        let stat = std::fs::metadata(path).unwrap();
        PhotoFile {
            path: path.to_path_buf(),
            size: stat.len(),
            mtime_ns: vuna_library::mtime_ns(&stat),
        }
    }

    #[test]
    fn a_favorite_moved_outside_vuna_is_found_again_by_size_and_content() {
        let (dir, lib) = library();
        let root = canonical(dir.path());
        std::fs::create_dir_all(root.join("new")).unwrap();
        let content = |n: u8, len: usize| vec![n; len];
        let old = root.join("trip.jpg");
        std::fs::write(&old, content(7, 5000)).unwrap();
        let id = vuna_library::fingerprint(&old).unwrap();
        lib.remember_path_kind(StoredKind::Image, &id, &old)
            .unwrap();
        lib.set_favorite(&id, true).unwrap();
        // Another file in the new folder has the same size but other content, one is smaller.
        let same_size = root.join("new/other.jpg");
        std::fs::write(&same_size, content(9, 5000)).unwrap();
        let small = root.join("new/small.jpg");
        std::fs::write(&small, content(7, 10)).unwrap();
        // A star whose file is where it was needs no looking for.
        assert_eq!(relink_in_folder(&lib, &[file(&same_size), file(&small)]), 0);
        // The file is moved with a new name, from outside.
        let moved = root.join("new/renamed.jpg");
        std::fs::rename(&old, &moved).unwrap();
        let listed = [file(&same_size), file(&small), file(&moved)];
        assert_eq!(relink_in_folder(&lib, &listed), 1);
        let shown = list(&lib, MediaKinds::ALL_VISUAL, 10, &|_| false);
        assert_eq!(names(&shown.entries), ["renamed.jpg"]);
        // Found: asking again does nothing.
        assert_eq!(relink_in_folder(&lib, &listed), 0);
        assert!(FavoritePaths::load(&lib).has(&moved));
        assert!(!FavoritePaths::load(&lib).has(&same_size));
    }

    fn star_scene(lib: &Library, n: u128, path: &Path, at: f64) {
        lib.record_open(&id(n), path, "", None).unwrap();
        lib.add_favorite_scene(&id(n), at, None).unwrap();
    }

    #[test]
    fn a_video_with_favorite_scenes_is_one_card_with_its_times() {
        let (dir, lib) = library();
        let (a, b, c) = (
            touch(dir.path(), "a.mp4"),
            touch(dir.path(), "b.mp4"),
            touch(dir.path(), "c.mp4"),
        );
        star_scene(&lib, 1, &a, 30.0);
        star_scene(&lib, 1, &a, 10.0);
        star_scene(&lib, 2, &b, 5.0);
        // c is a favorite as a whole and has a scene: still one card.
        star_video(&lib, 3, &c);
        lib.add_favorite_scene(&id(3), 7.0, None).unwrap();
        let listed = list(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!(listed.entries.len(), 3);
        let scenes = |name: &str| {
            listed
                .entries
                .iter()
                .find(|e| file_name(&e.path) == name)
                .map(|e| e.scenes.clone())
                .unwrap()
        };
        assert_eq!(scenes("a.mp4"), [10.0, 30.0]);
        assert_eq!(scenes("b.mp4"), [5.0]);
        assert_eq!(scenes("c.mp4"), [7.0]);
        assert_eq!(listed.present, MediaKinds::VIDEO);
        // The photos chip hides them all; with only videos present it still shows them.
        assert_eq!(
            list(&lib, MediaKinds::IMAGE, 100, &|_| false).entries.len(),
            3
        );
    }

    #[test]
    fn the_page_lists_whole_favorites_and_scene_videos_in_two_sections() {
        let (dir, lib) = library();
        let (a, b, c, p) = (
            touch(dir.path(), "a.mp4"),
            touch(dir.path(), "b.mp4"),
            touch(dir.path(), "c.mp4"),
            touch(dir.path(), "p.jpg"),
        );
        star_video(&lib, 1, &a);
        star_scene(&lib, 2, &b, 5.0);
        // c is both: it is in both sections.
        star_video(&lib, 3, &c);
        lib.add_favorite_scene(&id(3), 7.0, None).unwrap();
        star_photo(&lib, 4, &p);
        let listed = list_sections(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        let whole = listed.whole.unwrap();
        let (top, bottom) = listed.entries.split_at(whole);
        let mut top_names = names(top);
        top_names.sort();
        assert_eq!(top_names, ["a.mp4", "c.mp4", "p.jpg"]);
        assert!(top.iter().all(|e| e.scenes.is_empty()));
        let mut bottom_names = names(bottom);
        bottom_names.sort();
        assert_eq!(bottom_names, ["b.mp4", "c.mp4"]);
        assert!(bottom.iter().all(|e| !e.scenes.is_empty()));
        assert_eq!(listed.total, 5);
        assert_eq!(listed.present, MediaKinds::ALL_VISUAL);
        // The photos chip leaves the scene section out, and the videos chip the photo.
        let photos = list_sections(&lib, MediaKinds::IMAGE, 100, &|_| false);
        assert_eq!(names(&photos.entries), ["p.jpg"]);
        assert_eq!(photos.whole, Some(1));
        let videos = list_sections(&lib, MediaKinds::VIDEO, 100, &|_| false);
        assert_eq!(videos.entries.len() - videos.whole.unwrap(), 2);
        assert!(videos.entries.iter().all(|e| e.kind == EntryKind::Video));
    }

    #[test]
    fn an_empty_section_is_zero_long() {
        let (dir, lib) = library();
        let a = touch(dir.path(), "a.mp4");
        star_scene(&lib, 1, &a, 3.0);
        let listed = list_sections(&lib, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!((listed.whole, listed.entries.len()), (Some(0), 1));
        let empty = list_sections(&library().1, MediaKinds::ALL_VISUAL, 100, &|_| false);
        assert_eq!((empty.whole, empty.entries.len()), (Some(0), 0));
    }

    #[test]
    fn scene_cards_and_whole_favorites_share_one_newest_first_order() {
        let mk = |n: u128, name: &str| KnownMedia {
            media: id(n),
            path: PathBuf::from(name),
            title: String::new(),
            duration: None,
            last_opened: 0,
            thumbnail_time: None,
            kind: StoredKind::Video,
        };
        let whole = vec![mk(1, "w1"), mk(2, "w2")];
        let times: HashMap<MediaId, i64> = [(id(1), 100), (id(2), 50)].into();
        let scenes = vec![
            SceneMedia {
                known: mk(3, "s3"),
                times: vec![1.0],
                newest: 70,
            },
            SceneMedia {
                known: mk(2, "w2"),
                times: vec![9.0],
                newest: 120,
            },
        ];
        let order: Vec<(String, usize)> = merge_cards(whole, &times, scenes)
            .into_iter()
            .map(|c| (c.known.path.to_string_lossy().into_owned(), c.scenes.len()))
            .collect();
        assert_eq!(
            order,
            [("w2".into(), 1), ("w1".into(), 0), ("s3".into(), 1)]
        );
    }

    #[test]
    fn only_files_of_the_size_of_a_lost_favorite_are_candidates() {
        let lost = vec![(id(1), 100u64)];
        let at = |name: &str, size: u64| PhotoFile {
            path: PathBuf::from(name),
            size,
            mtime_ns: 0,
        };
        let files = [at("/a/x.jpg", 99), at("/a/y.jpg", 100), at("/a/z.jpg", 100)];
        let picked = relink_candidates(&lost, &files);
        assert_eq!(
            picked.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(),
            [PathBuf::from("/a/y.jpg"), PathBuf::from("/a/z.jpg")]
        );
        assert!(relink_candidates(&[], &files).is_empty());
        // However many match, one favorite reads a bounded number of files.
        let many: Vec<PhotoFile> = (0..50).map(|n| at(&format!("/m/{n}.jpg"), 100)).collect();
        assert_eq!(relink_candidates(&lost, &many).len(), RELINK_PER_FAVORITE);
    }
}
