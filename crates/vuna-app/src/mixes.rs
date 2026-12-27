//! The mix list suggestions, on Home and on the mix list page: groups of videos whose file names
//! share a word (see `vuna_library::mixes`). The names come from what the library knows and from
//! a listing of the folders the user added (names only, see `scan`), so videos never opened are
//! in too. Nothing is stored until the user saves one as a playlist, and no file is opened: the
//! only files looked at are the few of a suggestion that is about to be shown.

mod scan;

use crate::home::{NotInterested, VideoEntry, file_entry, known_entries};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vuna_core::MediaId;
use vuna_library::mixes::{self, MIN_FILES, MixFile};
use vuna_library::{KnownMedia, Library};

/// Pictures shown with a suggestion.
pub const SAMPLES: usize = 3;
/// How many suggestions Home shows in its row at most.
pub const HOME_SHOWN: usize = 3;
/// How many Home reads: one more than it shows, so it knows whether there is more to see.
pub const HOME_READ: usize = HOME_SHOWN + 1;
/// How many times a suggestion is worked out again after files that are gone were left out.
const ROUNDS: usize = 3;
/// How long listing the folders may take before the names found so far are used.
const SCAN_TIME: Duration = Duration::from_secs(4);
/// How strongly the score weighs in Home's few: the best come up most of the time.
pub const HOME_SHARPNESS: f64 = 3.0;
/// The mix list page lets lesser groups come early too, to be found.
pub const PAGE_SHARPNESS: f64 = 1.0;

/// How a view picks from the pool: the seed stays the same while the page stays on screen, so
/// nothing moves when its pictures arrive.
#[derive(Clone, Debug, Default)]
pub struct Order {
    pub seed: u64,
    pub sharpness: f64,
    /// The words of the set Home showed before this visit.
    pub last: Vec<String>,
}

/// One video of a suggestion: a file, and what the library knows of it if it has seen it.
#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub known: Option<KnownMedia>,
}

/// One suggestion on Home.
#[derive(Clone, Debug, Default)]
pub struct MixSuggestion {
    /// The word in lower case: what "don't suggest" remembers.
    pub key: String,
    /// The word as the file names spell it, which also names the playlist when it is saved.
    pub label: String,
    /// Every video of the group, in folder and name order.
    pub videos: Vec<PathBuf>,
    /// What the library knows of each of `videos`, in the same order.
    pub known: Vec<Option<KnownMedia>>,
    /// A few of them for the pictures.
    pub samples: Vec<VideoEntry>,
}

/// The first `limit` suggestions in the order of `order`. Blocking: reads the database, lists
/// the added folders and looks at the files of the groups it is about to show (not on a
/// removable volume the user did not add, D-084).
pub fn build(
    lib: &Library,
    hidden: &NotInterested,
    opted: &[PathBuf],
    dismissed: &BTreeSet<String>,
    limit: usize,
    order: &Order,
) -> Vec<MixSuggestion> {
    let known: Vec<KnownMedia> = lib
        .known_videos()
        .unwrap_or_default()
        .into_iter()
        .filter(|k| {
            !hidden.has_media(&k.media) && crate::volumes::auto_scan_allowed(&k.path, opted)
        })
        .collect();
    let items = with_unseen(known, hidden, opted);
    // A group already saved under its word is not offered again.
    let mut dismissed = dismissed.clone();
    dismissed.extend(
        lib.playlists()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name.trim().to_lowercase()),
    );
    pick(
        items,
        &dismissed,
        limit,
        order,
        |p| p.is_file(),
        |p| {
            if vuna_core::cloud::is_placeholder(p) {
                return None;
            }
            let _reading = crate::volumes::read_guard(p);
            match vuna_library::fingerprint(p) {
                Ok(id) if !hidden.has_media(&id) => Some(id),
                _ => None,
            }
        },
    )
    .into_iter()
    .map(|(mix, members)| suggestion(lib, mix, members))
    .collect()
}

/// `known` and the videos found in the added folders that it does not hold, once each. The
/// folders of the known videos are listed too, without going below them.
fn with_unseen(known: Vec<KnownMedia>, hidden: &NotInterested, opted: &[PathBuf]) -> Vec<Item> {
    let mut roots: Vec<scan::Root> = opted
        .iter()
        .map(|dir| scan::Root {
            dir: dir.clone(),
            depth: scan::MAX_DEPTH,
        })
        .collect();
    let mut beside: BTreeSet<PathBuf> = BTreeSet::new();
    for k in &known {
        if let Some(dir) = k.path.parent() {
            beside.insert(dir.to_path_buf());
        }
    }
    roots.extend(beside.into_iter().map(|dir| scan::Root { dir, depth: 0 }));
    let found = scan::videos(
        &roots,
        |dir| crate::volumes::auto_scan_allowed(dir, opted),
        Instant::now() + SCAN_TIME,
    );
    merge(known, found, |p| hidden.has_path(p))
}

