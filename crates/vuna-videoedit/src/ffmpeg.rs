//! The sidecar backend: `ffmpeg` and `ffprobe` executables run as child processes.
//!
//! Found in this order: the path from the settings (a file, or a folder holding both), the
//! folder of the running executable (and on macOS the bundle's `Contents/MacOS` and
//! `Contents/Helpers`), then `PATH`. A candidate is used only when `ffmpeg -h bsf=noise` lists
//! the `drop` option and `ffmpeg -h bsf=setts` exists (FFmpeg 5.1 or later); the encoders found
//! in `ffmpeg -encoders` decide whether the precise modes are offered.
//!
//! Fast mode is one ffmpeg run: `-copyts`, optionally `-ss` before the input, every selected
//! stream mapped with `-c copy`, and per output stream the bitstream filters
//! `noise=drop=<not(any range)>,setts=pts=PTS-<shift>:dts=DTS-<shift>`, where a range is
//! `gte(pos,lo)*lt(pos,hi)*gte(pts,floor)` (or `n` for ordinal selection, `pts` for subtitles)
//! and the shift is piecewise in the packet's own `PTS`. Commas inside the expressions are
//! escaped as `\,`. Never `setts=ts=`, which misbehaves on FFmpeg 6.1.
//!
//! Every run writes `-progress pipe:1 -nostats`, keeps the last 64 lines of stderr for the error,
//! and is killed on cancel. ffmpeg does not outlive vuna: on Unix it runs in a process group of
//! its own that is killed as a whole (on Linux it also gets `SIGKILL` when the thread that
//! started it ends, a crash included); on Windows it gets `CREATE_NO_WINDOW` and joins a job
//! object that kills it when vuna exits, however it exits.

mod command;
mod fx;

pub(crate) use command::is_location_tag;
mod locate;
mod mix;
mod run;
mod script;
mod smart;
mod still;
mod verify;
mod waveform;

pub use command::{bsf_chain, fast_args};
pub use locate::{Caps, ScriptStyle};
pub use still::RgbFrame;
// The runners (cancel, progress, last stderr lines, child killed with vuna) are shared with
// vuna-cast, which probes and remuxes with the same ffmpeg.
pub(crate) use run::run_ffmpeg_watched;
pub use run::{command, run_capture, run_ffmpeg, run_stream};
pub use verify::verify;

use crate::backend::{
    Backend, CancelFlag, ExportError, ExportOptions, ExportRequest, ExportResult, Progress, Stage,
};
use crate::index::{Chapter, MediaIndex};
use crate::leftovers::TempLedger;
use crate::naming::{self, Container};
use crate::plan::{ExportPlan, Precision};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Fast and exact runs map ffmpeg's progress to `0..COPY_END`; verifying takes the rest.
const COPY_END: f64 = 0.95;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A usable ffmpeg and ffprobe pair.
#[derive(Clone, Debug)]
pub struct Ffmpeg {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub caps: Caps,
}

impl Ffmpeg {
    /// Finds and checks the tools. `configured` is the settings path, if any.
    pub fn locate(configured: Option<&Path>) -> Result<Ffmpeg, ExportError> {
        locate::locate(configured)
    }

    /// [`Ffmpeg::locate`] with the folder of the running executable and the value of `PATH`
    /// given, so a test can look in a place of its choice without changing the environment.
    pub fn locate_with(
        configured: Option<&Path>,
        exe_dir: Option<&Path>,
        path_var: Option<&std::ffi::OsStr>,
    ) -> Result<Ffmpeg, ExportError> {
        locate::locate_with(configured, exe_dir, path_var, &[])
    }
}

/// Files removed when this goes out of scope, however the export ends (also on a panic). The
/// ones made in the destination folder are on the ledger while they exist.
#[derive(Default)]
pub(crate) struct TempFiles {
    files: Vec<PathBuf>,
    noted: Vec<PathBuf>,
    ledger: TempLedger,
}

impl TempFiles {
    pub(crate) fn new(ledger: TempLedger) -> TempFiles {
        TempFiles {
            files: Vec::new(),
            noted: Vec::new(),
            ledger,
        }
    }

    /// A file in the system's temporary folder.
    pub(crate) fn add(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    /// A file next to the user's video, just made.
    pub(crate) fn add_noted(&mut self, path: PathBuf) {
        self.ledger.record(&path);
        self.noted.push(path);
    }

    /// Writes `text` to a new file in the system's temporary folder ([`scratch_path`]).
    fn write(&mut self, what: &str, ext: &str, text: &str) -> Result<PathBuf, ExportError> {
        let path = scratch_path(what, ext);
        self.add(path.clone());
        fs::write(&path, text).map_err(|e| io_error("write", &path, e))?;
        Ok(path)
    }
}

/// A new name in the system's temporary folder: `vuna-<what>-<pid>-<n>.<ext>`.
pub(super) fn scratch_path(what: &str, ext: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("vuna-{what}-{}-{n}.{ext}", std::process::id()))
}

