//! What kind of media a path is. `MediaKind::of` is the one place that decides it (D-083,
//! D-105); the extension tables it reads live in `vuna_core::kinds`. Everything else, such as
//! folder listings, search, the duplicate walk, the watcher, drops, rename and the open dialog,
//! asks through `is_media_file` or `MediaKind::of`.

use super::file_name;
use std::path::Path;
use vuna_core::kinds::{self, KindFacts};

/// A kind of media vuna lists. Photos and music will join (Video, Image, Audio, D-083), each
/// with its own extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    /// Has no extensions yet (phase 3a of docs/ja/photo-design.md), so no path is one.
    #[allow(dead_code)]
    Image,
    /// Stands in for a further kind in tests.
    #[cfg(test)]
    Probe,
}

impl MediaKind {
    /// The kind of the file at `path`, going by its extension (and, for a `.mod` file, by its
    /// first bytes).
    pub fn of(path: &Path) -> Option<MediaKind> {
        // macOS writes "._name" beside every file it copies to exFAT and FAT volumes: a small
        // metadata record that only looks like the media (D-084).
        if file_name(path).starts_with("._") {
            return None;
        }
        let ext = path.extension()?.to_str()?;
        #[cfg(test)]
        if ext.eq_ignore_ascii_case("probe") {
            return Some(MediaKind::Probe);
        }
        let kind = MediaKind::real()
            .into_iter()
            .find(|k| lists(k.facts(), ext))?;
        if kind == MediaKind::Video && ext.eq_ignore_ascii_case("mod") && !starts_like_mpeg(path) {
            return None;
        }
        Some(kind)
    }

    /// The kinds that have a table in `vuna_core::kinds`.
    fn real() -> [MediaKind; 2] {
        [MediaKind::Video, MediaKind::Image]
    }

    fn facts(self) -> &'static KindFacts {
        match self {
            MediaKind::Video => &kinds::VIDEO,
            MediaKind::Image => &kinds::IMAGE,
            #[cfg(test)]
            MediaKind::Probe => &PROBE,
        }
    }

    fn bit(self) -> u8 {
        match self {
            MediaKind::Video => 1,
            MediaKind::Image => 2,
            #[cfg(test)]
            MediaKind::Probe => 4,
        }
    }
}

#[cfg(test)]
const PROBE: KindFacts = KindFacts {
    name: "probe",
    extensions: &["probe"],
    mime_types: &[],
};

