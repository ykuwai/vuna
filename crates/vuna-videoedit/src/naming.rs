//! Names and containers of the new file.
//!
//! The new file sits next to the source as `name_edit.ext`, then `name_edit (2).ext`,
//! `name_edit (3).ext`. A source that is itself an export (`name_edit.ext`, `name_edit (4).ext`,
//! or the older `name edit.ext` / `name cut.ext`) is not extended
//! again. An existing file is never replaced: the name is only proposed here, and the
//! publishing step ([`vuna_edit::publish_new_file`]) refuses a name that exists and moves on.

use std::path::{Path, PathBuf};

/// How the output is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    /// The output's extension, without the dot, as the user will see it (the source's own case
    /// when the container is the same).
    pub extension: String,
    /// ffmpeg's muxer name (`-f`), needed because the temporary file has no media extension.
    pub muxer: &'static str,
    /// MP4 or MOV: gets `+faststart` and Apple metadata keys.
    pub mp4_like: bool,
    /// MPEG-TS with 192 byte packets (`.m2ts`, `.mts`).
    pub m2ts: bool,
    /// A file of sound only (`.mp3`, `.m4a`, `.flac` ...): an MP4 one keeps the iTunes tags
    /// players read, not Apple's metadata keys.
    pub audio: bool,
}

impl Container {
    /// Whether a cover picture (a stream with the `attached_pic` disposition) can be written.
    /// Ogg, Opus, WAV and ADTS cannot hold one as a stream.
    pub fn takes_cover(&self) -> bool {
        matches!(
            self.muxer,
            "mp3" | "flac" | "mp4" | "mov" | "ipod" | "matroska"
        )
    }
}

/// The container for a source with this extension and ffprobe `format_name`. The source's
/// extension keeps its case (`.MTS` stays `.MTS`). MPEG-PS (`.mod`, `.tod`, `.mpg`, `.vob`) is
/// written as MKV. Unknown ones are written as MKV.
pub fn container_for(source: &Path, format_name: &str) -> Container {
    let ext = source
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = ext.to_ascii_lowercase();
    // (muxer, mp4_like, m2ts, the source's own extension is right for it)
    let (muxer, mp4_like, m2ts, keep_own) = match lower.as_str() {
        "mp4" | "m4v" => ("mp4", true, false, true),
        "mov" => ("mov", true, false, true),
        "3gp" => ("3gp", true, false, true),
        "mkv" => ("matroska", false, false, true),
        "webm" => ("webm", false, false, true),
        "ts" => ("mpegts", false, false, true),
        "m2ts" | "mts" => ("mpegts", false, true, true),
        "avi" => ("avi", false, false, true),
        "flv" => ("flv", false, false, true),
        "wmv" | "asf" => ("asf", false, false, true),
        "mod" | "tod" | "mpg" | "mpeg" | "vob" | "m2p" | "ps" => ("matroska", false, false, false),
        // Sound only: written in the source's own format, under its own extension.
        "mp3" => ("mp3", false, false, true),
        "m4a" | "m4b" => ("mp4", true, false, true),
        "aac" => ("adts", false, false, true),
        "flac" => ("flac", false, false, true),
        "wav" => ("wav", false, false, true),
        "ogg" | "oga" => ("ogg", false, false, true),
        "opus" => ("opus", false, false, true),
        "aif" | "aiff" => ("aiff", false, false, true),
        "wma" => ("asf", false, false, true),
        "mka" => ("matroska", false, false, true),
        _ => {
            // An unknown extension: the probed format name decides the few clear cases.
            match format_name.split(',').next().unwrap_or("") {
                "mov" => ("mp4", true, false, false),
                "mpegts" => ("mpegts", false, false, false),
                "avi" => ("avi", false, false, false),
                _ => ("matroska", false, false, false),
            }
        }
    };
    let extension = if keep_own && !ext.is_empty() {
        ext
    } else {
        match muxer {
            "mp4" => "mp4",
            "mpegts" => "ts",
            "avi" => "avi",
            _ => "mkv",
        }
        .to_string()
    };
    let audio = matches!(
        lower.as_str(),
        "mp3"
            | "m4a"
            | "m4b"
            | "aac"
            | "flac"
            | "wav"
            | "ogg"
            | "oga"
            | "opus"
            | "aif"
            | "aiff"
            | "wma"
            | "mka"
    );
    Container {
        extension,
        muxer,
        mp4_like,
        m2ts,
        audio,
    }
}