/// Appends `items` to an argument list.
pub(super) fn push(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

/// An ffprobe argument list: `items`, then `path`.
pub(super) fn probe_args(items: &[&str], path: &Path) -> Vec<OsString> {
    let mut args = Vec::new();
    push(&mut args, items);
    args.push(path.into());
    args
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        for p in &self.files {
            let _ = fs::remove_file(p);
        }
        for p in &self.noted {
            match fs::remove_file(p) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    tracing::warn!("temporary file {} not removed: {e}", p.display());
                }
                // Removed, or published under its new name.
                _ => self.ledger.forget(p),
            }
        }
    }
}

/// An ffmetadata file: the chapters on the output timeline, with the escapes the format needs
/// (`=`, `;`, `#`, `\` and a newline each get a backslash).
fn ffmetadata(chapters: &[Chapter]) -> String {
    let mut out = String::from(";FFMETADATA1\n");
    for c in chapters {
        let start = (c.start * 1000.0).round() as i64;
        let end = ((c.end * 1000.0).round() as i64).max(start + 1);
        out.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle="
        ));
        for ch in c.title.chars() {
            match ch {
                '=' | ';' | '#' | '\\' | '\n' => {
                    out.push('\\');
                    out.push(ch);
                }
                '\r' => {}
                _ => out.push(ch),
            }
        }
        out.push('\n');
    }
    out
}

/// Bytes available to this user on the file system of `dir`, `None` when unknown.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a valid C string and `st` is a plain struct that statvfs fills in.
    let st = unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut st) != 0 {
            return None;
        }
        st
    };
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

#[cfg(windows)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0_u64;
    let mut total = 0_u64;
    let mut free = 0_u64;
    // SAFETY: `wide` is NUL terminated and the three out pointers are valid for the call.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    (ok != 0).then_some(available)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn free_space(_dir: &Path) -> Option<u64> {
    None
}

fn io_error(op: &'static str, path: &Path, source: io::Error) -> ExportError {
    ExportError::Io {
        op,
        path: path.to_path_buf(),
        source,
    }
}

/// The part of the progress bar a run covers, from ffmpeg's output time.
fn fraction(secs: f64, plan: &ExportPlan) -> f64 {
    if plan.duration > 0.0 {
        (secs / plan.duration).clamp(0.0, 1.0) * COPY_END
    } else {
        0.0
    }
}

impl Backend for Ffmpeg {
    fn name(&self) -> &str {
        "ffmpeg"
    }

    fn probe(&self, source: &Path, cancel: &CancelFlag) -> Result<MediaIndex, ExportError> {
        run::probe_index(&self.ffprobe, source, cancel)
    }

    fn supports(&self, precision: Precision, index: &MediaIndex) -> Result<(), String> {
        // A song is copied in pieces, never made again.
        if crate::plan::is_audio_only(index) {
            return match precision {
                Precision::Fast => Ok(()),
                _ => Err("a file of sound only is copied as it is".into()),
            };
        }
        let Some(video) = index.main_video() else {
            return Err("the file has no video stream".into());
        };
        let info = &index.streams[video];
        match precision {
            Precision::Fast => Ok(()),
            Precision::Exact => {
                if info.codec == "hevc" && info.is_ten_bit() {
                    if !self.caps.libx265 {
                        return Err("this ffmpeg has no libx265 encoder".into());
                    }
                } else if !self.caps.libx264 && !self.caps.h264_videotoolbox {
                    return Err("this ffmpeg has no libx264 encoder".into());
                }
                if !self.caps.aac {
                    return Err("this ffmpeg has no aac encoder".into());
                }
                Ok(())
            }
            Precision::Smart => smart::supports(&self.caps, info),
        }
    }

    fn export(
        &self,
        request: &ExportRequest,
        progress: &mut dyn FnMut(Progress),
        cancel: &CancelFlag,
    ) -> Result<ExportResult, ExportError> {
        self.export_with(request, &ExportOptions::default(), progress, cancel)
    }

