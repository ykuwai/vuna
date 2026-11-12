//! From kept time ranges and a [`MediaIndex`] to an [`ExportPlan`]: which packets of which
//! stream go into the new file, and where their timestamps land.
//!
//! The rules (each one has a unit test with a synthetic packet map):
//!
//! **Video, fast mode.** For a kept range `[a, b)` (media seconds):
//! - The start is a keyframe packet `k`: the last keyframe of the main video with presentation
//!   time `<= a` (plus 1 ms). A range that starts at or before the first keyframe starts at
//!   packet 0 (a file's leading packets are kept, so a file trimmed only at its end is identical
//!   up to the cut).
//! - The end is a *clean* boundary: cutting before packet `i` (decode order) is clean when the
//!   largest presentation time of packets `0..i` is smaller than the smallest of `i..n`, and `n`
//!   is always clean. Among clean boundaries after `k`, the one whose presentation end (the
//!   smallest pts of `i..n`, or the end of the last frame for `n`) is nearest to `b`. A range
//!   ending within half a frame of the file's end takes `n`.
//! - `pts_floor = pts[k]`: packets of the range shown before the keyframe (open GOP leading
//!   pictures, which reference the previous GOP) are dropped. Not set when the range starts at
//!   packet 0.
//! - The effective range is `[pts[k], presentation end)`. Ranges are processed in order; when a
//!   range's keyframe is not after the previous range's end packet, the two merge
//!   ([`PlanWarning::MergedCut`]: the removed part between them is shorter than the distance
//!   between keyframes and cannot be cut in fast mode). Empty ranges are dropped.
//! - `src_start = pts[k]`, `out_start` = the video output position so far, in the stream's
//!   ticks. The video output is contiguous: `out_start` of a range is the previous one's
//!   `out_start + (src_end - src_start)`.
//!
//! **Audio** (each selected audio stream on its own, all modes but [`Precision::Exact`]). Let `P`
//! be the packet duration. For every video range `r` in order, with the audio output position
//! `aout` so far (starting at 0):
//! - Where audio should start: the source time that belongs at `aout`, i.e.
//!   `vs_r + (aout - vout_r)` (in seconds). The start packet is the one whose pts is nearest to
//!   that, never before the previous range's end packet. The first range of the plan starts at
//!   packet 0 when the video starts at packet 0; then its shift keeps the source's own A/V
//!   relation exactly (`src_start` is the video start converted to audio ticks).
//! - Where audio should end: at output `vout_r + len_r`; the end boundary is the packet boundary
//!   nearest to that (the last range ending at the file end takes every remaining packet).
//! - So the A/V offset at every join stays within `P / 2` and never accumulates.
//! - `src_start` = pts of the start packet (or the video start, see above), `out_start` = `aout`
//!   in the audio's ticks; `aout` advances by the chosen packets' span.
//!
//! **Subtitles.** Selected by presentation time ([`Selector::Pts`]): packets with pts in the
//! effective video range, shifted like the video.
//!
//! **Selection.** A stream whose packets all have a byte position, strictly increasing, uses
//! [`Selector::Pos`]; otherwise [`Selector::Ordinal`] (TS and PS audio frames split by the
//! parser have no position; Matroska lacing repeats one). `seek_to` is set only when every
//! selected stream uses `Pos`: the earliest kept packet's decode time minus 2 s, in media seconds,
//! and `None` when that is under 1 s.
//!
//! **Chapters.** Each source chapter is clipped to the kept ranges and moved to the output
//! timeline; a chapter cut in two by a removed part stays one chapter from its first kept moment
//! to its last. Chapters that end up shorter than 0.5 s are dropped.
//!
//! **Precision::Exact.** No packet ranges for video and audio (the backend re-encodes them with
//! filters); `kept` holds the requested ranges unchanged; subtitles and chapters as above.
//!
//! **Precision::Smart** (H.264 only, progressive, no Dolby Vision; otherwise
//! [`PlanError::SmartUnavailable`]). For each range: if `a` is a keyframe (within half a frame),
//! like fast mode. Otherwise `video_pieces` gets `Encode { a .. next keyframe }` followed by
//! `Copy` of the fast mode range starting at that keyframe; when no keyframe follows inside the
//! range, the whole range is one `Encode`. The end is handled like fast mode, and if the clean end
//! is more than half a frame from `b`, an `Encode` of `[clean end, b)` follows. Audio is planned
//! against the exact requested ranges.
//!
//! **Overlays** (`plan/masks.rs`). Videos placed over the picture are drawn exactly as masks are:
//! only the GOPs their time ranges touch are made again (smart pieces, the rest copied), or the
//! whole video in exact mode.
//!
//! **Tail** (`plan/tail.rs`). When a clip of the sound is heard, or an overlay is shown, past the
//! end of the video, the output gets that much more picture after its last frame: the last frame
//! held or black ([`TailMode`]), whole frames ([`VideoPiece::Tail`]), with the overlays drawn
//! over it, and the mix runs on through it.

use crate::audio::AudioTimeline;
use crate::index::{Chapter, MediaIndex, Packet, StreamInfo, StreamKind, median_gap};
use crate::mask::Mask;
use crate::overlay::OverlayClip;
use crate::tail::TailMode;
use crate::time::TimeBase;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// How exact the cut points are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Precision {
    /// 高速: copy only, starts on keyframes, ends on clean boundaries.
    #[default]
    Fast,
    /// なるべく正確: re-encode only from a cut to the next keyframe.
    Smart,
    /// 完全に正確: re-encode everything.
    Exact,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanOptions {
    pub precision: Precision,
    /// Container indexes of the audio streams to keep. `None` keeps all.
    pub audio_streams: Option<Vec<usize>>,
    pub subtitles: bool,
    pub chapters: bool,
    /// More kept ranges than this are refused ([`PlanError::TooManySegments`]): the bitstream
    /// filter expressions must fit on a Windows command line.
    pub max_ranges: usize,
    /// The edit's sound, with the clips' files as absolute paths
    /// ([`AudioTimeline::resolved`]). When it changes the sound, the first audio stream is
    /// rebuilt from it ([`ExportPlan::audio_mix`]) while the picture is planned as always.
    #[serde(default)]
    pub audio: Option<AudioTimeline>,
    /// The picture after the end of the video, when a clip of `audio` or an overlay runs on
    /// past it.
    #[serde(default)]
    pub tail_mode: TailMode,
    /// Videos placed over the picture, with their files as absolute paths
    /// ([`crate::overlay::resolved`]): their stretches are made again with them drawn.
    #[serde(default)]
    pub overlays: Vec<OverlayClip>,
    /// Where the picture is asked to be held until at least, media seconds (0: not asked): the
    /// end of the video and the edit's hold ([`crate::EditList::hold`]).
    #[serde(default)]
    pub hold_until: f64,
    /// What is made at every join of kept parts. With one and more than one part kept, the whole
    /// video is made again ([`Precision::Exact`]) and each join overlaps the parts.
    #[serde(default)]
    pub transition: Option<crate::transition::Transition>,
    /// Parts played faster or slower ([`crate::speed`]). Where one touches a kept part, the whole
    /// video is made again ([`Precision::Exact`]) and the kept part is cut there.
    #[serde(default)]
    pub speeds: Vec<crate::speed::SpeedRange>,
}