/// The word after the name of an export: `name_edit.ext`.
pub const SUFFIX: &str = "edit";
/// What exports were joined with and called before: `name edit.ext`, `name cut.ext`. Such a
/// name is recognised as an export too.
const OLD_SUFFIXES: [(&str, &str); 2] = [(" ", "edit"), (" ", "cut")];

/// The `n`th candidate file name (1 based) for an export of a source whose file stem is `stem`:
/// `stem_edit.ext`, then `stem_edit (2).ext`. A stem that already ends in `_edit` or
/// `_edit (k)` (or the older ` edit`, ` cut`, with or without `(k)`) is not extended again.
pub fn cut_file_name(stem: &str, extension: &str, n: u32) -> String {
    let base = strip_cut_suffix(stem);
    if n <= 1 {
        format!("{base}_{SUFFIX}.{extension}")
    } else {
        format!("{base}_{SUFFIX} ({n}).{extension}")
    }
}

fn strip_cut_suffix(stem: &str) -> &str {
    let current = [("_", SUFFIX)];
    for (joint, word) in current.into_iter().chain(OLD_SUFFIXES) {
        if let Some(s) = stem.strip_suffix(word).and_then(|s| s.strip_suffix(joint)) {
            return s;
        }
        if let Some(rest) = stem.strip_suffix(')')
            && let Some((s, n)) = rest.rsplit_once(&format!("{joint}{word} ("))
            && !n.is_empty()
            && n.bytes().all(|c| c.is_ascii_digit())
        {
            return s;
        }
    }
    stem
}

/// The `n`th candidate file name (1 based) for a new file the user named `stem`: `stem.ext`,
/// then `stem (2).ext`.
pub fn named_file(stem: &str, extension: &str, n: u32) -> String {
    if n <= 1 {
        format!("{stem}.{extension}")
    } else {
        format!("{stem} ({n}).{extension}")
    }
}