    fn export_with(
        &self,
        request: &ExportRequest,
        options: &ExportOptions,
        progress: &mut dyn FnMut(Progress),
        cancel: &CancelFlag,
    ) -> Result<ExportResult, ExportError> {
        let started = Instant::now();
        // The bar never goes back: ffmpeg's output time can step back a little at the end of a
        // piece, and a run that has just reported its end is followed by the next one's start.
        let mut highest = 0.0_f64;
        let mut progress = |p: Progress| {
            highest = highest.max(p.fraction);
            progress(Progress {
                fraction: highest,
                ..p
            });
        };
        let progress = &mut progress;
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let (container, request) = self.ready(request, cancel)?;
        let plan = &request.plan;
        let dir = request
            .dest_dir
            .clone()
            .unwrap_or_else(|| naming::default_dir(&request.source));
        let stem = request
            .source
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "video".into());

        // Everything made from here on is removed when `files` goes out of scope.
        let mut files = TempFiles::new(request.temps.clone());
        let named = request
            .dest_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let first_name = match named {
            Some(n) => naming::named_file(n, &container.extension, 1),
            None => naming::cut_file_name(&stem, &container.extension, 1),
        };
        let tmp = match vuna_edit::create_temp_file(&dir, &first_name) {
            Ok((path, _)) => {
                files.add_noted(path.clone());
                path
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
                ) =>
            {
                return Err(ExportError::ReadOnly(dir));
            }
            Err(e) => return Err(io_error("create a temporary file in", &dir, e)),
        };
        let needed = (plan.estimated_bytes as f64 * 1.05) as u64 + (1 << 20);
        if let Some(available) = free_space(&dir)
            && available < needed
        {
            return Err(ExportError::NoSpace { needed, available });
        }
        let chapters = if plan.chapters.is_empty() {
            None
        } else {
            Some(files.write("chapters", "txt", &ffmetadata(&plan.chapters))?)
        };

        progress(Progress {
            stage: Stage::Copy,
            fraction: 0.0,
        });
        let job = Cut {
            request: &request,
            container: &container,
            dir: &dir,
            out: &tmp,
            chapters: chapters.as_deref(),
            options,
        };
        self.write_cut(&job, &mut files, progress, cancel)?;

        progress(Progress {
            stage: Stage::Verify,
            fraction: COPY_END,
        });
        let report = verify::verify(&self.ffprobe, &tmp, plan, cancel);
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let path = publish(&tmp, &dir, &stem, named, &container.extension)?;
        progress(Progress {
            stage: Stage::Verify,
            fraction: 1.0,
        });
        Ok(ExportResult {
            bytes: fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
            path,
            elapsed: started.elapsed(),
            report,
        })
    }
}

/// What one export writes: the cut of `request` into `out` (a temporary file in `dir`).
struct Cut<'a> {
    request: &'a ExportRequest,
    container: &'a Container,
    dir: &'a Path,
    out: &'a Path,
    /// An ffmetadata file with the plan's chapters.
    chapters: Option<&'a Path>,
    options: &'a ExportOptions,
}

/// Publishes `tmp` in `dir` under the first free name of a cut of `stem` (or of the name the
/// user gave, `named`).
fn publish(
    tmp: &Path,
    dir: &Path,
    stem: &str,
    named: Option<&str>,
    extension: &str,
) -> Result<PathBuf, ExportError> {
    for n in 1..=9999 {
        let name = match named {
            Some(named) => naming::named_file(named, extension, n),
            None => naming::cut_file_name(stem, extension, n),
        };
        let dest = dir.join(name);
        match vuna_edit::publish_new_file(tmp, &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_error("publish", &dest, e)),
        }
    }
    Err(ExportError::NoFreeName(dir.to_path_buf()))
}

impl Ffmpeg {
    /// Checks that this ffmpeg can export `request` (the precision, the new sound's encoder and
    /// filters, the files of the sound and of the overlays), and the container it goes to. The
    /// request comes back with the mix told which clip files are mono (read here: the planner
    /// reads no files).
    fn ready(
        &self,
        request: &ExportRequest,
        cancel: &CancelFlag,
    ) -> Result<(Container, ExportRequest), ExportError> {
        let (plan, index) = (&request.plan, &*request.index);
        self.supports(plan.precision, index)
            .map_err(ExportError::Unsupported)?;
        let container: Container = match plan.precision {
            Precision::Exact => command::exact_container(&request.source, index, &self.caps),
            _ => naming::container_for(&request.source, &index.format_name),
        };
        let mut request = request.clone();
        if let Some(mix) = request.plan.audio_mix.as_mut() {
            let (name, ok) = command::sound_encoder(&container, &self.caps);
            if !ok {
                return Err(ExportError::Unsupported(format!(
                    "this ffmpeg has no {name} encoder for the new sound"
                )));
            }
            self.check_mix(mix)?;
            mix.mono_clips = self.mono_files(mix, cancel);
            mix.fx_latency = self.fx_latency(mix, cancel);
        }
        if let Some(o) = plan.overlays.iter().find(|o| !o.file.is_file()) {
            return Err(ExportError::OverlayMissing(o.file.clone()));
        }
        Ok((container, request))
    }