impl Default for PlanOptions {
    fn default() -> Self {
        PlanOptions {
            precision: Precision::Fast,
            audio_streams: None,
            subtitles: true,
            chapters: true,
            max_ranges: 40,
            audio: None,
            tail_mode: TailMode::Hold,
            overlays: Vec::new(),
            hold_until: 0.0,
            transition: None,
            speeds: Vec::new(),
        }
    }
}

/// How the backend recognises a stream's packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Selector {
    /// By byte position (`pos`), which survives input seeking.
    Pos,
    /// By the packet's ordinal in the stream (`n`); the file is read from the start.
    Ordinal,
    /// By presentation time (subtitles).
    Pts,
}

/// One run of packets of one stream, `[first, end)` in the stream's decode order.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PacketRange {
    pub first: usize,
    pub end: usize,
    /// Also drop the range's packets shown before this pts (open GOP leading pictures).
    pub pts_floor: Option<i64>,
    /// The source pts (stream ticks) that lands at `out_start`.
    pub src_start: i64,
    /// Output pts in the stream's ticks; the output starts at 0.
    pub out_start: i64,
    /// Presentation end of the range in source ticks (exclusive).
    pub src_end: i64,
}

impl PacketRange {
    /// Ticks to subtract from a source timestamp of this range.
    pub fn shift(&self) -> i64 {
        self.src_start - self.out_start
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamPlan {
    /// Container index of the stream.
    pub stream: usize,
    pub kind: StreamKind,
    pub selector: Selector,
    pub ranges: Vec<PacketRange>,
}

/// The sound rebuilt from the edit's [`AudioTimeline`]: mixed over the source's timeline, then
/// cut at the kept ranges the picture really has (so the two stay together to the sample) and
/// encoded again (AAC; Opus in WebM). Only the sound is made again: the picture is copied (fast
/// and smart mode) exactly as without it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioMix {
    /// The container index of the source's audio stream the mix replaces; `None` when the
    /// source has no sound (the mix is a new track).
    pub stream: Option<usize>,
    pub timeline: AudioTimeline,
    /// The timeline's length: the source's, media seconds (longer with a tail: to its end).
    pub duration: f64,
    /// Where the original sound stops on the timeline (the source's length) when `duration`
    /// runs on past it; `None`: at `duration`.
    #[serde(default)]
    pub original_end: Option<f64>,
    /// The mix's sample rate and channel layout: the source sound's where sane.
    pub rate: u32,
    pub layout: String,
    /// Media time 0 in the source's own timestamps (`-copyts`), seconds.
    pub start_secs: f64,
    /// The kept ranges as the picture has them (their effective ends), media seconds, in order.
    pub cuts: Vec<(f64, f64)>,
    /// Clip files whose sound is mono, filled in by the backend right before it mixes (the
    /// planner reads no files): into a stereo mix they go to both sides at their own level
    /// (`pan`), not 3 dB down as ffmpeg's upmix would put them.
    #[serde(default)]
    pub mono_clips: Vec<PathBuf>,
    /// How many samples the noise filter delays what it makes at `rate`, filled in by the backend
    /// when a layer uses it (0: none or unknown).
    #[serde(default)]
    pub fx_latency: u32,
    /// Keep the sum below -1 dBFS with a limiter where layers playing together (or a gain above
    /// 0 dB) can go over full scale. On for every planned mix; with nothing that can go over,
    /// no limiter is put in and the sound stays sample exact.
    #[serde(default = "yes")]
    pub limit: bool,
}

fn one() -> f64 {
    1.0
}

fn yes() -> bool {
    true
}

/// Bytes per second of a rebuilt sound track (192 kbit/s).
pub const MIX_BYTES_PER_SEC: f64 = 24_000.0;
/// How many times faster than real time the sound is decoded, mixed and encoded, for the
/// estimate.
const MIX_SPEED: f64 = 150.0;

/// The rate and layout a mix of `stream` (a position in `index.streams`) uses.
fn mix_format(index: &MediaIndex, stream: Option<usize>) -> (u32, String) {
    let Some(s) = stream.map(|p| &index.streams[p]) else {
        return (48_000, "stereo".into());
    };
    let rate = s
        .sample_rate
        .filter(|r| (8_000..=96_000).contains(r))
        .unwrap_or(48_000);
    let layout = match s.channel_layout.as_deref() {
        Some(l) if !l.is_empty() && l != "unknown" && s.channels.is_none_or(|c| c <= 8) => {
            l.to_string()
        }
        _ => match s.channels {
            Some(1) => "mono".into(),
            _ => "stereo".into(),
        },
    };
    (rate, layout)
}

impl AudioMix {
    /// A mix of `timeline` replacing the audio stream at `pos` of `index` (a new track when
    /// `None`), over the source's length, cut at `cuts`.
    fn of(
        index: &MediaIndex,
        pos: Option<usize>,
        timeline: AudioTimeline,
        cuts: Vec<(f64, f64)>,
    ) -> AudioMix {
        let (rate, layout) = mix_format(index, pos);
        AudioMix {
            stream: pos.map(|p| index.streams[p].index),
            timeline,
            duration: index.duration_secs,
            original_end: None,
            rate,
            layout,
            start_secs: index.start_secs,
            cuts,
            mono_clips: Vec::new(),
            fx_latency: 0,
            limit: true,
        }
    }
}

/// A mix of the whole timeline, uncut, for hearing the result while editing, running on at
/// least to `end` (media seconds): to the end of the last clip, or of an overlay, when that is
/// past the end of the video (the tail), silent after the sound.
pub fn preview_mix_to(index: &MediaIndex, timeline: &AudioTimeline, end: f64) -> AudioMix {
    let pos = first_audio(index);
    let mut mix = AudioMix::of(index, pos, timeline.clone(), Vec::new());
    mix.duration = index
        .duration_secs
        .max(crate::tail::sound_end(timeline))
        .max(if end.is_finite() { end } else { 0.0 });
    mix.original_end = (mix.duration > index.duration_secs).then_some(index.duration_secs);
    mix.cuts = vec![(0.0, mix.duration)];
    mix
}

/// One requested range and where it really lands (video).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptPlan {
    /// How fast this part is played (1: as it is). Exact mode only.
    #[serde(default = "one")]
    pub speed: f64,
    /// As asked, media seconds.
    pub requested: (f64, f64),
    /// Where it really starts and ends (a fast copy starts on a keyframe and ends on a clean
    /// boundary), media seconds.
    pub effective: (f64, f64),
    /// Where it starts in the output, seconds.
    pub out_start: f64,
}

