//! The per-kind facts about media files: which extensions and MIME types belong to which kind.
//!
//! This is pure data and the only place in the code base that lists file extensions of media
//! (D-083, D-105). The decision "what kind is this path" is `MediaKind::of` in vuna-app, which
//! reads these tables; xtask reads the MIME lists for the desktop entry. To add a kind, add a
//! `KindFacts` here and a variant there.

/// What is known about one kind of media, by name alone.
#[derive(Debug, Clone, Copy)]
pub struct KindFacts {
    /// A short stable name, for logs and tests.
    pub name: &'static str,
    /// Lower case extensions without the dot. Matching ignores case.
    pub extensions: &'static [&'static str],
    /// MIME types vuna registers for in the desktop entry (`xtask install-desktop`).
    pub mime_types: &'static [&'static str],
}

/// Every extension vuna treats as a video. Call sites on disk go through `MediaKind::of`, which
/// also sniffs `mod` (a tracker-music format as well as a camcorder one) and `ts` and `mts`
/// (TypeScript as well as transport streams).
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg",
    "vob", "ogv", "3gp", "divx", "rmvb",
    // Camcorders and broadcast: HDV (m2t), DV, JVC and Panasonic (mod, tod), MXF, 3GPP2, ASF
    // and Flash video.
    "m2t", "dv", "mod", "tod", "mxf", "3g2", "asf", "f4v",
];

/// Still images (D-105 scope, D-112): JPEG, PNG, GIF, WebP, BMP, TIFF and HEIC/HEIF. RAW files
/// would join only as embedded previews, behind the `raw-preview` feature of `vuna-image`, which
/// is off by default, so they are left out. AVIF, JPEG XL and SVG are for a later version.
/// This table only says which names are photos; what a page shows of them is up to its kinds
/// chip.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "hif",
];

/// Music and spoken audio (D-083): a scope of its own, never part of what the video and photo
/// pages list. ALAC lives in `m4a` and Audible-style audiobooks in `m4b`; tracker modules
/// (`mod`) are not listed, that name belongs to camcorders.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "m4a", "m4b", "aac", "flac", "ogg", "oga", "opus", "wav", "aif", "aiff", "wma",
];

/// Audio extensions that hold spoken audio by convention (audiobooks), whatever the tags say.
pub const SPOKEN_EXTENSIONS: &[&str] = &["m4b"];

pub const VIDEO_MIME_TYPES: &[&str] = &[
    "video/mp4",
    "video/x-matroska",
    "video/webm",
    "video/quicktime",
    "video/x-msvideo",
    "video/x-ms-wmv",
    "video/x-flv",
    "video/mp2t",
    "video/mpeg",
    "video/ogg",
    "video/3gpp",
    "application/x-matroska",
    "video/dv",
    "video/3gpp2",
    "application/mxf",
    "application/vnd.ms-asf",
    "video/x-ms-asf",
];

/// Deliberately empty: vuna does not register itself as a handler for photos in the desktop
/// entry (D-112). That is an opt-in for the day the photo viewer exists, so that the produced
/// `.desktop` stays what it was.
pub const IMAGE_MIME_TYPES: &[&str] = &[];

/// The MIME types of the audio formats, for whoever needs to name them (a server, a file
/// dialog). They are not registered in the desktop entry yet: see [`REGISTERED`].
pub const AUDIO_MIME_TYPES: &[&str] = &[
    "audio/mpeg",
    "audio/mp4",
    "audio/x-m4a",
    "audio/x-m4b",
    "audio/aac",
    "audio/flac",
    "audio/x-flac",
    "audio/ogg",
    "audio/opus",
    "audio/wav",
    "audio/x-wav",
    "audio/aiff",
    "audio/x-aiff",
    "audio/x-ms-wma",
];

pub const VIDEO: KindFacts = KindFacts {
    name: "video",
    extensions: VIDEO_EXTENSIONS,
    mime_types: VIDEO_MIME_TYPES,
};

pub const IMAGE: KindFacts = KindFacts {
    name: "image",
    extensions: IMAGE_EXTENSIONS,
    mime_types: IMAGE_MIME_TYPES,
};

pub const AUDIO: KindFacts = KindFacts {
    name: "audio",
    extensions: AUDIO_EXTENSIONS,
    mime_types: AUDIO_MIME_TYPES,
};

/// All kinds, in the order of the `MediaKind` variants.
pub const ALL: &[KindFacts] = &[VIDEO, IMAGE, AUDIO];

/// The kinds vuna registers for in the desktop entry. Audio joins once vuna has a page that
/// opens a song by itself; until then registering would make vuna the handler of music files
/// it only plays as a video without a picture.
pub const REGISTERED: &[KindFacts] = &[VIDEO, IMAGE];

/// The `MimeType=` value of the desktop entry: every type of every registered kind, each
/// followed by a semicolon.
pub fn desktop_mime_types() -> String {
    REGISTERED
        .iter()
        .flat_map(|k| k.mime_types.iter())
        .map(|m| format!("{m};"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_clean() {
        for k in ALL {
            for (i, e) in k.extensions.iter().enumerate() {
                assert_eq!(*e, e.to_ascii_lowercase(), "{e} must be lower case");
                assert!(!e.starts_with('.'), "{e} has a dot");
                assert!(!k.extensions[..i].contains(e), "{e} is listed twice");
            }
        }
        for (i, a) in ALL.iter().enumerate() {
            for b in &ALL[i + 1..] {
                for e in a.extensions {
                    assert!(!b.extensions.contains(e), "{e} belongs to two kinds");
                }
            }
        }
    }

    #[test]
    fn audio_is_its_own_kind() {
        for e in [
            "mp3", "m4a", "m4b", "flac", "ogg", "opus", "wav", "aiff", "wma",
        ] {
            assert!(AUDIO.extensions.contains(&e), "{e}");
            assert!(!VIDEO.extensions.contains(&e), "{e}");
        }
        // A tracker module is not taken for music: the name is a camcorder's.
        assert!(!AUDIO.extensions.contains(&"mod"));
        for e in SPOKEN_EXTENSIONS {
            assert!(AUDIO.extensions.contains(e), "{e}");
        }
        assert!(!AUDIO.mime_types.is_empty());
    }

    #[test]
    fn desktop_entry_types_are_the_videos_as_before() {
        assert_eq!(
            desktop_mime_types(),
            "video/mp4;video/x-matroska;video/webm;video/quicktime;video/x-msvideo;\
video/x-ms-wmv;video/x-flv;video/mp2t;video/mpeg;video/ogg;video/3gpp;application/x-matroska;\
video/dv;video/3gpp2;application/mxf;application/vnd.ms-asf;video/x-ms-asf;"
        );
    }
}