    /// Writes the cut into `job.out`: one run (fast and exact mode) or the smart mode's pieces
    /// and join.
    fn write_cut(
        &self,
        job: &Cut<'_>,
        files: &mut TempFiles,
        progress: &mut dyn FnMut(Progress),
        cancel: &CancelFlag,
    ) -> Result<(), ExportError> {
        let request = job.request;
        let (plan, index) = (&request.plan, &*request.index);
        let (args, stage) = match plan.precision {
            Precision::Smart => return smart::run(self, job, files, progress, cancel),
            Precision::Fast if !plan.masks.is_empty() || !plan.overlays.is_empty() => {
                // A copy draws nothing: masks and overlays come with a smart or exact plan
                // (`plan_with_masks`); never export a fast plan that has them.
                return Err(ExportError::Unsupported(
                    "masks and videos over the picture need a smart or exact export".into(),
                ));
            }
            Precision::Fast => (
                command::fast_args(
                    plan,
                    index,
                    &request.source,
                    job.out,
                    job.container,
                    job.chapters,
                ),
                Stage::Copy,
            ),
            Precision::Exact => (
                command::exact_args(
                    plan,
                    index,
                    &self.caps,
                    &request.source,
                    job.out,
                    job.container,
                    job.chapters,
                    job.options,
                )
                .map_err(ExportError::Unsupported)?,
                Stage::Encode { piece: 1, of: 1 },
            ),
        };
        let mut args = args;
        command::output_options(&mut args, job.options);
        self.run(args, cancel, &mut |secs| {
            progress(Progress {
                stage,
                fraction: fraction(secs, plan),
            });
        })
    }

    /// One ffmpeg run with the usual quiet and progress options.
    fn run(
        &self,
        args: Vec<OsString>,
        cancel: &CancelFlag,
        on_time: &mut dyn FnMut(f64),
    ) -> Result<(), ExportError> {
        // Long graphs are read from files (the command line has a length limit).
        let (args, _graphs) = script::with_graph_files(args, &self.caps)
            .map_err(|e| io_error("write a filter graph in", &std::env::temp_dir(), e))?;
        let mut cmd = run::command(&self.ffmpeg);
        // Quiet, no stdin, machine readable progress on stdout.
        cmd.args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-nostats",
            "-progress",
            "pipe:1",
        ])
        .args(args);
        tracing::debug!(?cmd, "ffmpeg");
        run::run_ffmpeg(&mut cmd, cancel, on_time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmetadata_escapes() {
        let text = ffmetadata(&[
            Chapter {
                start: 0.0,
                end: 1.5,
                title: "a=b;c#d\\e".into(),
            },
            Chapter {
                start: 1.5,
                end: 1.5,
                title: "line1\nline2".into(),
            },
        ]);
        assert_eq!(
            text,
            ";FFMETADATA1\n\
             [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=a\\=b\\;c\\#d\\\\e\n\
             [CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=1501\ntitle=line1\\\nline2\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn free_space_of_a_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).unwrap() > 0);
        assert!(free_space(Path::new("/no/such/folder/here")).is_none());
    }

    #[test]
    fn temp_files_are_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x");
        fs::write(&p, b"1").unwrap();
        {
            let mut t = TempFiles::default();
            t.add(p.clone());
            t.add(dir.path().join("never-existed"));
        }
        assert!(!p.exists());
    }

    #[test]
    fn files_next_to_the_video_are_on_the_ledger_while_they_exist() {
        let dir = tempfile::tempdir().unwrap();
        let ledger_file = dir.path().join("ledger.json");
        let ledger = TempLedger::new(ledger_file.clone());
        let (tmp, file) = vuna_edit::create_temp_file(dir.path(), "clip edit.mp4").unwrap();
        drop(file);
        let published = dir.path().join("clip edit.mp4");
        {
            let mut t = TempFiles::new(ledger.clone());
            t.add_noted(tmp.clone());
            assert!(ledger_file.exists());
            assert_eq!(ledger.live(), std::slice::from_ref(&tmp));
            vuna_edit::publish_new_file(&tmp, &published).unwrap();
        }
        // Published: the new file stays, the ledger forgets the temporary name.
        assert!(published.exists());
        assert!(ledger.live().is_empty());
        assert!(!ledger_file.exists());
    }
}
