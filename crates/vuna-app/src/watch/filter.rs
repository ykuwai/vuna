//! Which file system events matter, and for which paths.
//!
//! Pure functions over `notify` events. An event only says "something happened at this path";
//! what really happened is found out by looking at the path after the events have settled
//! (see `Watcher`), so the kinds are used only to throw away what can never matter.

use crate::folder::media_tree::is_system_folder;
use notify::event::{AccessKind, AccessMode, CreateKind, Flag, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventKind};
use std::path::{Path, PathBuf};

/// What an event says about a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    /// Created, removed or renamed away: look at it once things are quiet.
    Touched,
    /// Written and closed, or renamed into place: it is complete as it is.
    Finished,
}

/// What to do with one event.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Ignore,
    /// Events were lost (the kernel's queue overflowed): what is known can no longer be trusted.
    Rescan,
    Paths(Vec<(PathBuf, Hint)>),
}

/// File name endings of downloads and copies that are not finished: browsers, download
/// managers and muxers write these and rename the file to its final name when it is done.
const PARTIAL: &[&str] = &[
    "crdownload",
    "part",
    "partial",
    "tmp",
    "temp",
    "download",
    "opdownload",
    "unconfirmed",
    "aria2",
    "!ut",
    "filepart",
];

/// Whether `path` is named like a download or copy still in progress: `x.mp4.crdownload`,
/// `x.mp4.part`, and also `x.temp.mp4`, which is how a muxer names its output until it is done.
pub fn is_partial_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let name = name.to_lowercase();
    let mut parts = name.rsplit('.');
    let last = parts.next().unwrap_or_default();
    let before = parts.next();
    // "x.mp4.part": the last part says so. "x.temp.mp4": the one before the extension does,
    // but only for the names a muxer uses for its output (a real "x.part.mp4" is a name).
    before.is_some() && PARTIAL.contains(&last)
        || before.is_some_and(|b| matches!(b, "temp" | "tmp") && parts.next().is_some())
}

/// Whether `path` lies in a hidden folder or one of the system folders below the watched `root`
/// that holds it, or is hidden itself. These are never indexed, so their events are noise (the
/// kernel backends do not even watch them, but the recursive backends of macOS and Windows do).
pub fn is_excluded(path: &Path, roots: &[PathBuf]) -> bool {
    let rel = roots
        .iter()
        .filter(|r| path.starts_with(r))
        .max_by_key(|r| r.components().count())
        .and_then(|r| path.strip_prefix(r).ok())
        .unwrap_or(path);
    // A system folder name only counts for a folder: the last component may be a file.
    let count = rel.components().count();
    rel.components().enumerate().any(|(i, c)| {
        let name = c.as_os_str().to_string_lossy();
        name.starts_with('.') || (i + 1 < count && is_system_folder(&name))
    })
}

/// Whether `path` is named like an audio file (a song, a podcast, an audiobook).
fn is_audio(path: &Path) -> bool {
    crate::folder::MediaKind::of(path) == Some(crate::folder::MediaKind::Audio)
}