/// A piece of the video in smart mode, in output order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum VideoPiece {
    /// Copied packets of the main video.
    Copy(PacketRange),
    /// Re-encoded from `start` to `end`, media seconds of the source; placed at `out_start`
    /// seconds of the output.
    Encode {
        start: f64,
        end: f64,
        out_start: f64,
    },
    /// After the end of the picture while the sound or an overlay runs on: the frame shown last
    /// before `at` (media seconds) held, or black (`black`), `frames` frames (`secs` long) placed
    /// at `out_start` seconds of the output. Its first frame is at `start` on the timeline
    /// (media seconds; the end of the video, or `at` when the kept part reaches it), where the
    /// overlays shown over it are placed. Always the last piece. In exact mode it is the only
    /// piece, telling the backend to pad the picture.
    Tail {
        at: f64,
        frames: usize,
        secs: f64,
        out_start: f64,
        black: bool,
        #[serde(default)]
        start: f64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlanWarning {
    /// The removed part around `at` (media seconds) is shorter than the keyframe distance: in
    /// fast mode it stays in.
    MergedCut { at: f64 },
    /// The start of kept range `range` moved by `by` seconds (positive: later) to a keyframe.
    StartMoved { range: usize, by: f64 },
    /// The end of kept range `range` moved by `by` seconds to a clean boundary.
    EndMoved { range: usize, by: f64 },
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PlanError {
    #[error("nothing is kept")]
    NothingKept,
    #[error("the file has no video stream to cut by")]
    NoVideo,
    #[error("the video has no keyframe")]
    NoKeyframe,
    #[error("more than {max} kept parts")]
    TooManySegments { max: usize },
    #[error("smart cut is not available: {0}")]
    SmartUnavailable(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExportPlan {
    pub precision: Precision,
    pub kept: Vec<KeptPlan>,
    /// Copied streams (video only in fast mode; audio and subtitles in fast and smart mode;
    /// subtitles only in exact mode).
    pub streams: Vec<StreamPlan>,
    /// Smart mode only: the main video in output order.
    pub video_pieces: Vec<VideoPiece>,
    /// Container indexes of the audio streams in the output (copied or re-encoded), in order.
    pub audio_streams: Vec<usize>,
    /// On the output timeline.
    pub chapters: Vec<Chapter>,
    /// Output duration (video), seconds.
    pub duration: f64,
    /// Bytes of the selected packets plus a small container overhead (exact mode: scaled from
    /// the source's bit rate).
    pub estimated_bytes: u64,
    /// `-ss` before the input, media seconds.
    pub seek_to: Option<f64>,
    pub warnings: Vec<PlanWarning>,
    /// Nothing is removed and the whole file is kept.
    pub identity: bool,
    /// The sound made again from the edit's audio timeline, when it changes the sound. Its
    /// stream is then not among the copied `streams` (but still in `audio_streams`).
    #[serde(default)]
    pub audio_mix: Option<AudioMix>,
    /// Drawn on the picture ([`plan_with_masks`]): on the re-encoded pieces in smart mode, on
    /// everything in exact mode.
    #[serde(default)]
    pub masks: Vec<Mask>,
    /// Drawn over the picture after the masks, like them (and over the tail).
    #[serde(default)]
    pub overlays: Vec<OverlayClip>,
    /// Exact mode: how each kept part is joined to the next (`kept.len() - 1` entries; `None`
    /// is a plain cut). Empty without a transition.
    #[serde(default)]
    pub joins: Vec<Option<crate::transition::Join>>,
    /// A file of sound only, cut by its first audio stream (`plan/audio_only.rs`): no picture
    /// is promised, and the length is the sound's.
    #[serde(default)]
    pub audio_only: bool,
}

/// Plans an export of `keep` (media seconds, sorted, not overlapping; adjacent ranges are merged
/// first, and everything is clamped to the file's duration).
pub fn plan(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
) -> Result<ExportPlan, PlanError> {
    plan_with_masks(index, keep, options, &[])
}

/// A rough export time in seconds, for the UI: fast mode reads the selected bytes at an assumed
/// 250 MB/s; smart mode adds the re-encoded seconds; exact mode encodes at a speed scaled from
/// 8x real time for 1080p30 on the pixel rate.
pub fn estimate_seconds(plan: &ExportPlan, index: &MediaIndex) -> f64 {
    const READ_BYTES_PER_SEC: f64 = 250e6;
    let read = plan.estimated_bytes as f64 / READ_BYTES_PER_SEC;
    let encoded = encoded_seconds(plan);
    let mixed = plan
        .audio_mix
        .as_ref()
        .map_or(0.0, |m| m.duration / MIX_SPEED);
    read + encoded / encode_speed(index) + mixed
}

/// The seconds of video a plan makes again (0 for a copy, everything for an exact export).
pub fn encoded_seconds(plan: &ExportPlan) -> f64 {
    match plan.precision {
        Precision::Fast => 0.0,
        Precision::Exact => plan.duration,
        Precision::Smart => plan
            .video_pieces
            .iter()
            .map(|p| match p {
                VideoPiece::Encode { start, end, .. } => (end - start).max(0.0),
                VideoPiece::Tail { secs, .. } => *secs,
                VideoPiece::Copy(_) => 0.0,
            })
            .sum(),
    }
}

/// Encoding speed as a multiple of real time: 8x for 1080p30, scaled on the pixel rate.
fn encode_speed(index: &MediaIndex) -> f64 {
    let Some(v) = index.main_video() else {
        return 8.0;
    };
    let s = &index.streams[v];
    let pixels = f64::from(s.width.unwrap_or(1920)) * f64::from(s.height.unwrap_or(1080));
    let fps = s
        .avg_frame_rate
        .map_or(30.0, |(n, d)| n as f64 / d as f64)
        .max(1.0);
    (8.0 * (1920.0 * 1080.0 * 30.0) / (pixels.max(1.0) * fps)).max(0.05)
}

/// Fixed container overhead added to every estimate.
const OVERHEAD_BYTES: f64 = 64.0 * 1024.0;

/// A packet's decode-order timestamp with gaps filled from the previous one.
fn timestamps(pk: &[Packet]) -> Vec<i64> {
    let mut last = 0;
    pk.iter()
        .map(|p| {
            last = p.time().unwrap_or(last);
            last
        })
        .collect()
}

fn selector_of(pk: &[Packet]) -> Selector {
    let mut prev = -1;
    for p in pk {
        if p.pos <= prev {
            return Selector::Ordinal;
        }
        prev = p.pos;
    }
    Selector::Pos
}

fn range_bytes(pk: &[Packet], r: &PacketRange) -> u64 {
    pk[r.first.min(pk.len())..r.end.min(pk.len())]
        .iter()
        .map(|p| u64::from(p.size))
        .sum()
}

/// Sorted, clamped, merged and non-trivial kept ranges.
fn normalize(keep: &[(f64, f64)], duration: f64) -> Vec<(f64, f64)> {
    let v: Vec<(f64, f64)> = keep
        .iter()
        .map(|&(a, b)| (a.max(0.0), b.min(duration)))
        .filter(|(a, b)| a.is_finite() && b.is_finite() && b > a)
        .collect();
    let mut out = crate::span::merge(v, 1e-6);
    out.retain(|(a, b)| b - a >= 0.001);
    out
}

/// The main video's packets with the prefix and suffix arrays the cut rules need.
struct Video<'a> {
    pk: &'a [Packet],
    pts: Vec<i64>,
    /// `pmin[i]`: smallest pts of packets `i..n`.
    pmin: Vec<i64>,
    /// Clean cut positions in increasing order, `n` included.
    clean: Vec<usize>,
    /// Keyframes as (pts, packet), sorted by pts.
    keys: Vec<(i64, usize)>,
    end_all: i64,
    /// Half a frame in ticks.
    hf: i64,
    /// One millisecond in ticks.
    ms: i64,
}

impl<'a> Video<'a> {
    fn new(pk: &'a [Packet], tb: TimeBase) -> Video<'a> {
        let n = pk.len();
        let pts = timestamps(pk);
        let mut sorted = pts.clone();
        sorted.sort_unstable();
        let gap = median_gap(&sorted).unwrap_or_else(|| tb.ticks(1.0 / 30.0).max(1));
        let mut pmax = vec![i64::MIN; n + 1];
        for i in 0..n {
            pmax[i + 1] = pmax[i].max(pts[i]);
        }
        let mut pmin = vec![i64::MAX; n + 1];
        for i in (0..n).rev() {
            pmin[i] = pmin[i + 1].min(pts[i]);
        }
        let mut clean: Vec<usize> = (1..n).filter(|&i| pmax[i] < pmin[i]).collect();
        clean.push(n);
        let mut keys: Vec<(i64, usize)> =
            (0..n).filter(|&i| pk[i].key).map(|i| (pts[i], i)).collect();
        keys.sort_unstable();
        let end_all = (0..n)
            .map(|i| {
                pts[i]
                    + if pk[i].duration > 0 {
                        pk[i].duration
                    } else {
                        gap
                    }
            })
            .max()
            .unwrap_or(0);
        Video {
            pk,
            pts,
            pmin,
            clean,
            keys,
            end_all,
            hf: (gap / 2).max(1),
            ms: tb.ticks(0.001),
        }
    }

    fn n(&self) -> usize {
        self.pk.len()
    }

    /// Presentation end of a range that stops before packet `i`.
    fn pend(&self, i: usize) -> i64 {
        if i < self.n() {
            self.pmin[i]
        } else {
            self.end_all
        }
    }

    /// The start of a range as a packet index: the keyframe at or before `ta`, or packet 0 at
    /// the file's start.
    fn start_packet(&self, ta: i64) -> usize {
        let keys = &self.keys;
        if ta <= keys[0].0 + self.ms {
            return 0;
        }
        let p = keys.partition_point(|x| x.0 <= ta + self.ms);
        keys[p.saturating_sub(1)].1
    }

    /// The clean end nearest to `tbk` after packet `k`.
    fn end_packet(&self, k: usize, tbk: i64) -> usize {
        let n = self.n();
        if tbk >= self.end_all - self.hf {
            return n;
        }
        let lo = self.clean.partition_point(|&i| i <= k);
        let s = &self.clean[lo..];
        let p = s.partition_point(|&i| self.pend(i) < tbk);
        let mut best: Option<usize> = None;
        for c in [p.checked_sub(1), Some(p)].into_iter().flatten() {
            if let Some(&i) = s.get(c)
                && best.is_none_or(|b| (self.pend(i) - tbk).abs() < (self.pend(b) - tbk).abs())
            {
                best = Some(i);
            }
        }
        best.unwrap_or(n)
    }

    /// The last clean end after `k` that does not run past `tbk` by more than half a frame.
    fn end_packet_within(&self, k: usize, tbk: i64) -> Option<usize> {
        let n = self.n();
        if tbk >= self.end_all - self.hf {
            return Some(n);
        }
        let lo = self.clean.partition_point(|&i| i <= k);
        let s = &self.clean[lo..];
        let p = s.partition_point(|&i| self.pend(i) <= tbk + self.hf);
        p.checked_sub(1).map(|c| s[c])
    }

    /// The first source tick of a range starting at packet `k`.
    fn start_ticks(&self, k: usize) -> i64 {
        if k == 0 { self.pmin[0] } else { self.pts[k] }
    }
}

/// One video range after planning: ticks of the video stream.
#[derive(Clone, Copy)]
struct VRange {
    src_start: i64,
    src_end: i64,
    out_start: i64,
    /// Starts at the very beginning of the file (audio starts at its first packet too).
    at_zero: bool,
    /// Ends at the file's end (audio takes every packet that remains).
    at_end: bool,
}

/// First index whose timestamp is `>= x`. Binary search when sorted, a scan otherwise.
fn lower_bound(ts: &[i64], sorted: bool, x: i64) -> usize {
    if sorted {
        ts.partition_point(|&t| t < x)
    } else {
        ts.iter().position(|&t| t >= x).unwrap_or(ts.len())
    }
}

fn plan_audio(index: &MediaIndex, pos: usize, vtb: TimeBase, vr: &[VRange]) -> Vec<PacketRange> {
    let Some(atb) = index.streams[pos].time_base else {
        return Vec::new();
    };
    let a = timestamps(&index.packets[pos]);
    let n = a.len();
    if n == 0 {
        return Vec::new();
    }
    let sorted = a.windows(2).all(|w| w[0] <= w[1]);
    let aend = index.presentation_end(pos).unwrap_or(a[n - 1]);
    let bound = |j: usize| if j < n { a[j] } else { aend };
    let mut out: Vec<PacketRange> = Vec::new();
    let (mut prev_end, mut aout) = (0usize, 0i64);
    for (r, v) in vr.iter().enumerate() {
        let vs = vtb.rescale(v.src_start, atb);
        let vo = vtb.rescale(v.out_start, atb);
        let vout_end = vtb.rescale(v.out_start + (v.src_end - v.src_start), atb);
        let (i, src_start) = if r == 0 && v.at_zero {
            (0, vs)
        } else {
            let want = vs + (aout - vo);
            if want >= aend {
                break;
            }
            let l = lower_bound(&a, sorted, want);
            let mut best: Option<usize> = None;
            for c in [l.checked_sub(1), Some(l)].into_iter().flatten() {
                if c < n
                    && c >= prev_end
                    && best.is_none_or(|b| (a[c] - want).abs() < (a[b] - want).abs())
                {
                    best = Some(c);
                }
            }
            let i = best.unwrap_or(prev_end);
            if i >= n {
                break;
            }
            (i, a[i])
        };
        let target = src_start + (vout_end - aout);
        let j = if v.at_end && r + 1 == vr.len() {
            n
        } else {
            let l = lower_bound(&a, sorted, target);
            let mut best = n;
            let mut best_d = i64::MAX;
            for c in [l.saturating_sub(1), l] {
                let j = c.clamp(i + 1, n);
                let d = (bound(j) - target).abs();
                if d < best_d {
                    best = j;
                    best_d = d;
                }
            }
            best
        };
        let src_end = bound(j);
        let range = PacketRange {
            first: i,
            end: j,
            pts_floor: None,
            src_start,
            out_start: aout,
            src_end,
        };
        match out.last_mut() {
            Some(last) if last.end == i && last.shift() == range.shift() => {
                last.end = j;
                last.src_end = src_end;
            }
            _ => out.push(range),
        }
        aout += src_end - src_start;
        prev_end = j;
    }
    out
}

fn plan_subtitles(
    index: &MediaIndex,
    pos: usize,
    vtb: TimeBase,
    vr: &[VRange],
) -> Vec<PacketRange> {
    let Some(stb) = index.streams[pos].time_base else {
        return Vec::new();
    };
    let t = timestamps(&index.packets[pos]);
    let sorted = t.windows(2).all(|w| w[0] <= w[1]);
    vr.iter()
        .map(|v| {
            let s0 = vtb.rescale(v.src_start, stb);
            let s1 = vtb.rescale(v.src_end, stb);
            let first = lower_bound(&t, sorted, s0);
            PacketRange {
                first,
                end: lower_bound(&t, sorted, s1).max(first),
                pts_floor: None,
                src_start: s0,
                out_start: vtb.rescale(v.out_start, stb),
                src_end: s1,
            }
        })
        .collect()
}

fn chapters_for(index: &MediaIndex, kept: &[KeptPlan]) -> Vec<Chapter> {
    let mut out = Vec::new();
    for c in &index.chapters {
        let (mut first, mut last) = (None, 0.0);
        for k in kept {
            let (s, e) = (c.start.max(k.effective.0), c.end.min(k.effective.1));
            if e > s {
                first.get_or_insert(k.out_start + (s - k.effective.0) / k.speed);
                last = k.out_start + (e - k.effective.0) / k.speed;
            }
        }
        if let Some(start) = first
            && last - start >= 0.5 - 1e-9
        {
            out.push(Chapter {
                start,
                end: last,
                title: c.title.clone(),
            });
        }
    }
    out
}

/// Why the main video `s` cannot be made again in pieces joined to copied ones (smart mode),
/// whatever the tools; `None` when it can.
pub(crate) fn smart_blocker(s: &StreamInfo) -> Option<String> {
    if s.codec != "h264" {
        Some(format!("the video is {}, smart cut needs h264", s.codec))
    } else if matches!(s.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt")) {
        Some("the video is interlaced".into())
    } else if s.dolby_vision {
        Some("the video has Dolby Vision".into())
    } else if s.has_b_frames > 2 {
        Some(format!(
            "the video reorders {} frames, smart cut handles two",
            s.has_b_frames
        ))
    } else if s.mirrored {
        // The join can only give the pieces a turn (`-display_rotation`), not a mirror.
        Some("the video is mirrored by its display matrix".into())
    } else {
        None
    }
}

fn check_smart(index: &MediaIndex, v: usize) -> Result<(), PlanError> {
    smart_blocker(&index.streams[v]).map_or(Ok(()), |why| Err(PlanError::SmartUnavailable(why)))
}

/// The audio stream a mix replaces when every stream is kept: the first one (a position in
/// `index.streams`).
pub fn first_audio(index: &MediaIndex) -> Option<usize> {
    audio_positions(index, &PlanOptions::default())
        .first()
        .copied()
}

/// Container indexes (positions in `index.streams`) of the audio streams to keep.
pub(crate) fn audio_positions(index: &MediaIndex, options: &PlanOptions) -> Vec<usize> {
    (0..index.streams.len())
        .filter(|&i| {
            let s = &index.streams[i];
            s.kind == Some(StreamKind::Audio)
                && !s.attached_pic
                && s.time_base.is_some()
                && !index.packets[i].is_empty()
                && options
                    .audio_streams
                    .as_ref()
                    .is_none_or(|l| l.contains(&s.index))
        })
        .collect()
}

fn subtitle_positions(index: &MediaIndex, options: &PlanOptions) -> Vec<usize> {
    if !options.subtitles {
        return Vec::new();
    }
    (0..index.streams.len())
        .filter(|&i| {
            index.streams[i].kind == Some(StreamKind::Subtitle)
                && index.streams[i].time_base.is_some()
        })
        .collect()
}

/// The main video planned: the ranges as they land (for the other streams), what each
/// requested range became, and the video itself (copied ranges in fast mode, pieces in smart
/// mode, nothing in exact mode).
#[derive(Default)]
struct VideoSide {
    vr: Vec<VRange>,
    kept: Vec<KeptPlan>,
    copied: Vec<PacketRange>,
    pieces: Vec<VideoPiece>,
    warnings: Vec<PlanWarning>,
    /// Ticks of the video stream.
    out: i64,
}

impl VideoSide {
    /// Adds a range of the video as it lands in the output (`src` source ticks from `out`).
    fn land(
        &mut self,
        src: (i64, i64),
        out: i64,
        edges: (bool, bool),
        requested: (f64, f64),
        effective: (f64, f64),
        out_secs: f64,
    ) {
        self.vr.push(VRange {
            src_start: src.0,
            src_end: src.1,
            out_start: out,
            at_zero: edges.0,
            at_end: edges.1,
        });
        self.kept.push(KeptPlan {
            speed: 1.0,
            requested,
            effective,
            out_start: out_secs,
        });
    }
}

/// The ticks of the main video and their conversions, for the planners of the three modes.
struct Main<'a> {
    index: &'a MediaIndex,
    v: usize,
    vtb: TimeBase,
    vid: Video<'a>,
}

impl Main<'_> {
    fn media(&self, t: i64) -> f64 {
        self.index.media_secs(self.v, t)
    }

    fn ticks(&self, s: f64) -> i64 {
        self.index.source_ticks(self.v, s)
    }

    /// A copied run of packets `k..e` placed at `out`.
    fn copy(&self, k: usize, e: usize, src_start: i64, out: i64) -> PacketRange {
        PacketRange {
            first: k,
            end: e,
            pts_floor: (k != 0).then(|| self.vid.pts[k]),
            src_start,
            out_start: out,
            src_end: self.vid.pend(e),
        }
    }
}

/// The whole file, untouched.
fn plan_identity(m: &Main<'_>, requested: (f64, f64)) -> VideoSide {
    let end = m.index.presentation_end(m.v).unwrap_or(m.vid.end_all);
    let mut s = VideoSide::default();
    s.copied.push(PacketRange {
        first: 0,
        end: m.vid.n(),
        pts_floor: None,
        src_start: 0,
        out_start: 0,
        src_end: end,
    });
    s.land(
        (0, end),
        0,
        (true, true),
        requested,
        (0.0, m.index.duration_secs),
        0.0,
    );
    s
}

/// Fast mode: every range from a keyframe to a clean end; ranges whose packets meet merge.
fn plan_fast(m: &Main<'_>, ranges: &[(f64, f64)]) -> VideoSide {
    /// One or more requested ranges that became one run of packets.
    struct Group {
        k: usize,
        e: usize,
        req: (f64, f64),
        first_req: usize,
        last_req: usize,
    }
    let mut s = VideoSide::default();
    let mut groups: Vec<Group> = Vec::new();
    for (ri, &(a, b)) in ranges.iter().enumerate() {
        let k = m.vid.start_packet(m.ticks(a));
        let e = m.vid.end_packet(k, m.ticks(b));
        match groups.last_mut() {
            Some(g) if k <= g.e => {
                s.warnings.push(PlanWarning::MergedCut { at: g.req.1 });
                g.e = g.e.max(e);
                g.req.1 = b;
                g.last_req = ri;
            }
            _ => groups.push(Group {
                k,
                e,
                req: (a, b),
                first_req: ri,
                last_req: ri,
            }),
        }
    }
    let hf_secs = m.vtb.secs(m.vid.hf);
    for g in &groups {
        let r = m.copy(g.k, g.e, m.vid.start_ticks(g.k), s.out);
        let effective = (m.media(r.src_start), m.media(r.src_end));
        let out_secs = m.vtb.secs(s.out);
        s.land(
            (r.src_start, r.src_end),
            s.out,
            (g.k == 0, g.e == m.vid.n()),
            g.req,
            effective,
            out_secs,
        );
        let (start_by, end_by) = (effective.0 - g.req.0, effective.1 - g.req.1);
        if start_by.abs() > hf_secs {
            let range = g.first_req;
            s.warnings.push(PlanWarning::StartMoved {
                range,
                by: start_by,
            });
        }
        if end_by.abs() > hf_secs {
            let range = g.last_req;
            s.warnings.push(PlanWarning::EndMoved { range, by: end_by });
        }
        s.out += (r.src_end - r.src_start).max(0);
        s.copied.push(r);
    }
    s
}

/// Smart mode: a range starting between keyframes is made again up to the next keyframe, the
/// rest copied; an end that is not clean is made again from the last clean end.
fn plan_smart(m: &Main<'_>, ranges: &[(f64, f64)]) -> VideoSide {
    let vid = &m.vid;
    let mut s = VideoSide::default();
    let mut prev_e = 0usize;
    for &(a, b) in ranges {
        let mut ta = m.ticks(a);
        let tbk = m.ticks(b);
        let at_start = ta <= vid.pmin[0] + vid.hf;
        if at_start {
            ta = vid.pmin[0];
        }
        if tbk <= ta {
            continue;
        }
        let a_media = if at_start { m.media(ta) } else { a };
        // The keyframe the copy starts at, and whether a head is made again before it.
        let kstart: Option<(usize, bool)> = if at_start {
            Some((0, false))
        } else {
            let p = vid.keys.partition_point(|x| x.0 <= ta + vid.hf);
            match p.checked_sub(1).filter(|&i| vid.keys[i].0 >= ta - vid.hf) {
                Some(i) => Some((vid.keys[i].1, false)),
                None if p < vid.keys.len() && vid.keys[p].0 < tbk - vid.hf => {
                    Some((vid.keys[p].1, true))
                }
                None => None,
            }
        };
        let copy = kstart
            .filter(|&(k, _)| k >= prev_e)
            .and_then(|(k, head)| vid.end_packet_within(k, tbk).map(|e| (k, head, e)));
        let first_out = s.out;
        let encode = |s: &mut VideoSide, start: f64, end: f64, len: i64| {
            s.pieces.push(VideoPiece::Encode {
                start,
                end,
                out_start: m.vtb.secs(s.out),
            });
            s.out += len;
        };
        let (src_start, src_end) = match copy {
            None => {
                encode(&mut s, a_media, b, tbk - ta);
                (ta, tbk)
            }
            Some((k, head, e)) => {
                let cs = vid.start_ticks(k);
                let src_start = if head {
                    encode(&mut s, a_media, m.media(cs), cs - ta);
                    ta
                } else {
                    cs
                };
                let r = m.copy(k, e, cs, s.out);
                let ce = r.src_end;
                s.out += ce - cs;
                s.pieces.push(VideoPiece::Copy(r));
                prev_e = e;
                if tbk - ce > vid.hf {
                    encode(&mut s, m.media(ce), b, tbk - ce);
                    (src_start, tbk)
                } else {
                    (src_start, ce)
                }
            }
        };
        let effective = (m.media(src_start), m.media(src_end));
        let out_secs = m.vtb.secs(first_out);
        let at_end = tbk >= vid.end_all - vid.hf;
        s.land(
            (src_start, src_end),
            first_out,
            (at_start, at_end),
            (a, b),
            effective,
            out_secs,
        );
    }
    s
}

/// Exact mode: the ranges as asked, everything made again. A part with a speed other than 1 is
/// that much shorter (or longer) in the output.
fn plan_exact(m: &Main<'_>, ranges: &[(f64, f64, f64)]) -> (VideoSide, f64) {
    let mut s = VideoSide::default();
    let mut secs = 0.0;
    for &(a, b, f) in ranges {
        let (ta, tbk) = (m.ticks(a), m.ticks(b));
        s.land((ta, tbk), s.out, (false, false), (a, b), (a, b), secs);
        if let Some(k) = s.kept.last_mut() {
            k.speed = f;
        }
        s.out += (((tbk - ta).max(0)) as f64 / f).round() as i64;
        secs += (b - a) / f;
    }
    (s, secs)
}

/// Plans an export of `keep` (media seconds, sorted, not overlapping; adjacent ranges are merged
/// first, and everything is clamped to the file's duration).
/// `allow_identity`: an untouched file may be planned as a plain copy (not when masks are drawn).
fn plan_impl(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
    allow_identity: bool,
) -> Result<ExportPlan, PlanError> {
    let ranges = normalize(keep, index.duration_secs);
    if ranges.is_empty() {
        return Err(PlanError::NothingKept);
    }
    if ranges.len() > options.max_ranges {
        return Err(PlanError::TooManySegments {
            max: options.max_ranges,
        });
    }
    let v = index.main_video().ok_or(PlanError::NoVideo)?;
    let vtb = index.streams[v].time_base.ok_or(PlanError::NoVideo)?;
    if options.precision == Precision::Smart {
        check_smart(index, v)?;
    }
    let m = Main {
        index,
        v,
        vtb,
        vid: Video::new(&index.packets[v], vtb),
    };
    if options.precision != Precision::Exact && m.vid.keys.is_empty() {
        return Err(PlanError::NoKeyframe);
    }
    let hf_secs = vtb.secs(m.vid.hf);
    let sped = !options.speeds.is_empty()
        && ranges.iter().any(|r| {
            options
                .speeds
                .iter()
                .any(|s| s.end > r.0 && s.start < r.1 && (s.factor - 1.0).abs() > 1e-9)
        });
    let identity = allow_identity
        && !sped
        && ranges.len() == 1
        && ranges[0].0 <= hf_secs
        && ranges[0].1 >= index.duration_secs - hf_secs;
    let precision = if identity {
        Precision::Fast
    } else if sped || (options.transition.is_some() && ranges.len() > 1) {
        Precision::Exact
    } else {
        options.precision
    };
    let exact_ranges: Vec<(f64, f64, f64)> = if sped {
        crate::speed::split(&ranges, &options.speeds)
    } else {
        ranges.iter().map(|r| (r.0, r.1, 1.0)).collect()
    };
    let (side, duration) = match precision {
        _ if identity => (plan_identity(&m, ranges[0]), index.duration_secs),
        Precision::Fast => {
            let s = plan_fast(&m, &ranges);
            let d = vtb.secs(s.out);
            (s, d)
        }
        Precision::Smart => {
            let s = plan_smart(&m, &ranges);
            let d = vtb.secs(s.out);
            (s, d)
        }
        Precision::Exact => plan_exact(&m, &exact_ranges),
    };
    if side.vr.is_empty() {
        return Err(PlanError::NothingKept);
    }
    // Transitions overlap the parts: everything after a join lands earlier.
    let mut side = side;
    let mut duration = duration;
    let joins = match options.transition {
        Some(t) if precision == Precision::Exact && ranges.len() > 1 => {
            // The joins are those between the kept parts; the edges of speed parts inside one are
            // plain cuts of the same shot.
            let part_of = |sub: &(f64, f64, f64)| {
                ranges
                    .iter()
                    .position(|r| sub.0 >= r.0 - 1e-9 && sub.1 <= r.1 + 1e-9)
            };
            let mut lens = vec![0.0; ranges.len()];
            for sub in &exact_ranges {
                if let Some(p) = part_of(sub) {
                    lens[p] += (sub.1 - sub.0) / sub.2;
                }
            }
            let real = crate::transition::joins(t, &lens);
            let joins: Vec<Option<crate::transition::Join>> = exact_ranges
                .windows(2)
                .map(|w| {
                    let (a, b) = (part_of(&w[0]), part_of(&w[1]));
                    match (a, b) {
                        (Some(a), Some(b)) if a != b => real[a],
                        _ => None,
                    }
                })
                .collect();
            let mut shift = 0.0;
            for (k, kept) in side.kept.iter_mut().enumerate().skip(1) {
                shift += joins[k - 1].map_or(0.0, |j| j.secs);
                kept.out_start -= shift;
            }
            duration -= shift;
            joins
        }
        _ => Vec::new(),
    };

    // The other streams. The sound made again replaces the first kept audio stream (or is a
    // new track).
    let audio_pos = audio_positions(index, options);
    let mixing = options.audio.as_ref().filter(|t| t.changes_sound());
    let mixed_pos = mixing.and(audio_pos.first().copied());
    let mut streams: Vec<StreamPlan> = Vec::new();
    if precision == Precision::Fast {
        streams.push(StreamPlan {
            stream: index.streams[v].index,
            kind: StreamKind::Video,
            selector: selector_of(&index.packets[v]),
            ranges: side.copied,
        });
    }
    for &p in &audio_pos {
        if Some(p) == mixed_pos || (precision == Precision::Exact && !identity) {
            continue;
        }
        streams.push(StreamPlan {
            stream: index.streams[p].index,
            kind: StreamKind::Audio,
            selector: selector_of(&index.packets[p]),
            ranges: if identity {
                identity_ranges(index, p)
            } else {
                plan_audio(index, p, vtb, &side.vr)
            },
        });
    }
    for p in subtitle_positions(index, options)
        .into_iter()
        .filter(|_| !sped)
    {
        streams.push(StreamPlan {
            stream: index.streams[p].index,
            kind: StreamKind::Subtitle,
            selector: Selector::Pts,
            ranges: if identity {
                identity_ranges(index, p)
            } else {
                plan_subtitles(index, p, vtb, &side.vr)
            },
        });
    }
    streams.sort_by_key(|s| s.stream);

    let chapters = if options.chapters {
        chapters_for(index, &side.kept)
    } else {
        Vec::new()
    };
    let audio_mix = mixing.map(|t| {
        let cuts = side.kept.iter().map(|k| k.effective).collect();
        AudioMix::of(index, mixed_pos, t.clone(), cuts)
    });
    let mut plan = ExportPlan {
        precision,
        kept: side.kept,
        streams,
        video_pieces: side.pieces,
        audio_streams: audio_pos.iter().map(|&p| index.streams[p].index).collect(),
        chapters,
        duration,
        warnings: side.warnings,
        identity,
        audio_mix,
        joins,
        ..ExportPlan::default()
    };
    plan.estimated_bytes = estimate_bytes(index, v, &plan);
    plan.seek_to = seek_to(index, v, &plan);
    Ok(plan)
}

/// The stream at container index `stream`, as a position in `index.streams`.
fn position(index: &MediaIndex, stream: usize) -> Option<usize> {
    index.streams.iter().position(|s| s.index == stream)
}

/// Bytes of the new file: the copied packets, the re-encoded seconds (the tail's too) at the
/// source's video bit rate, the sound made again, a little overhead. An exact export: the
/// source's video and sound at their bit rate over the output's length.
fn estimate_bytes(index: &MediaIndex, v: usize, p: &ExportPlan) -> u64 {
    let bytes_of = |pos: usize| {
        index.packets[pos]
            .iter()
            .map(|k| u64::from(k.size))
            .sum::<u64>() as f64
    };
    let per_sec = |bytes: f64| bytes / index.duration_secs.max(1e-3);
    let mut bytes = 0.0;
    if p.precision == Precision::Exact {
        let audio: f64 = p
            .audio_streams
            .iter()
            .filter_map(|&s| position(index, s))
            .map(bytes_of)
            .sum();
        bytes += per_sec(bytes_of(v) + audio) * p.duration;
    } else {
        let video_rate = per_sec(bytes_of(v));
        for piece in &p.video_pieces {
            bytes += match piece {
                VideoPiece::Copy(r) => range_bytes(&index.packets[v], r) as f64,
                VideoPiece::Encode { start, end, .. } => video_rate * (end - start).max(0.0),
                VideoPiece::Tail { secs, .. } => video_rate * secs,
            };
        }
        for s in &p.streams {
            if let Some(pos) = position(index, s.stream) {
                let copied: u64 = s
                    .ranges
                    .iter()
                    .map(|r| range_bytes(&index.packets[pos], r))
                    .sum();
                bytes += copied as f64;
            }
        }
    }
    if p.audio_mix.is_some() {
        // The sound made again is written too (it is not among the copied streams).
        bytes += MIX_BYTES_PER_SEC * p.duration;
    }
    (bytes * 1.01 + OVERHEAD_BYTES) as u64
}

/// `-ss` before the input: 2 s before the earliest packet needed (media seconds), when every
/// copied stream is selected by byte position and that is at least 1 s into the file. Never for
/// an exact export or with a mix (which reads the source's sound from its start).
fn seek_to(index: &MediaIndex, v: usize, p: &ExportPlan) -> Option<f64> {
    if p.precision == Precision::Exact || p.audio_mix.is_some() {
        return None;
    }
    let decode_time = |pos: usize, first: usize| {
        let t = index.packets[pos].get(first)?.decode_time()?;
        Some(index.media_secs(pos, t))
    };
    let mut earliest = f64::INFINITY;
    for s in p.streams.iter().filter(|s| s.kind != StreamKind::Subtitle) {
        if s.selector != Selector::Pos {
            return None;
        }
        let pos = position(index, s.stream).unwrap_or(0);
        if let Some(t) = s.ranges.first().and_then(|r| decode_time(pos, r.first)) {
            earliest = earliest.min(t);
        }
    }
    if p.precision == Precision::Smart {
        if selector_of(&index.packets[v]) != Selector::Pos {
            return None;
        }
        for piece in &p.video_pieces {
            let t = match piece {
                VideoPiece::Copy(r) => decode_time(v, r.first),
                VideoPiece::Encode { start, .. } => Some(*start),
                VideoPiece::Tail { .. } => None,
            };
            earliest = earliest.min(t.unwrap_or(f64::INFINITY));
        }
    }
    Some(earliest - 2.0).filter(|s| s.is_finite() && *s >= 1.0)
}

/// The plan's video as smart mode pieces: a fast plan's copied video ranges become copied
/// pieces. For the parts made again around masks, overlays and a tail.
fn into_pieces(p: &mut ExportPlan) -> Result<(), PlanError> {
    if p.precision == Precision::Fast {
        let pos = p
            .streams
            .iter()
            .position(|s| s.kind == StreamKind::Video)
            .ok_or(PlanError::NoVideo)?;
        let video = p.streams.remove(pos);
        p.video_pieces = video.ranges.into_iter().map(VideoPiece::Copy).collect();
        p.precision = Precision::Smart;
    }
    Ok(())
}

/// Every packet of a stream, timestamps untouched.
fn identity_ranges(index: &MediaIndex, pos: usize) -> Vec<PacketRange> {
    let pk = &index.packets[pos];
    vec![PacketRange {
        first: 0,
        end: pk.len(),
        pts_floor: None,
        src_start: 0,
        out_start: 0,
        src_end: index.presentation_end(pos).unwrap_or(0),
    }]
}

mod audio_only;
pub use audio_only::is_audio_only;
mod masks;
pub use masks::plan_with_masks;
mod tail;

#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod tests;