fn lists(facts: &KindFacts, ext: &str) -> bool {
    facts.extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// `mod` is also a tracker-music format, so for that one extension the file's first bytes must
/// be an MPEG start code (JVC and Panasonic camcorders write MPEG-2 program streams); a tracker
/// module starts with its song title. Every other extension is decided by the name alone,
/// which costs no file access.
fn starts_like_mpeg(path: &Path) -> bool {
    let mut head = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok()
        && head[..3] == [0, 0, 1]
        && head[3] >= 0xB0
}

/// A set of media kinds: what a view asks for (all media, videos only, ...) and what a folder
/// was found to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaKinds(u8);

impl MediaKinds {
    pub const NONE: MediaKinds = MediaKinds(0);
    pub const VIDEO: MediaKinds = MediaKinds(1);
    #[allow(dead_code)]
    pub const IMAGE: MediaKinds = MediaKinds(2);
    /// What the "all media" view shows: video and photos, but not music, which is a scope of
    /// its own (D-083).
    #[allow(dead_code)]
    pub const ALL_VISUAL: MediaKinds = MediaKinds(1 | 2);

    pub fn of(kind: MediaKind) -> MediaKinds {
        MediaKinds(kind.bit())
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn union(self, other: MediaKinds) -> MediaKinds {
        MediaKinds(self.0 | other.0)
    }

    /// The two sets share a kind.
    pub fn overlaps(self, other: MediaKinds) -> bool {
        self.0 & other.0 != 0
    }

    /// The extensions of these kinds, for a file dialog's filter.
    pub fn extensions(self) -> Vec<&'static str> {
        MediaKind::real()
            .into_iter()
            .filter(|k| self.overlaps(MediaKinds::of(*k)))
            .flat_map(|k| k.facts().extensions.iter().copied())
            .collect()
    }
}

/// The kinds the view being shown asks for. Today every view is about videos; a view for
/// photos, or for all media, will answer here (per browse tab), and everything that lists or
/// hides folders takes the answer as a parameter.
pub fn active_media_kinds() -> MediaKinds {
    MediaKinds::VIDEO
}

/// Whether `path` is a file of one of `kinds`: the one place that says what "media" is.
/// Folders without media (D-081) go through it too.
pub fn is_media_file(path: &Path, kinds: MediaKinds) -> bool {
    MediaKind::of(path).is_some_and(|k| kinds.overlaps(MediaKinds::of(k)))
}

/// Whether `path` is a video. For the places that mean video whatever view is open: playlists
/// (they hold videos only) and the duplicate finder and search while they only know videos.
/// Anything that follows the view asks `is_media_file` with `active_media_kinds()`.
pub fn is_video_file(path: &Path) -> bool {
    is_media_file(path, MediaKinds::VIDEO)
}

/// Whether `ext` (no dot, any case) is an extension of any media kind. A rename that types
/// one keeps it instead of appending the old one.
pub fn is_media_extension(ext: &str) -> bool {
    kinds::ALL.iter().any(|k| lists(k, ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str) -> Option<MediaKind> {
        MediaKind::of(Path::new(name))
    }

    #[test]
    fn kind_of_a_name() {
        let video = Some(MediaKind::Video);
        for name in [
            "a.mp4",
            "A.MP4",
            "/x/y/Clip.MkV",
            "00001.MTS",
            "a b.webm",
            "a.b.c.mov",
            "x.mp4.mp4",
            ".mp4.mkv",
        ] {
            assert_eq!(kind(name), video, "{name}");
        }
        for name in [
            "",
            "mp4",
            "noext",
            "a.",
            ".mp4",
            ".hidden",
            "a.txt",
            "a.jpg",
            "a.mp3",
            "a.srt",
            // Partial downloads and backups keep the real name in front of another extension.
            "a.mp4.crdownload",
            "a.mkv.part",
            "a.mp4~",
            "a.mp4 ",
            // macOS metadata records (D-084).
            "._a.mp4",
            "/x/._a.mkv",
        ] {
            assert_eq!(kind(name), None, "{name:?}");
        }
    }

    #[test]
    fn mod_files_are_videos_only_when_they_start_like_mpeg() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let camcorder = write("MOV001.MOD", &[0, 0, 1, 0xBA, 0x44, 0, 4, 0]);
        let tracker = write("song.mod", b"my cool tune\0\0\0\0\0\0\0\0");
        let tiny = write("tiny.mod", &[0, 0]);
        assert!(is_video_file(&camcorder));
        assert!(!is_video_file(&tracker));
        assert!(!is_video_file(&tiny));
        assert!(!is_video_file(&dir.path().join("missing.mod")));
        // Other extensions are decided by the name alone, in any case.
        assert!(is_video_file(&dir.path().join("00001.MTS")));
        assert!(!is_video_file(&dir.path().join("notes.txt")));
    }

    #[test]
    fn video_extension_list_covers_camcorders_and_not_the_neighbours() {
        let videos = MediaKinds::VIDEO.extensions();
        // AVCHD, HDV, DV, XAVC S, JVC and Panasonic, MXF and the containers around them.
        for e in [
            "mts", "m2ts", "m2t", "dv", "mod", "tod", "mxf", "3g2", "asf", "f4v", "mp4",
        ] {
            assert!(videos.contains(&e), "{e} is missing");
        }
        // Audio, images and things people keep next to their videos are not videos.
        for e in ["mp3", "flac", "jpg", "png", "srt", "txt", "wtv", "y4m"] {
            assert!(!videos.contains(&e), "{e} must not be listed");
            assert!(!is_media_extension(e), "{e} is not media yet");
        }
        assert!(is_media_extension("MKV"));
    }

    #[test]
    fn images_have_no_extensions_before_phase_3a() {
        // Nothing is an image yet, so nothing changes for the user; the day the list is
        // filled, `.jpg` becomes `Image` and stays out of `VIDEO`.
        assert_eq!(kinds::IMAGE.extensions.len(), kinds::IMAGE_EXTENSIONS.len());
        if kinds::IMAGE_EXTENSIONS.is_empty() {
            assert_eq!(kind("a.jpg"), None);
        }
        for e in kinds::IMAGE_EXTENSIONS {
            let name = format!("a.{e}");
            assert_eq!(kind(&name), Some(MediaKind::Image));
            assert!(!is_media_file(Path::new(&name), MediaKinds::VIDEO));
            assert!(is_media_file(Path::new(&name), MediaKinds::ALL_VISUAL));
        }
        assert!(MediaKinds::ALL_VISUAL.overlaps(MediaKinds::VIDEO));
        assert!(MediaKinds::ALL_VISUAL.overlaps(MediaKinds::IMAGE));
        assert!(!MediaKinds::VIDEO.overlaps(MediaKinds::IMAGE));
        assert!(MediaKinds::IMAGE.extensions().is_empty());
    }

    #[test]
    fn the_test_kind_is_a_kind_of_its_own() {
        let p = MediaKinds::of(MediaKind::Probe);
        assert_eq!(kind("a.probe"), Some(MediaKind::Probe));
        assert!(is_media_file(Path::new("a.PROBE"), p));
        assert!(!is_media_file(Path::new("a.probe"), MediaKinds::VIDEO));
        assert!(!is_media_file(Path::new("a.probe"), MediaKinds::ALL_VISUAL));
    }
}
