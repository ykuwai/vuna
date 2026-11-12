//! Cutting one video without re-encoding it (phase E4 of `docs/ja/photo-design.md`, research in
//! `docs/research/video-edit-2026-10.md`).
//!
//! | Need | Item |
//! |---|---|
//! | Which parts of the source are kept, with undo and redo | [`EditList`] |
//! | The sound: the original plus recorded and imported clips | [`AudioTimeline`] |
//! | Every packet of the source, from `ffprobe` | [`MediaIndex`] |
//! | Kept ranges turned into exact packet ranges per stream | [`plan()`], [`ExportPlan`] |
//! | Running the export off the UI thread | [`Backend`], [`Ffmpeg`], [`ExportJob`] |
//! | Temporary files left by a crash, removed later | [`leftovers`] |
//! | The name of the new file | [`naming`] |
//! | Audio peaks for the strip's waveform | [`PeakBuilder`], [`Ffmpeg::waveform`] |
//! | An edit remembered next to its video, and the list of edited videos | [`sidecar`], [`EditStore`] |
//! | Mosaic, blur or colour over moving parts of the picture, and their filters | [`mask`], [`plan_with_masks`] |
//! | Lanes of masks and videos over the picture | [`lane`] |
//! | A sound that runs on after the end of the video, the picture meanwhile | [`tail`], [`TailMode`] |
//! | Videos placed over the picture, their filters and the player's tracks | [`overlay`], [`OverlayClip`] |
//!
//! Times. The UI and the edit list speak *media seconds*: 0 is the start of the file as mpv's
//! `time-pos` shows it, which is the container's `start_time` (an MPEG-TS file often starts at
//! 1.4 s). Packets keep the source's own ticks in the stream's time base. [`MediaIndex`] converts
//! between the two in one place.
//!
//! Safety. Nothing here writes to or deletes the source. An export writes a temporary file in the
//! destination folder and publishes it under a name that did not exist, never replacing a file.
//! The temporary file is noted in a ledger of the app's own while it exists ([`TempLedger`]),
//! and ffmpeg does not outlive the export: dropping an [`ExportJob`] kills it.
//!
//! The crate is pure Rust apart from spawning `ffmpeg` and `ffprobe`; no GUI, no mpv. The app
//! reaches it through `edit_host.rs` only (D-110).

pub mod audio;
pub mod backend;
pub mod cleanup;
pub mod edl;
pub mod ffmpeg;
pub mod fx;
mod graph;
pub mod index;
pub mod job;
pub mod join;
pub mod keyframe;
pub mod lane;
pub mod leftovers;
pub mod mask;
pub mod naming;
pub mod overlay;
pub mod peaks;
pub mod plan;
pub mod portable_path;
pub mod scan;
pub mod sidecar;
mod span;
pub mod speed;
pub mod store;
pub mod tail;
pub mod time;
pub mod transition;
pub mod wav;

/// A new id: one more than the largest of `ids` (1 with none), so none is reused while a larger
/// one exists.
pub(crate) fn fresh_id(ids: impl IntoIterator<Item = u64>) -> u64 {
    ids.into_iter().max().map_or(1, |m| m + 1)
}

/// Sets `slot` to `value`; `false` when it was that already (no change, no undo step).
pub(crate) fn change<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        return false;
    }
    *slot = value;
    true
}

pub use audio::{
    AudioClip, AudioTimeline, ClipKind, ClipMode, GainRegion, Lane, Layer, MAX_PERCENT, MIN_REGION,
    OriginalAudio, Piece, REGION_FADE, Track, TrackKind, db_to_percent, percent_to_db,
};
pub use backend::{
    Backend, CancelFlag, ExportError, ExportOptions, ExportRequest, ExportResult, Progress,
    Quality, Stage, VerifyProblem, VerifyReport,
};
pub use edl::{EditList, Layers, MAX_HOLD, Segment, TrimEdge};
pub use ffmpeg::{Ffmpeg, RgbFrame};
pub use index::{Chapter, IndexError, MediaIndex, NO_TS, Packet, StreamInfo, StreamKind};
pub use job::ExportJob;
pub use join::{JoinLook, JoinMode, JoinRequest, Joined};
pub use leftovers::TempLedger;
pub use mask::{Mask, MaskKey, MaskKind, MaskShape, Picture};
pub use overlay::{Fit, OverlayClip, OverlayMedia};
pub use peaks::{PeakBuilder, Peaks};
pub use plan::{
    AudioMix, ExportPlan, KeptPlan, PacketRange, PlanError, PlanOptions, PlanWarning, Precision,
    Selector, StreamPlan, VideoPiece, encoded_seconds, is_audio_only, plan, plan_with_masks,
};
pub use sidecar::{EditState, Sidecar};
pub use speed::SpeedRange;
pub use store::{EditStore, IndexEntry, Listed};
pub use tail::TailMode;
pub use time::TimeBase;
pub use transition::Transition;