/// The known videos, then the found files that are not among them and not marked.
fn merge(known: Vec<KnownMedia>, found: Vec<PathBuf>, marked: impl Fn(&Path) -> bool) -> Vec<Item> {
    let mut seen: std::collections::HashSet<PathBuf> =
        known.iter().map(|k| k.path.clone()).collect();
    let mut items: Vec<Item> = known
        .into_iter()
        .map(|k| Item {
            path: k.path.clone(),
            known: Some(k),
        })
        .collect();
    for path in found {
        if !marked(&path) && seen.insert(path.clone()) {
            items.push(Item { path, known: None });
        }
    }
    items
}

/// The groups to offer, each with its videos, in the order of `order`, the first `limit` of them. A
/// group with fewer than [`MIN_FILES`] videos that `exists` finds is dropped and the next one
/// takes its place (the files that are gone are left out of the next round, so the answer does
/// not depend on how often this is asked). Only the groups that are to be shown have their
/// files looked at.
fn pick(
    mut known: Vec<Item>,
    dismissed: &BTreeSet<String>,
    limit: usize,
    order: &Order,
    exists: impl Fn(&Path) -> bool,
    identify: impl Fn(&Path) -> Option<MediaId>,
) -> Vec<(mixes::Mix, Vec<Item>)> {
    let mut found = Vec::new();
    let mut identified: HashMap<PathBuf, Option<MediaId>> = HashMap::new();
    for _ in 0..ROUNDS {
        let names: Vec<(String, String)> = known
            .iter()
            .map(|k| {
                (
                    k.path
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    k.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            })
            .collect();
        let files: Vec<MixFile<'_>> = names
            .iter()
            .map(|(folder, name)| MixFile { folder, name })
            .collect();
        let groups = mixes::rotate(
            mixes::suggest(&files, dismissed),
            order.seed,
            order.sharpness,
            &order.last,
        );
        let mut gone: BTreeSet<usize> = BTreeSet::new();
        found = Vec::new();
        for mix in groups {
            if found.len() == limit {
                break;
            }
            let (present, mut missing): (Vec<usize>, Vec<usize>) =
                mix.members.iter().partition(|&&i| exists(&known[i].path));
            // The same content under two paths is one video, and a file that cannot be read
            // or is marked is not one: what the group shows is what saving and playing take.
            let mut ids: HashSet<MediaId> = HashSet::new();
            let mut here = Vec::with_capacity(present.len());
            for i in present {
                let id = match &known[i].known {
                    Some(k) => Some(k.media.clone()),
                    None => identified
                        .entry(known[i].path.clone())
                        .or_insert_with_key(|p| identify(p))
                        .clone(),
                };
                match id {
                    Some(id) if ids.insert(id.clone()) => here.push(i),
                    _ => missing.push(i),
                }
            }
            gone.extend(missing);
            if gone.is_empty() || here.len() >= MIN_FILES {
                let videos = here.iter().map(|&i| known[i].clone()).collect();
                found.push((mix, videos));
            }
        }
        if gone.is_empty() {
            return found;
        }
        // Not every group could be stood by: leave the missing files out and ask again.
        let mut index = 0;
        known.retain(|_| {
            index += 1;
            !gone.contains(&(index - 1))
        });
    }
    found
}

/// Every video of `mix` as a card entry, one for each of `mix.videos` in the same order, so the
/// page of a suggestion lists exactly what its card counts and what saving and playing take.
pub fn entries(lib: &Library, mix: &MixSuggestion) -> Vec<VideoEntry> {
    mix.videos
        .iter()
        .zip(&mix.known)
        .map(|(path, known)| {
            known
                .as_ref()
                .and_then(|k| known_entries(lib, vec![k.clone()]).pop())
                .unwrap_or_else(|| file_entry(path))
        })
        .collect()
}

fn suggestion(lib: &Library, mix: mixes::Mix, members: Vec<Item>) -> MixSuggestion {
    let cached = |item: &Item| {
        item.known.as_ref().is_some_and(|k| {
            let at = crate::thumbs::pick_time(k.thumbnail_time, k.duration);
            crate::thumbs::path_for(&k.media, at).is_some_and(|p| p.is_file())
        })
    };
    // The videos that already have a picture first, so the strip is not blank while the others
    // wait for theirs; shown in the group's own order.
    let mut chosen: Vec<usize> = (0..members.len())
        .filter(|&i| cached(&members[i]))
        .collect();
    chosen.truncate(SAMPLES);
    for i in 0..members.len() {
        if chosen.len() == SAMPLES {
            break;
        }
        if !chosen.contains(&i) {
            chosen.push(i);
        }
    }
    chosen.sort_unstable();
    let samples = chosen
        .iter()
        .filter_map(|&i| match &members[i].known {
            Some(k) => known_entries(lib, vec![k.clone()]).pop(),
            None => Some(file_entry(&members[i].path)),
        })
        .collect();
    MixSuggestion {
        key: mix.key,
        label: mix.label,
        videos: members.iter().map(|m| m.path.clone()).collect(),
        known: members.into_iter().map(|m| m.known).collect(),
        samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use vuna_core::MediaId;

    fn known(n: u128, path: &str) -> KnownMedia {
        KnownMedia {
            media: MediaId::v1(1, n),
            path: PathBuf::from(path),
            title: String::new(),
            duration: None,
            last_opened: 0,
            thumbnail_time: None,
            kind: vuna_library::StoredKind::Video,
        }
    }

    /// Every path its own content.
    fn ident(p: &Path) -> Option<MediaId> {
        Some(MediaId::v1(
            2,
            p.to_string_lossy()
                .bytes()
                .fold(7u128, |h, b| h.wrapping_mul(131).wrapping_add(b as u128)),
        ))
    }

    fn items(known: Vec<KnownMedia>) -> Vec<Item> {
        known
            .into_iter()
            .map(|k| Item {
                path: k.path.clone(),
                known: Some(k),
            })
            .collect()
    }

    fn order() -> Order {
        Order {
            seed: 1,
            sharpness: 1.0,
            last: Vec::new(),
        }
    }

    /// Eight "Alpine" videos in four folders, among filler.
    fn library() -> Vec<KnownMedia> {
        let mut out = Vec::new();
        let mut n = 0;
        for dir in ["/v/a", "/v/b", "/v/c", "/v/d"] {
            for i in 0..12 {
                n += 1;
                let name = if i < 2 {
                    format!("Alpine {i} {}.mp4", "x".repeat(i + 1) + &n.to_string())
                } else {
                    // A made-up word nobody else shares.
                    let word: String = (0..4)
                        .map(|k| (b'a' + ((n / 26usize.pow(k)) % 26) as u8) as char)
                        .collect();
                    format!("q{word}.mp4")
                };
                out.push(known(n as u128, &format!("{dir}/{name}")));
            }
        }
        out
    }

    #[test]
    fn a_group_is_offered_with_its_videos() {
        let picked = pick(
            items(library()),
            &BTreeSet::new(),
            10,
            &order(),
            |_| true,
            ident,
        );
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].0.label, "Alpine");
        assert_eq!(picked[0].1.len(), 8);
    }

    #[test]
    fn a_group_with_too_few_files_left_gives_way_to_nothing_else_here() {
        // Five of the eight files are gone: the group has 3 videos left and is dropped.
        let gone: HashSet<PathBuf> = library()
            .into_iter()
            .filter(|k| k.path.to_string_lossy().contains("Alpine"))
            .take(5)
            .map(|k| k.path)
            .collect();
        let picked = pick(
            items(library()),
            &BTreeSet::new(),
            10,
            &order(),
            |p| !gone.contains(p),
            ident,
        );
        assert!(picked.is_empty());
    }

    #[test]
    fn four_files_left_are_still_a_group() {
        let gone: HashSet<PathBuf> = library()
            .into_iter()
            .filter(|k| k.path.to_string_lossy().contains("Alpine"))
            .step_by(2)
            .map(|k| k.path)
            .collect();
        let picked = pick(
            items(library()),
            &BTreeSet::new(),
            10,
            &order(),
            |p| !gone.contains(p),
            ident,
        );
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].1.len(), 4);
    }

    #[test]
    fn only_the_groups_that_are_shown_have_their_files_looked_at() {
        let mut known = library();
        for k in &mut known {
            let name = k.path.file_name().unwrap().to_string_lossy().into_owned();
            if let Some(rest) = name.strip_prefix("Alpine 1") {
                k.path = k.path.with_file_name(format!("Beacon 1{rest}"));
            }
        }
        let looked = std::cell::Cell::new(0);
        let count = |_: &Path| {
            looked.set(looked.get() + 1);
            true
        };
        let one = pick(
            items(known.clone()),
            &BTreeSet::new(),
            1,
            &order(),
            count,
            ident,
        );
        assert_eq!(one.len(), 1);
        assert_eq!(looked.get(), 4);
        let both = pick(items(known), &BTreeSet::new(), 5, &order(), |_| true, ident);
        assert_eq!(both.len(), 2);
    }

    #[test]
    fn dismissed_words_are_not_offered() {
        let dismissed: BTreeSet<String> = ["alpine".to_owned()].into();
        assert!(pick(items(library()), &dismissed, 10, &order(), |_| true, ident).is_empty());
    }

    #[test]
    fn found_files_join_the_known_ones_once_and_marked_ones_stay_out() {
        let known = vec![known(1, "/v/a/one.mp4")];
        let found = vec![
            PathBuf::from("/v/a/one.mp4"),
            PathBuf::from("/v/a/two.mp4"),
            PathBuf::from("/v/a/three.mp4"),
            PathBuf::from("/v/a/two.mp4"),
        ];
        let merged = merge(known, found, |p| p.ends_with("three.mp4"));
        let names: Vec<_> = merged.iter().map(|i| i.path.clone()).collect();
        assert_eq!(
            names,
            [Path::new("/v/a/one.mp4"), Path::new("/v/a/two.mp4")]
        );
        assert!(merged[0].known.is_some() && merged[1].known.is_none());
    }

    #[test]
    fn videos_never_opened_make_a_group_too() {
        let mut all = items(library());
        for item in &mut all {
            item.known = None;
        }
        let picked = pick(all, &BTreeSet::new(), 10, &order(), |_| true, ident);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].1.len(), 8);
    }

    #[test]
    fn the_same_content_at_two_paths_counts_once_and_the_group_matches_what_is_saved() {
        // Two of the eight are copies of others, found by listing (never opened).
        let mut all = items(library());
        for item in &mut all {
            if item.path.to_string_lossy().contains("Alpine") {
                item.known = None;
            }
        }
        let same = |p: &Path| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            if name.starts_with("Alpine 0") {
                Some(MediaId::v1(3, 0))
            } else {
                ident(p)
            }
        };
        let picked = pick(all, &BTreeSet::new(), 10, &order(), |_| true, same);
        assert_eq!(picked.len(), 1);
        // Four "Alpine 0" files are one video, plus four "Alpine 1".
        assert_eq!(picked[0].1.len(), 5);
        let ids: HashSet<_> = picked[0].1.iter().filter_map(|i| same(&i.path)).collect();
        assert_eq!(ids.len(), picked[0].1.len());
    }

    #[test]
    fn a_known_video_and_a_listed_copy_of_it_are_one() {
        let mut all = items(library());
        let copy = all
            .iter()
            .find(|i| i.path.to_string_lossy().contains("Alpine 0"))
            .map(|i| (i.path.with_file_name("Alpine 0 copy.mp4"), i.known.clone()))
            .unwrap();
        let media = copy.1.unwrap().media;
        all.push(Item {
            path: copy.0,
            known: None,
        });
        let own = media.clone();
        let picked = pick(
            all,
            &BTreeSet::new(),
            10,
            &order(),
            |_| true,
            move |p| {
                if p.ends_with("Alpine 0 copy.mp4") {
                    Some(own.clone())
                } else {
                    ident(p)
                }
            },
        );
        assert_eq!(picked[0].1.len(), 8);
    }

    #[test]
    fn unreadable_or_marked_files_are_left_out() {
        let mut all = items(library());
        for item in &mut all {
            item.known = None;
        }
        let picked = pick(
            all,
            &BTreeSet::new(),
            10,
            &order(),
            |_| true,
            |p| {
                if p.to_string_lossy().contains("Alpine 1") {
                    None
                } else {
                    ident(p)
                }
            },
        );
        // Four "Alpine 0" files are left: still a group, and only those.
        assert_eq!(picked[0].1.len(), 4);
    }

    #[test]
    fn the_card_the_page_and_the_saved_playlist_hold_the_same_videos() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let mut dirs = Vec::new();
        let mut n = 0u8;
        for d in ["a", "b", "c"] {
            let dir = root.join(d);
            std::fs::create_dir(&dir).unwrap();
            for _ in 0..3 {
                n += 1;
                // Distinct content for each, so each is its own video.
                std::fs::write(
                    dir.join(format!("Alpine trail {n}.mp4")),
                    vec![n; 2048 + n as usize],
                )
                .unwrap();
            }
            dirs.push(dir);
        }
        // A second copy of one video under another name in another folder.
        std::fs::copy(
            dirs[1].join("Alpine trail 4.mp4"),
            dirs[0].join("Alpine trail 4 copy.mp4"),
        )
        .unwrap();
        let lib = Library::open(&root.join("library.sqlite3")).unwrap();
        let hidden = NotInterested::load(&lib);
        let order = Order {
            seed: 1,
            sharpness: 1.0,
            last: Vec::new(),
        };
        let built = build(&lib, &hidden, &dirs, &BTreeSet::new(), 10, &order);
        assert_eq!(built.len(), 1);
        let card = &built[0];
        // Ten files, nine videos: the card counts nine.
        assert_eq!(card.videos.len(), 9);
        // The page lists what the card counts, and saving would add as many.
        assert_eq!(entries(&lib, card).len(), card.videos.len());
        let saved: HashSet<MediaId> = card
            .videos
            .iter()
            .map(|p| vuna_library::fingerprint(p).unwrap())
            .collect();
        assert_eq!(saved.len(), card.videos.len());
    }
}