/// Sorts one event. `is_media` says whether a file name is one the search index lists (by name
/// only, no file access); `roots` are the watched folders (see [`is_excluded`]).
pub fn classify(event: &Event, is_media: &dyn Fn(&Path) -> bool, roots: &[PathBuf]) -> Verdict {
    if matches!(event.flag(), Some(Flag::Rescan)) {
        return Verdict::Rescan;
    }
    // For a file that is known to be a file: only media files matter. A folder (or a path whose
    // kind the backend does not say) always matters, because it changes what is watched.
    let file_only = |p: &Path| is_media(p) && !is_partial_name(p);
    let mut out: Vec<(PathBuf, Hint)> = Vec::new();
    let mut take = |path: &PathBuf, hint: Hint, known_file: bool| {
        if is_excluded(path, roots) {
            return;
        }
        if known_file && !file_only(path) {
            return;
        }
        // A partial name can only be a file in progress (or one that has just gone).
        if is_partial_name(path) {
            return;
        }
        out.push((path.clone(), hint));
    };
    match &event.kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => {
            for p in &event.paths {
                take(p, Hint::Finished, true);
            }
        }
        // A song written over where it is (its tags edited, or a copy over it) is read into
        // the music library again: macOS and Windows never say that a file was closed after
        // writing, so the write itself is the only sign. It is looked at once the size check
        // says it is still.
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) => {
            for p in event.paths.iter().filter(|p| is_audio(p)) {
                take(p, Hint::Touched, true);
            }
        }
        // Opens, reads, attribute changes and writes in the middle of other files change
        // nothing that is listed; a file that is growing is looked at again by the size check.
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_)) => {}
        EventKind::Modify(ModifyKind::Name(mode)) => match (mode, event.paths.as_slice()) {
            (RenameMode::From, paths) => {
                for p in paths {
                    take(p, Hint::Touched, false);
                }
            }
            (RenameMode::Both, [from, to]) => {
                take(from, Hint::Touched, false);
                take(to, Hint::Finished, false);
            }
            // To, or a backend that does not say which side: moved into place.
            (_, paths) => {
                for p in paths {
                    take(p, Hint::Finished, false);
                }
            }
        },
        EventKind::Modify(_) => {}
        EventKind::Create(kind) => {
            for p in &event.paths {
                take(p, Hint::Touched, matches!(kind, CreateKind::File));
            }
        }
        EventKind::Remove(kind) => {
            for p in &event.paths {
                take(p, Hint::Touched, matches!(kind, RemoveKind::File));
            }
        }
        EventKind::Any | EventKind::Other => {
            for p in &event.paths {
                take(p, Hint::Touched, false);
            }
        }
    }
    if out.is_empty() {
        Verdict::Ignore
    } else {
        Verdict::Paths(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{DataChange, MetadataKind};

    fn media(p: &Path) -> bool {
        crate::folder::is_video_file(p)
    }

    fn roots() -> Vec<PathBuf> {
        vec![PathBuf::from("/data/Videos")]
    }

    fn ev(kind: EventKind, paths: &[&str]) -> Event {
        let mut e = Event::new(kind);
        for p in paths {
            e = e.add_path(PathBuf::from(p));
        }
        e
    }

    fn run(e: &Event) -> Verdict {
        classify(e, &media, &roots())
    }

    #[test]
    fn partial_names_are_recognised() {
        for name in [
            "a.mp4.crdownload",
            "Unconfirmed 123.crdownload",
            "a.mp4.part",
            "a.MP4.PART",
            "a.mkv.tmp",
            "a.temp.mp4",
            "a.tmp.mkv",
            "a.f137.mp4.part",
            "a.mp4.!ut",
        ] {
            assert!(is_partial_name(Path::new(name)), "{name}");
        }
        for name in [
            "a.mp4",
            "temp.mp4",
            "part.mkv",
            "x.part.mp4",
            "x.download.mp4",
            "my.movie.mp4",
            "tmp",
            ".mp4",
        ] {
            assert!(!is_partial_name(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn hidden_and_system_folders_are_excluded_below_the_root() {
        let r = roots();
        assert!(is_excluded(Path::new("/data/Videos/.cache/a.mp4"), &r));
        assert!(is_excluded(Path::new("/data/Videos/a/.hidden.mp4"), &r));
        assert!(is_excluded(
            Path::new("/data/Videos/$RECYCLE.BIN/a.mp4"),
            &r
        ));
        assert!(!is_excluded(Path::new("/data/Videos/a/b.mp4"), &r));
        // The root itself may live in a hidden folder: only what is below it counts.
        let hidden_root = vec![PathBuf::from("/home/u/.videos")];
        assert!(!is_excluded(
            Path::new("/home/u/.videos/a.mp4"),
            &hidden_root
        ));
    }

    #[test]
    fn a_created_media_file_matters_and_other_files_do_not() {
        let created = ev(EventKind::Create(CreateKind::File), &["/data/Videos/a.mp4"]);
        assert_eq!(
            run(&created),
            Verdict::Paths(vec![("/data/Videos/a.mp4".into(), Hint::Touched)])
        );
        let text = ev(EventKind::Create(CreateKind::File), &["/data/Videos/a.txt"]);
        assert_eq!(run(&text), Verdict::Ignore);
        // A folder always matters (it changes what is watched), whatever its name.
        let dir = ev(
            EventKind::Create(CreateKind::Folder),
            &["/data/Videos/Season 1.5"],
        );
        assert!(matches!(run(&dir), Verdict::Paths(p) if p.len() == 1));
    }

    #[test]
    fn a_new_photo_matters_to_the_watcher_like_a_video() {
        let photo = ev(
            EventKind::Create(CreateKind::File),
            &["/data/Videos/new.JPG"],
        );
        let video = ev(
            EventKind::Create(CreateKind::File),
            &["/data/Videos/new.mp4"],
        );
        let on = |p: &Path| crate::folder::is_media_file(p, crate::folder::active_media_kinds());
        // Photos are media like videos, so a copy into the folder is noticed.
        assert!(matches!(
            classify(&photo, &on, &roots()),
            Verdict::Paths(p) if p.len() == 1
        ));
        assert!(matches!(classify(&video, &on, &roots()), Verdict::Paths(_)));
        // A photo still being written (a camera's transfer, a download) waits for its final name.
        let part = ev(
            EventKind::Create(CreateKind::File),
            &["/data/Videos/new.jpg.part"],
        );
        assert_eq!(classify(&part, &on, &roots()), Verdict::Ignore);
        let renamed = ev(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &["/data/Videos/new.jpg.part", "/data/Videos/new.jpg"],
        );
        assert!(matches!(
            classify(&renamed, &on, &roots()),
            Verdict::Paths(p) if p.iter().any(|(path, _)| path.ends_with("new.jpg"))
        ));
    }

    #[test]
    fn a_new_song_is_media_to_the_watcher() {
        // The folder pages list songs beside the videos and photos (D-083), so a song copied
        // into a watched folder, or removed from it, is noticed like a video; a song still
        // being written waits for its final name.
        let on = super::super::watcher::Settings::default().is_media;
        for name in [
            "/data/Videos/song.mp3",
            "/data/Videos/book.M4B",
            "/data/Videos/a.flac",
        ] {
            let created = ev(EventKind::Create(CreateKind::File), &[name]);
            assert!(
                matches!(classify(&created, &on, &roots()), Verdict::Paths(p) if p.len() == 1),
                "{name}"
            );
            let removed = ev(EventKind::Remove(RemoveKind::File), &[name]);
            assert!(
                matches!(classify(&removed, &on, &roots()), Verdict::Paths(_)),
                "{name}"
            );
        }
        let part = ev(
            EventKind::Create(CreateKind::File),
            &["/data/Videos/song.mp3.part"],
        );
        assert_eq!(classify(&part, &on, &roots()), Verdict::Ignore);
    }

    #[test]
    fn a_song_written_over_in_place_is_looked_at_again_and_a_video_is_not() {
        // macOS and Windows say nothing when a file is closed after writing: a song whose tags
        // were edited where it is would never be read again.
        let on = super::super::watcher::Settings::default().is_media;
        for kind in [
            EventKind::Modify(ModifyKind::Data(DataChange::Content)),
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Modify(ModifyKind::Any),
        ] {
            let song = ev(kind, &["/data/Videos/song.mp3"]);
            assert_eq!(
                classify(&song, &on, &roots()),
                Verdict::Paths(vec![("/data/Videos/song.mp3".into(), Hint::Touched)])
            );
            // Videos and photos still wait for a close, a rename or the size check.
            let video = ev(kind, &["/data/Videos/a.mp4"]);
            assert_eq!(classify(&video, &on, &roots()), Verdict::Ignore);
            // Nor a song still being written under a partial name, or in a hidden folder.
            let part = ev(kind, &["/data/Videos/song.mp3.part"]);
            assert_eq!(classify(&part, &on, &roots()), Verdict::Ignore);
            let hidden = ev(kind, &["/data/Videos/.cache/song.mp3"]);
            assert_eq!(classify(&hidden, &on, &roots()), Verdict::Ignore);
        }
        // Attribute changes stay noise.
        let attrs = ev(
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
            &["/data/Videos/song.mp3"],
        );
        assert_eq!(classify(&attrs, &on, &roots()), Verdict::Ignore);
    }

    #[test]
    fn partial_downloads_are_ignored_and_the_rename_to_the_final_name_is_accepted() {
        let start = ev(
            EventKind::Create(CreateKind::File),
            &["/data/Videos/a.mp4.crdownload"],
        );
        assert_eq!(run(&start), Verdict::Ignore);
        let closed = ev(
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            &["/data/Videos/a.mp4.crdownload"],
        );
        assert_eq!(run(&closed), Verdict::Ignore);
        let rename = ev(
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
            &["/data/Videos/a.mp4.crdownload", "/data/Videos/a.mp4"],
        );
        // Only the final name is of interest, and it is complete as it stands.
        assert_eq!(
            run(&rename),
            Verdict::Paths(vec![("/data/Videos/a.mp4".into(), Hint::Finished)])
        );
        let to = ev(
            EventKind::Modify(ModifyKind::Name(RenameMode::To)),
            &["/data/Videos/a.mp4"],
        );
        assert_eq!(
            run(&to),
            Verdict::Paths(vec![("/data/Videos/a.mp4".into(), Hint::Finished)])
        );
    }

    #[test]
    fn a_closed_media_file_is_finished() {
        let closed = ev(
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            &["/data/Videos/a.mkv"],
        );
        assert_eq!(
            run(&closed),
            Verdict::Paths(vec![("/data/Videos/a.mkv".into(), Hint::Finished)])
        );
    }

    #[test]
    fn writes_reads_and_attribute_changes_are_noise() {
        for kind in [
            EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)),
            EventKind::Access(AccessKind::Open(AccessMode::Any)),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
        ] {
            assert_eq!(run(&ev(kind, &["/data/Videos/a.mp4"])), Verdict::Ignore);
        }
    }

    #[test]
    fn removals_and_renames_away_matter_for_media_and_folders() {
        let gone = ev(EventKind::Remove(RemoveKind::File), &["/data/Videos/a.mp4"]);
        assert!(matches!(run(&gone), Verdict::Paths(_)));
        let other = ev(EventKind::Remove(RemoveKind::File), &["/data/Videos/a.txt"]);
        assert_eq!(run(&other), Verdict::Ignore);
        let dir = ev(
            EventKind::Remove(RemoveKind::Folder),
            &["/data/Videos/Show"],
        );
        assert!(matches!(run(&dir), Verdict::Paths(_)));
        let from = ev(
            EventKind::Modify(ModifyKind::Name(RenameMode::From)),
            &["/data/Videos/Show"],
        );
        assert_eq!(
            run(&from),
            Verdict::Paths(vec![("/data/Videos/Show".into(), Hint::Touched)])
        );
    }

    #[test]
    fn hidden_paths_are_ignored_and_a_lost_queue_asks_for_a_rescan() {
        let hidden = ev(
            EventKind::Create(CreateKind::File),
            &["/data/Videos/.trash/a.mp4"],
        );
        assert_eq!(run(&hidden), Verdict::Ignore);
        let lost = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert_eq!(run(&lost), Verdict::Rescan);
    }
}