/// The folder a cut of `source` goes to by default: the source's own folder.
pub fn default_dir(source: &Path) -> PathBuf {
    source
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, fmt: &str) -> (String, &'static str, bool, bool) {
        let c = container_for(Path::new(name), fmt);
        (c.extension, c.muxer, c.mp4_like, c.m2ts)
    }

    #[test]
    fn containers_by_extension() {
        assert_eq!(c("a.mp4", ""), ("mp4".into(), "mp4", true, false));
        assert_eq!(c("a.MP4", ""), ("MP4".into(), "mp4", true, false));
        assert_eq!(c("a.m4v", ""), ("m4v".into(), "mp4", true, false));
        assert_eq!(c("a.MOV", ""), ("MOV".into(), "mov", true, false));
        assert_eq!(c("a.3gp", ""), ("3gp".into(), "3gp", true, false));
        assert_eq!(c("a.mkv", ""), ("mkv".into(), "matroska", false, false));
        assert_eq!(c("a.webm", ""), ("webm".into(), "webm", false, false));
        assert_eq!(c("a.ts", ""), ("ts".into(), "mpegts", false, false));
        assert_eq!(c("a.MTS", ""), ("MTS".into(), "mpegts", false, true));
        assert_eq!(c("a.m2ts", ""), ("m2ts".into(), "mpegts", false, true));
        assert_eq!(c("a.avi", ""), ("avi".into(), "avi", false, false));
        assert_eq!(c("a.flv", ""), ("flv".into(), "flv", false, false));
        assert_eq!(c("a.wmv", ""), ("wmv".into(), "asf", false, false));
        assert_eq!(c("a.asf", ""), ("asf".into(), "asf", false, false));
    }

    #[test]
    fn sound_files_keep_their_format() {
        for (name, ext, muxer, mp4) in [
            ("a.mp3", "mp3", "mp3", false),
            ("a.M4A", "M4A", "mp4", true),
            ("a.m4b", "m4b", "mp4", true),
            ("a.aac", "aac", "adts", false),
            ("a.flac", "flac", "flac", false),
            ("a.wav", "wav", "wav", false),
            ("a.ogg", "ogg", "ogg", false),
            ("a.oga", "oga", "ogg", false),
            ("a.opus", "opus", "opus", false),
            ("a.aiff", "aiff", "aiff", false),
            ("a.aif", "aif", "aiff", false),
            ("a.wma", "wma", "asf", false),
        ] {
            let k = container_for(Path::new(name), "");
            assert_eq!(
                (k.extension.as_str(), k.muxer, k.mp4_like),
                (ext, muxer, mp4),
                "{name}"
            );
            assert!(k.audio, "{name}");
        }
        assert!(!container_for(Path::new("a.mp4"), "").audio);
        assert!(container_for(Path::new("a.mp3"), "").takes_cover());
        assert!(container_for(Path::new("a.m4a"), "").takes_cover());
        assert!(container_for(Path::new("a.flac"), "").takes_cover());
        assert!(!container_for(Path::new("a.opus"), "").takes_cover());
        assert!(!container_for(Path::new("a.wav"), "").takes_cover());
    }

    #[test]
    fn program_streams_and_unknown_become_mkv() {
        for ext in ["mod", "TOD", "mpg", "mpeg", "vob", "m2p", "ps", "xyz"] {
            assert_eq!(
                c(&format!("a.{ext}"), "mpeg"),
                ("mkv".into(), "matroska", false, false),
                "{ext}"
            );
        }
        assert_eq!(c("noext", "x"), ("mkv".into(), "matroska", false, false));
    }

    #[test]
    fn cut_names() {
        assert_eq!(named_file("Trip for Mum", "mp4", 1), "Trip for Mum.mp4");
        assert_eq!(named_file("Trip for Mum", "mp4", 3), "Trip for Mum (3).mp4");
        assert_eq!(cut_file_name("trip", "mp4", 1), "trip_edit.mp4");
        assert_eq!(cut_file_name("trip", "mp4", 2), "trip_edit (2).mp4");
        assert_eq!(cut_file_name("trip_edit", "mp4", 1), "trip_edit.mp4");
        assert_eq!(cut_file_name("trip_edit (4)", "MP4", 1), "trip_edit.MP4");
        assert_eq!(
            cut_file_name("trip_edit (4)", "mp4", 3),
            "trip_edit (3).mp4"
        );
        assert_eq!(
            cut_file_name("trip_edit ()", "mp4", 1),
            "trip_edit ()_edit.mp4"
        );
        assert_eq!(cut_file_name("trip_edits", "mp4", 1), "trip_edits_edit.mp4");
        assert_eq!(cut_file_name("旅_edit", "mkv", 2), "旅_edit (2).mkv");
        // Exports named with a space before, or with " cut", are recognised too.
        assert_eq!(cut_file_name("trip edit", "mp4", 1), "trip_edit.mp4");
        assert_eq!(
            cut_file_name("trip edit (4)", "mp4", 2),
            "trip_edit (2).mp4"
        );
        assert_eq!(cut_file_name("trip cut", "mp4", 1), "trip_edit.mp4");
        assert_eq!(cut_file_name("trip cut (4)", "mp4", 2), "trip_edit (2).mp4");
        assert_eq!(cut_file_name("trip cuts", "mp4", 1), "trip cuts_edit.mp4");
        assert_eq!(cut_file_name("haircut", "mp4", 1), "haircut_edit.mp4");
    }

    #[test]
    fn default_dir_is_the_source_folder() {
        assert_eq!(default_dir(Path::new("a/b.mp4")), PathBuf::from("a"));
        assert_eq!(default_dir(Path::new("b.mp4")), PathBuf::from("."));
    }
}
