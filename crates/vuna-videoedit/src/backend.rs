//! What an export backend does, so the sidecar ffmpeg can be swapped for another one (a pure
//! Rust MP4 copier, a linked libav) without touching the planner or the UI.

use crate::index::{MediaIndex, StreamKind};
use crate::leftovers::TempLedger;
use crate::plan::{ExportPlan, PlanError, Precision};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Shared between the UI and a worker: set once to stop.
#[derive(Clone, Debug, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> CancelFlag {
        CancelFlag::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Reading the packet index.
    Index,
    /// Copying (fast mode, or the copied pieces of smart mode).
    Copy,
    /// Re-encoding piece `piece` of `of` (smart mode) or everything (exact mode, `of == 1`).
    Encode { piece: usize, of: usize },
    /// Joining the pieces (smart mode).
    Join,
    /// Checking the new file.
    Verify,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// Of the whole export, 0 to 1.
    pub fraction: f64,
}

/// One export.
#[derive(Clone, Debug)]
pub struct ExportRequest {
    pub source: PathBuf,
    pub index: Arc<MediaIndex>,
    pub plan: ExportPlan,
    /// Where the new file goes. `None`: next to the source, named by [`crate::naming`].
    pub dest_dir: Option<PathBuf>,
    /// The new file's name without its extension, as the user typed it. `None`: the name of a
    /// cut ([`crate::naming::cut_file_name`]). Either way a taken name gets the next number
    /// ([`crate::naming::named_file`]): nothing is ever replaced.
    pub dest_name: Option<String>,
    /// Where the temporary files made in the destination folder are noted while they exist.
    pub temps: TempLedger,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VerifyProblem {
    /// The new file's duration differs from the plan by more than the tolerance.
    DurationOff { expected: f64, actual: f64 },
    /// Audio and video start this far apart (seconds, positive: audio later).
    AvOffset(f64),
    /// Decode timestamps go backwards in this container stream.
    NonMonotonic { stream: usize },
    /// A hole in the presentation times of this stream at this output time.
    Gap { stream: usize, at: f64 },
    /// A stream kind the plan has is missing from the file.
    MissingStream(StreamKind),
    /// ffprobe could not read the new file.
    Unreadable(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VerifyReport {
    pub expected_duration: f64,
    pub duration: f64,
    pub problems: Vec<VerifyProblem>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct ExportResult {
    pub path: PathBuf,
    pub bytes: u64,
    pub elapsed: Duration,
    pub report: VerifyReport,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// No usable ffmpeg and ffprobe were found.
    #[error("ffmpeg was not found")]
    ToolMissing,
    /// ffmpeg was found but lacks something (a bitstream filter, an encoder).
    #[error("ffmpeg {path} lacks {missing}")]
    ToolTooOld { path: PathBuf, missing: String },
    #[error("the file could not be read: {0}")]
    Probe(String),
    #[error("{0}")]
    Unsupported(String),
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error("{op} {path}: {source}")]
    Io {
        op: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("not enough free space: {needed} bytes needed, {available} available")]
    NoSpace { needed: u64, available: u64 },
    #[error("the folder cannot be written: {0}")]
    ReadOnly(PathBuf),
    #[error("cancelled")]
    Cancelled,
    /// ffmpeg failed; `log` is the end of its error output.
    #[error("ffmpeg failed ({status:?}): {log}")]
    Ffmpeg { status: Option<i32>, log: String },
    /// One video of a join went wrong; `index` counts from 1.
    #[error("video {index} of {total} ({}): {source}", .path.display())]
    Clip {
        index: usize,
        total: usize,
        path: PathBuf,
        source: Box<ExportError>,
    },
    #[error("no free file name next to {0}")]
    NoFreeName(PathBuf),
    /// A video placed over the picture is not where the edit says.
    #[error("the video placed over the picture is missing: {0}")]
    OverlayMissing(PathBuf),
}

/// How much the picture is squeezed when it is made again (exact mode).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Whatever the export needs: a copy when it can be one, else the high setting.
    #[default]
    Keep,
    /// Close to the original: big files.
    High,
    /// Looks fine, smaller files.
    Standard,
    /// Small files, for sharing or slow connections.
    Small,
}

impl Quality {
    /// How the size of the file compares with the high setting (for a size estimate).
    pub fn size_factor(self) -> f64 {
        match self {
            Quality::Keep | Quality::High => 1.0,
            Quality::Standard => 0.55,
            Quality::Small => 0.3,
        }
    }

    /// What is added to the encoder's high-quality `-crf` (libx264, libx265, libvpx-vp9): a
    /// higher number is a smaller file.
    pub fn crf_offset(self) -> u32 {
        match self {
            Quality::Keep | Quality::High => 0,
            Quality::Standard => 5,
            Quality::Small => 10,
        }
    }
}

/// Choices for one export beyond its plan.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// How much the picture is squeezed when it is made again.
    pub quality: Quality,
    /// The picture is scaled down to this height (pixels) when it is taller; 0 leaves the size.
    /// Needs the picture to be made again (exact mode).
    pub max_height: u32,
    /// Leave out the container's location tags (the place a phone recorded the video, GPS
    /// coordinates: `location`, `com.apple.quicktime.location.*`), for a video masked for privacy
    /// or shared. Off by default: the export keeps the source's tags.
    pub strip_location: bool,
}

/// An export engine.
pub trait Backend: Send + Sync {
    /// A short name for logs.
    fn name(&self) -> &str;

    /// Reads the packet index of `source` (one read of the file, no decoding).
    fn probe(&self, source: &Path, cancel: &CancelFlag) -> Result<MediaIndex, ExportError>;

    /// Whether `precision` can be used for this file with this backend (the encoders it needs
    /// exist, the codec allows it). The message is for the log; the UI has its own words.
    fn supports(&self, precision: Precision, index: &MediaIndex) -> Result<(), String>;

    /// Runs the export: writes a temporary file in the destination folder, checks it, and
    /// publishes it under a free name. Calls `progress` from the calling thread. On error or
    /// cancel, no file is left behind and the source is untouched.
    fn export(
        &self,
        request: &ExportRequest,
        progress: &mut dyn FnMut(Progress),
        cancel: &CancelFlag,
    ) -> Result<ExportResult, ExportError>;

    /// [`Backend::export`] with `options`. A backend that has no use for them exports as
    /// [`Backend::export`] does.
    fn export_with(
        &self,
        request: &ExportRequest,
        options: &ExportOptions,
        progress: &mut dyn FnMut(Progress),
        cancel: &CancelFlag,
    ) -> Result<ExportResult, ExportError> {
        let _ = options;
        self.export(request, progress, cancel)
    }
}
