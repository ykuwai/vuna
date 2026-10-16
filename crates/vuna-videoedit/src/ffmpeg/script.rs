//! Long filter graphs go to ffmpeg in files, not on the command line.
//!
//! A command line holds at most 32,767 characters on Windows (and a graph is one argument):
//! the sound's mix grows by about 250 characters a piece (60 takes on a long video pass the
//! limit), masks by a few hundred each and more with keyframes. Every graph option longer than
//! [`INLINE_MAX`] (or all of them, when the whole command line would still be longer than
//! [`LINE_MAX`]) is written to a temporary file and handed over as `-/filter_complex <file>`
//! (FFmpeg 7 and later) or `-filter_complex_script <file>` (before), see
//! [`super::locate::ScriptStyle`]. The files are removed when the run is over.

use super::locate::{Caps, ScriptStyle};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// A graph longer than this many characters is passed in a file.
pub(super) const INLINE_MAX: usize = 4000;
/// A command line longer than this (characters, all arguments) passes every graph in a file.
pub(super) const LINE_MAX: usize = 24_000;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The temporary graph files of one run, removed when dropped.
#[derive(Debug, Default)]
pub(crate) struct ScriptFiles(Vec<PathBuf>);

impl Drop for ScriptFiles {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

/// The option that reads the value of graph option `opt` from a file, for `style`.
fn file_option(opt: &str, style: ScriptStyle) -> Option<&'static str> {
    Some(match (opt, style) {
        ("-filter_complex" | "-lavfi", ScriptStyle::Slash) => "-/filter_complex",
        ("-filter_complex" | "-lavfi", ScriptStyle::Script) => "-filter_complex_script",
        ("-vf" | "-filter:v", ScriptStyle::Slash) => "-/filter:v",
        ("-vf" | "-filter:v", ScriptStyle::Script) => "-filter_script:v",
        ("-af" | "-filter:a", ScriptStyle::Slash) => "-/filter:a",
        ("-af" | "-filter:a", ScriptStyle::Script) => "-filter_script:a",
        _ => return None,
    })
}

/// The length of a command line of `args` (each with a separating space).
pub(crate) fn line_len(args: &[OsString]) -> usize {
    args.iter().map(|a| a.len() + 1).sum()
}

/// `args` with its long graphs moved to files (see the module).
pub(crate) fn with_graph_files(
    args: Vec<OsString>,
    caps: &Caps,
) -> io::Result<(Vec<OsString>, ScriptFiles)> {
    let style = caps.script_style();
    let all = line_len(&args) > LINE_MAX;
    let mut out = Vec::with_capacity(args.len());
    let mut files = ScriptFiles::default();
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
        let opt = a.to_string_lossy().into_owned();
        let Some(file_opt) = file_option(&opt, style) else {
            out.push(a);
            continue;
        };
        let Some(value) = it.next() else {
            out.push(a);
            break;
        };
        let long = value.len() > INLINE_MAX || (all && value.len() > 200);
        if !long {
            out.push(a);
            out.push(value);
            continue;
        }
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("vuna-graph-{}-{n}.txt", std::process::id()));
        fs::write(&path, value.to_string_lossy().as_bytes())?;
        files.0.push(path.clone());
        out.push(file_opt.into());
        out.push(path.into());
    }
    Ok((out, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn long_graphs_go_to_files_short_ones_stay() {
        let long = "anull,".repeat(1000) + "anull";
        let args = os(&[
            "-i",
            "a.mp4",
            "-filter_complex",
            &long,
            "-vf",
            "null",
            "out.mp4",
        ]);
        let caps = Caps::default();
        let (out, files) = with_graph_files(args, &caps).unwrap();
        assert_eq!(out[2], "-/filter_complex");
        let path = PathBuf::from(&out[3]);
        assert_eq!(fs::read_to_string(&path).unwrap(), long);
        assert_eq!(out[4..], os(&["-vf", "null", "out.mp4"])[..]);
        drop(files);
        assert!(!path.exists(), "removed after the run");
        // Before FFmpeg 7: the script options.
        let old = Caps {
            version: Some((6, 1)),
            ..Caps::default()
        };
        let (out, _f) = with_graph_files(os(&["-vf", &long]), &old).unwrap();
        assert_eq!(out[0], "-filter_script:v");
        // A command line too long as a whole: every graph of some size goes.
        let mid = "null,".repeat(100) + "null";
        let mut many = Vec::new();
        for _ in 0..60 {
            many.extend(os(&["-filter_complex", &mid]));
        }
        assert!(line_len(&many) > LINE_MAX);
        let (out, _f) = with_graph_files(many, &caps).unwrap();
        assert!(line_len(&out) < LINE_MAX);
    }
}
