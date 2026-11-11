//! Guard for D-105: what kind a path is gets decided in one place (`MediaKind::of`, reading the
//! tables in `vuna_core::kinds`). This scans the sources of every crate so that a media
//! extension list or an extension test cannot creep back in somewhere else.

use std::path::{Path, PathBuf};

/// Files that may name formats: the tables themselves, and the decision function.
const TABLE_FILES: &[&str] = &[
    "crates/vuna-core/src/kinds.rs",
    "crates/vuna-app/src/folder/kinds.rs",
];

/// Files that legitimately say "mp4" and the like as something other than an extension test:
/// the test-data generator names ffmpeg muxers and codecs, and the video exporter (phase E4)
/// maps a source's container to ffmpeg's muxer for the new file; the cast crate names containers
/// and codecs to decide what a receiver can play, and maps them to MIME types and file names it
/// serves.
const OTHER_ALLOWED: &[&str] = &[
    "xtask/src/testdata.rs",
    "xtask/src/testdata/",
    "crates/vuna-videoedit/src/naming.rs",
    // The join writes one MP4 when the videos differ.
    "crates/vuna-videoedit/src/join.rs",
    "crates/vuna-videoedit/src/ffmpeg/",
    "crates/vuna-cast/src/prepare.rs",
    "crates/vuna-cast/src/serve.rs",
];

/// Literals that must not appear outside the tables, as a whole string.
const FORBIDDEN_LITERALS: &[&str] = &["\"mkv\"", "\"mp4\"", "\"m2ts\"", "\"m4v\"", "\"webm\""];

/// The names that hold extension lists; only the table files may use them.
const FORBIDDEN_NAMES: &[&str] = &["VIDEO_EXTENSIONS", "IMAGE_EXTENSIONS", "AUDIO_EXTENSIONS"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn is_test_file(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap();
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || rel.contains("/tests/")
        || rel.contains("/benches/")
}

/// The code of a file without its trailing `#[cfg(test)] mod tests { ... }` block and without
/// line comments.
fn code_lines(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut end = lines.len();
    for i in 0..lines.len().saturating_sub(1) {
        if lines[i] == "#[cfg(test)]" && lines[i + 1].starts_with("mod tests") {
            end = i;
            break;
        }
    }
    lines[..end]
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.trim_start().starts_with("//"))
        .map(|(i, l)| (i + 1, (*l).to_owned()))
        .collect()
}

#[test]
fn no_media_extension_lists_outside_the_tables() {
    let root = repo_root();
    let mut files = Vec::new();
    sources(&root.join("crates"), &mut files);
    sources(&root.join("xtask"), &mut files);
    // The scan itself must see the sources it is meant to guard.
    assert!(files.len() > 50, "found only {} sources", files.len());

    let mut offences = Vec::new();
    for file in &files {
        let rel = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel.contains("/target/")
            || TABLE_FILES.contains(&rel.as_str())
            || OTHER_ALLOWED.iter().any(|a| rel.starts_with(a))
            || is_test_file(&rel)
        {
            continue;
        }
        let text = std::fs::read_to_string(file).unwrap();
        for (n, line) in code_lines(&text) {
            for lit in FORBIDDEN_LITERALS {
                if line.contains(lit) {
                    offences.push(format!("{rel}:{n}: {lit} outside the extension tables"));
                }
            }
            for name in FORBIDDEN_NAMES {
                if line.contains(name) {
                    offences.push(format!("{rel}:{n}: {name} is private to the tables"));
                }
            }
            // `has_extension` is for subtitles; media goes through `MediaKind::of`.
            if line.contains("has_extension(")
                && !line.contains("fn has_extension")
                && !line.contains("SUBTITLE_EXTENSIONS")
            {
                offences.push(format!("{rel}:{n}: has_extension with a list of media"));
            }
        }
    }
    assert!(
        offences.is_empty(),
        "media kinds are decided by MediaKind::of only (D-105):\n{}",
        offences.join("\n")
    );
}

#[test]
fn the_guard_would_catch_a_scattered_list() {
    let sample = "let ok = [\"mkv\", \"mp4\"].contains(&e);\n// \"mkv\" in a comment\n";
    let hits: Vec<_> = code_lines(sample)
        .into_iter()
        .filter(|(_, l)| FORBIDDEN_LITERALS.iter().any(|f| l.contains(f)))
        .collect();
    assert_eq!(hits.len(), 1);
}
