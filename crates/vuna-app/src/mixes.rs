//! Home's mix list suggestions: groups of videos whose file names share a word, found from what
//! the library already knows (names and folders, see `vuna_library::mixes`). Nothing is stored
//! until the user saves one as a playlist, and no folder is listed: the only files looked at
//! are the few of a suggestion that is about to be shown.

use crate::home::{NotInterested, VideoEntry, known_entries};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use vuna_core::MediaId;
use vuna_library::mixes::{self, MIN_FILES, MixFile};
use vuna_library::{KnownMedia, Library};

/// Pictures shown with a suggestion.
pub const SAMPLES: usize = 3;
/// How many times a suggestion is worked out again after files that are gone were left out.
const ROUNDS: usize = 3;

/// One suggestion on Home.
#[derive(Clone, Debug, Default)]
pub struct MixSuggestion {
    /// The word in lower case: what "don't suggest" remembers.
    pub key: String,
    /// The word as the file names spell it, which also names the playlist when it is saved.
    pub label: String,
    /// Every video of the group, in folder and name order.
    pub videos: Vec<(MediaId, PathBuf)>,
    /// A few of them for the pictures.
    pub samples: Vec<VideoEntry>,
}

/// The suggestions for Home. Blocking: reads the database, and looks at the files of the groups
/// it is about to show (not on a removable volume the user did not add, D-084).
pub fn build(
    lib: &Library,
    hidden: &NotInterested,
    opted: &[PathBuf],
    dismissed: &BTreeSet<String>,
) -> Vec<MixSuggestion> {
    let known: Vec<KnownMedia> = lib
        .known_videos()
        .unwrap_or_default()
        .into_iter()
        .filter(|k| {
            !hidden.has_media(&k.media) && crate::volumes::auto_scan_allowed(&k.path, opted)
        })
        .collect();
    // A group already saved under its word is not offered again.
    let mut dismissed = dismissed.clone();
    dismissed.extend(
        lib.playlists()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.name.trim().to_lowercase()),
    );
    pick(known, &dismissed, |p| p.is_file())
        .into_iter()
        .map(|(mix, members)| suggestion(lib, mix, members))
        .collect()
}

/// The groups to offer, each with its videos. A group with fewer than [`MIN_FILES`] videos that
/// `exists` finds is dropped and the next best takes its place (the files that are gone are
/// left out of the next round, so the answer does not depend on how often this is asked).
fn pick(
    mut known: Vec<KnownMedia>,
    dismissed: &BTreeSet<String>,
    exists: impl Fn(&Path) -> bool,
) -> Vec<(mixes::Mix, Vec<KnownMedia>)> {
    let mut found = Vec::new();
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
        let groups = mixes::suggest(&files, dismissed);
        let mut gone: BTreeSet<usize> = BTreeSet::new();
        found = Vec::new();
        for mix in groups {
            let (here, missing): (Vec<usize>, Vec<usize>) =
                mix.members.iter().partition(|&&i| exists(&known[i].path));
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

fn suggestion(lib: &Library, mix: mixes::Mix, members: Vec<KnownMedia>) -> MixSuggestion {
    let cached = |k: &KnownMedia| {
        let at = crate::thumbs::pick_time(k.thumbnail_time, k.duration);
        crate::thumbs::path_for(&k.media, at).is_some_and(|p| p.is_file())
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
    let samples = known_entries(lib, chosen.iter().map(|&i| members[i].clone()).collect());
    MixSuggestion {
        key: mix.key,
        label: mix.label,
        videos: members.into_iter().map(|k| (k.media, k.path)).collect(),
        samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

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
                    format!(
                        "{}.mp4",
                        "abcdefghijkl".chars().nth(i).unwrap().to_string().repeat(3)
                            + &n.to_string()
                    )
                };
                out.push(known(n as u128, &format!("{dir}/{name}")));
            }
        }
        out
    }

    #[test]
    fn a_group_is_offered_with_its_videos() {
        let picked = pick(library(), &BTreeSet::new(), |_| true);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].0.label, "Alpine");
        assert_eq!(picked[0].1.len(), 8);
    }

    #[test]
    fn a_group_with_too_few_files_left_gives_way_to_nothing_else_here() {
        // Four of the eight files are gone: the group has 4 videos left and is dropped.
        let gone: HashSet<PathBuf> = library()
            .into_iter()
            .filter(|k| k.path.to_string_lossy().contains("Alpine"))
            .step_by(2)
            .map(|k| k.path)
            .collect();
        let picked = pick(library(), &BTreeSet::new(), |p| !gone.contains(p));
        assert!(picked.is_empty());
    }

    #[test]
    fn dismissed_words_are_not_offered() {
        let dismissed: BTreeSet<String> = ["alpine".to_owned()].into();
        assert!(pick(library(), &dismissed, |_| true).is_empty());
    }
}
