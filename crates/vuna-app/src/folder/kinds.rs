//! What kind of media a path is. `MediaKind::of` is the one place that decides it (D-083,
//! D-105); the extension tables it reads live in `vuna_core::kinds`. Everything else, such as
//! folder listings, search, the duplicate walk, the watcher, drops, rename and the open dialog,
//! asks through `is_media_file` or `MediaKind::of`.

use super::file_name;
use std::path::Path;
use vuna_core::kinds::{self, KindFacts};

/// A kind of media vuna knows (D-083).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    /// A still picture. `MediaKind::of` only goes by the name.
    Image,
    /// Music or spoken audio. A scope of its own: it is never in [`MediaKinds::ALL_VISUAL`], so
    /// search, the duplicates, the watcher and Home do not list it. The music side asks for it
    /// with [`MediaKinds::AUDIO`], and a folder page lists it beside its videos and photos (see
    /// [`MediaKinds::shown_in`]).
    Audio,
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
        if kind == MediaKind::Video
            && (ext.eq_ignore_ascii_case("ts") || ext.eq_ignore_ascii_case("mts"))
            && !could_be_transport_stream(path)
        {
            return None;
        }
        Some(kind)
    }

    /// The kinds that have a table in `vuna_core::kinds`.
    fn real() -> [MediaKind; 3] {
        [MediaKind::Video, MediaKind::Image, MediaKind::Audio]
    }

    /// A video or a photo: what the folder pages and the viewer deal with.
    pub fn is_visual(self) -> bool {
        MediaKinds::ALL_VISUAL.overlaps(MediaKinds::of(self))
    }

    fn facts(self) -> &'static KindFacts {
        match self {
            MediaKind::Video => &kinds::VIDEO,
            MediaKind::Image => &kinds::IMAGE,
            MediaKind::Audio => &kinds::AUDIO,
            #[cfg(test)]
            MediaKind::Probe => &PROBE,
        }
    }

    fn bit(self) -> u8 {
        match self {
            MediaKind::Video => 1,
            MediaKind::Image => 2,
            MediaKind::Audio => 4,
            #[cfg(test)]
            MediaKind::Probe => 8,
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
    if let Some(answer) = cloud_file_is_video(path) {
        return answer;
    }
    let mut head = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok()
        && head[..3] == [0, 0, 1]
        && head[3] >= 0xB0
}

/// A cloud file of an ambiguous name that is not on this computer is judged by its size, not its
/// first bytes: reading those would download it, and a course with its exercises in TypeScript
/// would be downloaded file by file just to be listed. `None` for a file that is here.
fn cloud_file_is_video(path: &Path) -> Option<bool> {
    /// Source files and tracker modules are smaller than this, recordings larger.
    const RECORDING: u64 = 4 << 20;
    vuna_core::cloud::is_placeholder(path)
        .then(|| std::fs::metadata(path).is_ok_and(|m| m.len() >= RECORDING))
}

/// `ts` and `mts` are TypeScript as well as MPEG transport streams (broadcast recordings,
/// AVCHD), so a file of those names that can be read must start like a stream: the sync byte
/// 0x47 every 188 bytes, or every 192 after a 4-byte time code (the Blu-ray and AVCHD form).
/// TypeScript is text and starts otherwise. A file that cannot be read (on a drive that is not
/// there now) keeps what its name says, so a video known from before is not lost.
fn could_be_transport_stream(path: &Path) -> bool {
    use std::io::Read;
    if let Some(answer) = cloud_file_is_video(path) {
        return answer;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return true;
    };
    let mut head = Vec::with_capacity(197);
    if file.take(197).read_to_end(&mut head).is_err() {
        return true;
    }
    let synced = |first: usize, step: usize| {
        head.get(first) == Some(&0x47) && head.get(first + step).is_none_or(|b| *b == 0x47)
    };
    synced(0, 188) || synced(4, 192)
}

/// A set of media kinds: what a view asks for (all media, videos only, ...) and what a folder
/// was found to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaKinds(u8);

impl MediaKinds {
    pub const NONE: MediaKinds = MediaKinds(0);
    pub const VIDEO: MediaKinds = MediaKinds(1);
    pub const IMAGE: MediaKinds = MediaKinds(2);
    /// Music and spoken audio, the scope of the music side (D-083), which folder pages list too.
    pub const AUDIO: MediaKinds = MediaKinds(4);
    /// What the "all media" view shows: video and photos, but not music, which is a scope of
    /// its own (D-083).
    pub const ALL_VISUAL: MediaKinds = MediaKinds(1 | 2);
    /// Every kind: videos, photos and audio. What the watcher follows and the sidebar tree
    /// lists folders for.
    pub const EVERYTHING: MediaKinds = MediaKinds(1 | 2 | 4);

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

    /// Photos are in the set.
    pub fn has_images(self) -> bool {
        self.overlaps(MediaKinds::IMAGE)
    }

    /// Videos are in the set.
    pub fn has_videos(self) -> bool {
        self.overlaps(MediaKinds::VIDEO)
    }

    /// Songs or spoken audio are in the set.
    pub fn has_audio(self) -> bool {
        self.overlaps(MediaKinds::AUDIO)
    }

    /// The videos and photos of the set: what the kinds chips are about.
    pub fn visual(self) -> MediaKinds {
        MediaKinds(self.0 & MediaKinds::ALL_VISUAL.0)
    }

    /// The kinds of the set among videos, photos and audio (what the chips are about).
    fn chip_bits(self) -> u8 {
        self.0 & MediaKinds::EVERYTHING.0
    }

    /// How many of videos, photos and audio are in the set.
    pub fn kind_count(self) -> u32 {
        self.chip_bits().count_ones()
    }

    /// The chip choice "All" (stored as videos and photos, 3, as it always was): everything the
    /// folder holds, its audio included.
    pub fn is_all(self) -> bool {
        self.visual() == MediaKinds::ALL_VISUAL
    }

    /// The set as a number, for the settings file (1 videos, 2 photos, 3 all, 4 audio).
    pub fn bits(self) -> u8 {
        self.0
    }

    /// The set a number from the settings file names, if it names a chip of the folder pages:
    /// videos, photos, all, or audio.
    pub fn from_bits(bits: u8) -> Option<MediaKinds> {
        [
            MediaKinds::VIDEO,
            MediaKinds::IMAGE,
            MediaKinds::ALL_VISUAL,
            MediaKinds::AUDIO,
        ]
        .into_iter()
        .find(|k| k.0 == bits)
    }

    /// What a folder page shows, given the chip choice `self` and the kinds the folder holds
    /// (`present`). A folder that holds one kind of media (or none) shows it whatever the chip
    /// says, so a stored choice never empties it, and the chips are not offered there. A folder
    /// of several kinds follows the chip: All shows everything it holds, and one kind picked
    /// (videos, photos or audio) shows only that kind; a picked kind the folder lacks shows
    /// everything.
    pub fn shown_in(self, present: MediaKinds) -> MediaKinds {
        let have = present.chip_bits();
        match have.count_ones() {
            0 => self,
            1 => MediaKinds(have),
            _ if !self.is_all() && self.chip_bits() & have != 0 => {
                MediaKinds(self.chip_bits() & have)
            }
            _ => MediaKinds(have),
        }
    }

    /// What a folder page shows, given the chip choice `self` and the kinds the folder holds
    /// directly or anywhere below it (`present`). With `complete` the whole subtree was seen,
    /// so a folder of one kind shows that kind. Otherwise `present` is only what was found so
    /// far: a picked kind that finds nothing of it still shows everything, and one that finds
    /// something is kept. Either way a stale choice never gives an empty-looking page.
    pub fn effective(self, present: MediaKinds, complete: bool) -> MediaKinds {
        let everything = MediaKinds::ALL_VISUAL.union(MediaKinds(present.0 & MediaKinds::AUDIO.0));
        if complete {
            self.shown_in(present)
        } else if self.is_all() {
            everything
        } else if present.chip_bits() == 0 || self.overlaps(present) {
            self
        } else {
            everything
        }
    }

    /// What a page shows (`self`) as the window's number: the kind when it is one (1 videos,
    /// 2 photos, 4 audio), 3 for several. It lights that chip, or All, where chips are offered.
    pub fn chip_number(self) -> u8 {
        if self.kind_count() == 1 {
            self.chip_bits()
        } else {
            MediaKinds::ALL_VISUAL.0
        }
    }

    /// The kinds of subfolders a folder page holding `present` shows as tiles for the chip
    /// choice `self`: only the folders that hold the picked kind where one of several was
    /// picked (the others are counted in a note), every folder with media otherwise.
    pub fn tiles_in(self, present: MediaKinds) -> MediaKinds {
        let picked = self.chip_bits() & present.chip_bits();
        if present.kind_count() >= 2 && !self.is_all() && picked != 0 {
            MediaKinds(picked)
        } else {
            MediaKinds::EVERYTHING
        }
    }

    /// The set made of the kinds that have a non-zero count, and audio when `audio` is.
    pub fn from_census(videos: usize, photos: usize, audio: usize) -> MediaKinds {
        let kinds = MediaKinds::from_counts(videos, photos);
        if audio > 0 {
            kinds.union(MediaKinds::AUDIO)
        } else {
            kinds
        }
    }

    /// The set made of the kinds that have a non-zero count.
    pub fn from_counts(videos: usize, photos: usize) -> MediaKinds {
        let mut kinds = MediaKinds::NONE;
        if videos > 0 {
            kinds = kinds.union(MediaKinds::VIDEO);
        }
        if photos > 0 {
            kinds = kinds.union(MediaKinds::IMAGE);
        }
        kinds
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

/// The kinds vuna lists at all: videos and photos, always. The view being shown may ask for
/// less, through the kinds chips: `App::active_media_kinds`.
pub fn active_media_kinds() -> MediaKinds {
    MediaKinds::ALL_VISUAL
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

pub fn is_photo_file(path: &Path) -> bool {
    is_media_file(path, MediaKinds::IMAGE)
}

/// Music or spoken audio: it plays in the music player, never in a tab (D-083).
pub fn is_audio_file(path: &Path) -> bool {
    is_media_file(path, MediaKinds::AUDIO)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str) -> Option<MediaKind> {
        MediaKind::of(Path::new(name))
    }

    #[test]
    fn a_file_still_in_the_cloud_is_judged_without_reading_it() {
        let tmp = tempfile::tempdir().unwrap();
        // It would pass for a stream if its first byte were read.
        let source = tmp.path().join("main.cloudonly.ts");
        std::fs::write(&source, b"G").unwrap();
        assert_eq!(MediaKind::of(&source), None);
        // Text, but large: a recording, as far as its size tells.
        let recording = tmp.path().join("news.cloudonly.ts");
        std::fs::write(&recording, b"import").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&recording)
            .unwrap()
            .set_len(5 << 20)
            .unwrap();
        assert_eq!(MediaKind::of(&recording), Some(MediaKind::Video));
        // The same files on this computer are judged by what they hold.
        let here = tmp.path().join("main.ts");
        std::fs::copy(&source, &here).unwrap();
        assert_eq!(MediaKind::of(&here), Some(MediaKind::Video));
        let here = tmp.path().join("news.ts");
        std::fs::copy(&recording, &here).unwrap();
        assert_eq!(MediaKind::of(&here), None);
    }

    #[test]
    fn the_files_of_a_saved_edit_are_not_media() {
        assert_eq!(kind("clip.mp4"), Some(MediaKind::Video));
        assert_eq!(kind("clip.mp4.vuna-edit.json"), None);
        assert_eq!(kind(".clip.mp4.vuna-edit.json.vuna-tmp-12-3"), None);
        assert_eq!(kind("photo.jpg.vuna-edit.json"), None);
    }

    #[test]
    fn a_single_kind_folder_ignores_the_chip() {
        let (v, i, all) = (MediaKinds::VIDEO, MediaKinds::IMAGE, MediaKinds::ALL_VISUAL);
        for chip in [v, i, all] {
            assert_eq!(chip.shown_in(v), v);
            assert_eq!(chip.shown_in(i), i);
            // Mixed or empty: the chip decides.
            assert_eq!(chip.shown_in(all), chip);
            assert_eq!(chip.shown_in(MediaKinds::NONE), chip);
        }
    }

    #[test]
    fn a_stale_choice_never_empties_a_page() {
        let (v, i, all, none) = (
            MediaKinds::VIDEO,
            MediaKinds::IMAGE,
            MediaKinds::ALL_VISUAL,
            MediaKinds::NONE,
        );
        // The whole subtree seen: one kind shows that kind, both follow the chip.
        for chip in [v, i, all] {
            assert_eq!(chip.effective(v, true), v);
            assert_eq!(chip.effective(i, true), i);
            assert_eq!(chip.effective(all, true), chip);
            assert_eq!(chip.effective(none, true), chip);
        }
        // Only part of the subtree seen: a choice that found something is kept, one that found
        // nothing shows everything instead of an empty page, and nothing found yet is no reason
        // to change the choice.
        assert_eq!(i.effective(v, false), all);
        assert_eq!(v.effective(v, false), v);
        assert_eq!(all.effective(v, false), all);
        assert_eq!(i.effective(none, false), i);
        assert_eq!(i.effective(all, false), i);
    }

    #[test]
    fn audio_is_a_chip_of_its_own_where_the_folder_holds_another_kind_too() {
        let (v, i, all, a) = (
            MediaKinds::VIDEO,
            MediaKinds::IMAGE,
            MediaKinds::ALL_VISUAL,
            MediaKinds::AUDIO,
        );
        let every = all.union(a);
        assert_eq!(MediaKinds::from_bits(4), Some(a));
        assert_eq!(MediaKinds::from_bits(7), None);
        for chip in [v, i, all, a] {
            // Only songs: the songs, whatever the chip (no chips are offered).
            assert_eq!(chip.shown_in(a), a, "{chip:?}");
            assert_eq!(chip.shown_in(a).chip_number(), 4);
            // No songs: as before.
            assert!(!chip.shown_in(all).has_audio());
            assert_eq!(chip.shown_in(v), v);
        }
        // Several kinds: All shows everything, a picked kind only that kind, a picked kind the
        // folder lacks everything.
        assert_eq!(all.shown_in(v.union(a)), v.union(a));
        assert_eq!(v.shown_in(v.union(a)), v);
        assert_eq!(a.shown_in(v.union(a)), a);
        assert_eq!(i.shown_in(v.union(a)), v.union(a));
        assert_eq!(a.shown_in(all), all);
        assert_eq!(all.shown_in(every), every);
        assert_eq!(v.shown_in(every), v);
        assert_eq!(i.shown_in(every), i);
        assert_eq!(a.shown_in(every), a);
        // The window's number lights the chip of the one kind shown, else All.
        assert_eq!(a.shown_in(every).chip_number(), 4);
        assert_eq!(all.shown_in(every).chip_number(), 3);
        assert_eq!(v.shown_in(v.union(a)).chip_number(), 1);
        // A partial census keeps the same rule.
        assert_eq!(v.effective(a, false), all.union(a));
        assert_eq!(a.effective(a, false), a);
        assert_eq!(i.effective(v.union(a), false), all.union(a));
        assert_eq!(v.effective(every, false), v);
        assert_eq!(a.effective(every, false), a);
        assert_eq!(all.effective(every, false), every);
        assert_eq!(all.effective(all, false), all);
        // The tiles: every folder with media, unless one of several kinds was picked.
        assert_eq!(all.tiles_in(every), MediaKinds::EVERYTHING);
        assert_eq!(v.tiles_in(every), v);
        assert_eq!(a.tiles_in(v.union(a)), a);
        assert_eq!(a.tiles_in(all), MediaKinds::EVERYTHING);
        assert_eq!(v.tiles_in(v), MediaKinds::EVERYTHING);
        assert_eq!(MediaKinds::from_census(0, 0, 3), a);
        assert_eq!(MediaKinds::from_census(1, 1, 1), every);
        assert_eq!(every.visual(), all);
    }

    #[test]
    fn kinds_from_counts() {
        assert_eq!(MediaKinds::from_counts(0, 0), MediaKinds::NONE);
        assert_eq!(MediaKinds::from_counts(3, 0), MediaKinds::VIDEO);
        assert_eq!(MediaKinds::from_counts(0, 2), MediaKinds::IMAGE);
        assert_eq!(MediaKinds::from_counts(1, 1), MediaKinds::ALL_VISUAL);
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
        assert!(is_video_file(&dir.path().join("00001.M2TS")));
        assert!(!is_video_file(&dir.path().join("notes.txt")));
    }

    #[test]
    fn ts_and_mts_files_are_videos_only_when_they_start_like_a_transport_stream() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let packets = |lead: usize, size: usize| {
            let mut b = vec![0u8; lead + 2 * size];
            b[lead] = 0x47;
            b[lead + size] = 0x47;
            b
        };
        let broadcast = write("show.ts", &packets(0, 188));
        let avchd = write("00001.MTS", &packets(4, 192));
        let short = write("clip.ts", &[0x47, 0x40, 0x00, 0x10]);
        assert!(is_video_file(&broadcast));
        assert!(is_video_file(&avchd));
        assert!(is_video_file(&short));
        // TypeScript, an ES module of it, a source that happens to start with a G, and an
        // empty file are not videos.
        let code = write(
            "index.ts",
            b"import { a } from './a';\nexport const b = a;\n",
        );
        let module = write("vite.config.mts", b"export default {};\n");
        let mut g = b"// G".to_vec();
        g.resize(400, b' ');
        g[0] = b'G';
        let g_source = write("Graph.ts", &g);
        let empty = write("empty.ts", b"");
        for p in [&code, &module, &g_source, &empty] {
            assert!(!is_video_file(p), "{p:?}");
            assert_eq!(MediaKind::of(p), None, "{p:?}");
        }
        // A file that cannot be read now keeps what its name says.
        assert!(is_video_file(&dir.path().join("gone/recording.ts")));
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
        }
    }

    #[test]
    fn a_photo_is_a_photo_by_name_and_never_a_video() {
        for name in [
            "a.jpg",
            "A.JPEG",
            "a.jpe",
            "a.jfif",
            "a.png",
            "a.gif",
            "a.webp",
            "a.bmp",
            "a.tif",
            "a.TIFF",
            "IMG_1.HEIC",
            "a.heif",
            "a.hif",
        ] {
            assert_eq!(kind(name), Some(MediaKind::Image), "{name}");
            assert!(!is_media_file(Path::new(name), MediaKinds::VIDEO), "{name}");
            assert!(is_media_file(Path::new(name), MediaKinds::IMAGE), "{name}");
            assert!(
                is_media_file(Path::new(name), MediaKinds::ALL_VISUAL),
                "{name}"
            );
        }
        // Not in the first version (D-105): the RAW families need the raw-preview feature, and
        // AVIF, JPEG XL and SVG wait for a later one. Sidecar and metadata files are not photos.
        for name in [
            "a.cr2",
            "a.nef",
            "a.arw",
            "a.dng",
            "a.avif",
            "a.jxl",
            "a.svg",
            "a.xmp",
            "a.thm",
            "._a.jpg",
            "a.jpg.part",
            "a.jpg~",
        ] {
            assert_eq!(kind(name), None, "{name}");
        }
        assert!(MediaKinds::IMAGE.extensions().contains(&"jpg"));
        assert!(!MediaKinds::VIDEO.extensions().contains(&"jpg"));
    }

    #[test]
    fn audio_is_a_kind_of_its_own_and_never_visual() {
        for name in [
            "a.mp3", "A.MP3", "a.m4a", "book.m4b", "a.flac", "a.ogg", "a.opus", "a.wav", "a.aiff",
            "a.wma",
        ] {
            assert_eq!(kind(name), Some(MediaKind::Audio), "{name}");
            assert!(!MediaKind::Audio.is_visual());
            assert!(
                !is_media_file(Path::new(name), MediaKinds::ALL_VISUAL),
                "{name}"
            );
            assert!(!is_media_file(Path::new(name), MediaKinds::VIDEO), "{name}");
            assert!(!is_media_file(Path::new(name), MediaKinds::IMAGE), "{name}");
            assert!(is_media_file(Path::new(name), MediaKinds::AUDIO), "{name}");
            assert!(!is_video_file(Path::new(name)), "{name}");
        }
        assert!(MediaKind::Video.is_visual() && MediaKind::Image.is_visual());
        // The view a page lists never takes in audio, nor do the file dialogs of the pages.
        assert!(!active_media_kinds().overlaps(MediaKinds::AUDIO));
        assert!(!MediaKinds::ALL_VISUAL.extensions().contains(&"mp3"));
        assert!(MediaKinds::AUDIO.extensions().contains(&"mp3"));
        // Not audio: a sidecar, a partial download, a macOS record, a tracker module.
        for name in [
            "song.lrc",
            "a.mp3.part",
            "._a.mp3",
            "song.mod",
            "a.cue",
            "a.m3u",
        ] {
            assert_ne!(kind(name), Some(MediaKind::Audio), "{name}");
        }
        // The settings name it as the folder pages' Audio chip.
        assert_eq!(
            MediaKinds::from_bits(MediaKinds::AUDIO.bits()),
            Some(MediaKinds::AUDIO)
        );
    }

    #[test]
    fn scope_numbers_round_trip_and_unknown_ones_are_refused() {
        for k in [
            MediaKinds::VIDEO,
            MediaKinds::IMAGE,
            MediaKinds::ALL_VISUAL,
            MediaKinds::AUDIO,
        ] {
            assert_eq!(MediaKinds::from_bits(k.bits()), Some(k));
        }
        assert_eq!(MediaKinds::from_bits(0), None);
        assert_eq!(MediaKinds::from_bits(7), None);
        assert_eq!(MediaKinds::from_bits(255), None);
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
