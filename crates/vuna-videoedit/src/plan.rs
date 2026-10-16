//! From kept time ranges and a [`MediaIndex`] to an [`ExportPlan`]: which packets of which
//! stream go into the new file, and where their timestamps land.
//!
//! The rules (each one has a unit test with a synthetic packet map):
//!
//! **Video, fast mode.** For a kept range `[a, b)` (media seconds):
//! - The start is a keyframe packet `k`, chosen by [`StartSnap`] among the main video's
//!   keyframes: `Before` the last keyframe with presentation time `<= a` (plus 1 ms), `After`
//!   the first with `>= a` (minus 1 ms), `Nearest` the closer of the two. A range that starts at
//!   or before the first keyframe starts at packet 0 (a file's leading packets are kept, so a
//!   file trimmed only at its end is identical up to the cut).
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
use crate::index::{Chapter, MediaIndex, NO_TS, Packet, StreamKind};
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

/// Where a fast mode start goes when the requested time is between keyframes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum StartSnap {
    /// The keyframe at or before: keeps a little of the removed part, loses nothing kept.
    #[default]
    Before,
    /// The keyframe at or after: loses a little of the kept part.
    After,
    Nearest,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanOptions {
    pub precision: Precision,
    pub start_snap: StartSnap,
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
}

impl Default for PlanOptions {
    fn default() -> Self {
        PlanOptions {
            precision: Precision::Fast,
            start_snap: StartSnap::Before,
            audio_streams: None,
            subtitles: true,
            chapters: true,
            max_ranges: 40,
            audio: None,
            tail_mode: TailMode::Hold,
            overlays: Vec::new(),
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
    /// The kept ranges as the picture has them (after snapping), media seconds, in order.
    pub cuts: Vec<(f64, f64)>,
    /// Clip files whose sound is mono, filled in by the backend right before it mixes (the
    /// planner reads no files): into a stereo mix they go to both sides at their own level
    /// (`pan`), not 3 dB down as ffmpeg's upmix would put them.
    #[serde(default)]
    pub mono_clips: Vec<PathBuf>,
    /// Keep the sum below -1 dBFS with a limiter where layers playing together (or a gain above
    /// 0 dB) can go over full scale. On for every planned mix; with nothing that can go over,
    /// no limiter is put in and the sound stays sample exact.
    #[serde(default = "yes")]
    pub limit: bool,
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

/// A mix of the whole timeline, uncut, for hearing the result while editing. It runs on to the
/// end of the last clip when that is past the end of the video (the tail).
pub fn preview_mix(index: &MediaIndex, timeline: &AudioTimeline) -> AudioMix {
    preview_mix_to(index, timeline, 0.0)
}

/// [`preview_mix`] running on at least to `end` (media seconds): the end of the timeline when an
/// overlay runs on past the video, silent after the sound.
pub fn preview_mix_to(index: &MediaIndex, timeline: &AudioTimeline, end: f64) -> AudioMix {
    let pos = audio_positions(index, &PlanOptions::default())
        .first()
        .copied();
    let (rate, layout) = mix_format(index, pos);
    let duration = index
        .duration_secs
        .max(crate::tail::sound_end(timeline))
        .max(if end.is_finite() { end } else { 0.0 });
    AudioMix {
        stream: pos.map(|p| index.streams[p].index),
        timeline: timeline.clone(),
        duration,
        original_end: (duration > index.duration_secs).then_some(index.duration_secs),
        rate,
        layout,
        start_secs: index.start_secs,
        cuts: vec![(0.0, duration)],
        mono_clips: Vec::new(),
        limit: true,
    }
}

/// One requested range and where it really lands (video).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptPlan {
    /// As asked, media seconds.
    pub requested: (f64, f64),
    /// After snapping, media seconds.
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    let speed = encode_speed(index);
    let encoded: f64 = match plan.precision {
        Precision::Fast => 0.0,
        Precision::Smart => plan
            .video_pieces
            .iter()
            .map(|p| match p {
                VideoPiece::Encode { start, end, .. } => (end - start).max(0.0),
                VideoPiece::Tail { secs, .. } => *secs,
                VideoPiece::Copy(_) => 0.0,
            })
            .sum(),
        Precision::Exact => plan.duration,
    };
    let mixed = plan
        .audio_mix
        .as_ref()
        .map_or(0.0, |m| m.duration / MIX_SPEED);
    read + encoded / speed + mixed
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
            let t = if p.pts != NO_TS { p.pts } else { p.dts };
            if t != NO_TS {
                last = t;
            }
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
    let mut v: Vec<(f64, f64)> = keep
        .iter()
        .map(|&(a, b)| (a.max(0.0), b.min(duration)))
        .filter(|(a, b)| a.is_finite() && b.is_finite() && b > a)
        .collect();
    v.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a < last.1 + 1e-6 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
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
        let mut gaps: Vec<i64> = sorted
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|g| *g > 0)
            .collect();
        let gap = if gaps.is_empty() {
            tb.ticks(1.0 / 30.0).max(1)
        } else {
            let mid = (gaps.len() - 1) / 2;
            *gaps.select_nth_unstable(mid).1
        };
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

    /// The start of a range as a packet index: a keyframe, or packet 0 at the file's start.
    fn start_packet(&self, ta: i64, tbk: i64, snap: StartSnap) -> Option<usize> {
        let keys = &self.keys;
        if ta <= keys[0].0 + self.ms {
            return Some(0);
        }
        let p = keys.partition_point(|x| x.0 <= ta + self.ms);
        let q = keys.partition_point(|x| x.0 < ta - self.ms);
        let before = if p == 0 { 0 } else { p - 1 };
        let after = (q < keys.len()).then_some(q);
        let pick = match snap {
            StartSnap::Before => before,
            StartSnap::After => {
                let q = after?;
                if keys[q].0 >= tbk {
                    return None;
                }
                q
            }
            StartSnap::Nearest => match after {
                Some(q) if p > 0 && keys[q].0 < tbk && keys[q].0 - ta < ta - keys[before].0 => q,
                Some(q) if p == 0 && q == 0 => 0,
                _ => before,
            },
        };
        Some(keys[pick].1)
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
                first.get_or_insert(k.out_start + (s - k.effective.0));
                last = k.out_start + (e - k.effective.0);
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

fn check_smart(index: &MediaIndex, v: usize) -> Result<(), PlanError> {
    let s = &index.streams[v];
    let no = |why: String| Err(PlanError::SmartUnavailable(why));
    if s.codec != "h264" {
        return no(format!(
            "the video codec is {}, only h264 is supported",
            s.codec
        ));
    }
    if matches!(s.field_order.as_deref(), Some("tt" | "bb" | "tb" | "bt")) {
        return no("the video is interlaced".into());
    }
    if s.dolby_vision {
        return no("the video has Dolby Vision".into());
    }
    if s.has_b_frames > 2 {
        return no(format!("the video reorders {} frames", s.has_b_frames));
    }
    if s.mirrored {
        return no("the video is mirrored by its display matrix".into());
    }
    Ok(())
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

/// A fast mode range group: one or more requested ranges that became one run of packets.
struct Group {
    k: usize,
    e: usize,
    src_start: i64,
    req: (f64, f64),
    first_req: usize,
    last_req: usize,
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
    let vid = Video::new(&index.packets[v], vtb);
    if options.precision != Precision::Exact && vid.keys.is_empty() {
        return Err(PlanError::NoKeyframe);
    }
    let hf_secs = vtb.secs(vid.hf);
    let n = vid.n();
    let media = |t: i64| index.media_secs(v, t);
    let audio_pos = audio_positions(index, options);
    let sub_pos = subtitle_positions(index, options);
    // The sound made again replaces the first kept audio stream (or is a new track).
    let mixing = options.audio.as_ref().filter(|t| t.changes_sound());
    let mixed_pos = mixing.and(audio_pos.first().copied());

    let identity = allow_identity
        && ranges.len() == 1
        && ranges[0].0 <= hf_secs
        && ranges[0].1 >= index.duration_secs - hf_secs;
    let precision = if identity {
        Precision::Fast
    } else {
        options.precision
    };

    // Per mode: the video side.
    let mut vr: Vec<VRange> = Vec::new();
    let mut kept: Vec<KeptPlan> = Vec::new();
    let mut video_ranges: Vec<PacketRange> = Vec::new();
    let mut pieces: Vec<VideoPiece> = Vec::new();
    let mut warnings: Vec<PlanWarning> = Vec::new();
    let duration;

    if identity {
        let end = index.presentation_end(v).unwrap_or(vid.end_all);
        video_ranges.push(PacketRange {
            first: 0,
            end: n,
            pts_floor: None,
            src_start: 0,
            out_start: 0,
            src_end: end,
        });
        vr.push(VRange {
            src_start: 0,
            src_end: end,
            out_start: 0,
            at_zero: true,
            at_end: true,
        });
        duration = index.duration_secs;
        kept.push(KeptPlan {
            requested: ranges[0],
            effective: (0.0, duration),
            out_start: 0.0,
        });
    } else {
        match options.precision {
            Precision::Fast => {
                let mut groups: Vec<Group> = Vec::new();
                for (ri, &(a, b)) in ranges.iter().enumerate() {
                    let (ta, tbk) = (index.source_ticks(v, a), index.source_ticks(v, b));
                    let Some(k) = vid.start_packet(ta, tbk, options.start_snap) else {
                        continue;
                    };
                    let e = vid.end_packet(k, tbk);
                    match groups.last_mut() {
                        Some(g) if k <= g.e => {
                            warnings.push(PlanWarning::MergedCut { at: g.req.1 });
                            g.e = g.e.max(e);
                            g.req.1 = b;
                            g.last_req = ri;
                        }
                        _ => groups.push(Group {
                            k,
                            e,
                            src_start: vid.start_ticks(k),
                            req: (a, b),
                            first_req: ri,
                            last_req: ri,
                        }),
                    }
                }
                let mut out = 0i64;
                for g in &groups {
                    let src_end = vid.pend(g.e);
                    let len = (src_end - g.src_start).max(0);
                    video_ranges.push(PacketRange {
                        first: g.k,
                        end: g.e,
                        pts_floor: (g.k != 0).then(|| vid.pts[g.k]),
                        src_start: g.src_start,
                        out_start: out,
                        src_end,
                    });
                    vr.push(VRange {
                        src_start: g.src_start,
                        src_end,
                        out_start: out,
                        at_zero: g.k == 0,
                        at_end: g.e == n,
                    });
                    kept.push(KeptPlan {
                        requested: g.req,
                        effective: (media(g.src_start), media(src_end)),
                        out_start: vtb.secs(out),
                    });
                    let by = media(g.src_start) - g.req.0;
                    if by.abs() > hf_secs {
                        warnings.push(PlanWarning::StartMoved {
                            range: g.first_req,
                            by,
                        });
                    }
                    let by = media(src_end) - g.req.1;
                    if by.abs() > hf_secs {
                        warnings.push(PlanWarning::EndMoved {
                            range: g.last_req,
                            by,
                        });
                    }
                    out += len;
                }
                duration = vtb.secs(out);
            }
            Precision::Smart => {
                let mut out = 0i64;
                let mut prev_e = 0usize;
                for &(a, b) in &ranges {
                    let mut ta = index.source_ticks(v, a);
                    let tbk = index.source_ticks(v, b);
                    let at_start = ta <= vid.pmin[0] + vid.hf;
                    if at_start {
                        ta = vid.pmin[0];
                    }
                    if tbk <= ta {
                        continue;
                    }
                    let a_media = if at_start { media(ta) } else { a };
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
                    let copy = kstart.and_then(|(k, head)| {
                        if k < prev_e {
                            return None;
                        }
                        vid.end_packet_within(k, tbk).map(|e| (k, head, e))
                    });
                    let first_out = out;
                    let (src_start, src_end);
                    match copy {
                        None => {
                            pieces.push(VideoPiece::Encode {
                                start: a_media,
                                end: b,
                                out_start: vtb.secs(out),
                            });
                            src_start = ta;
                            src_end = tbk;
                            out += tbk - ta;
                        }
                        Some((k, head, e)) => {
                            let cs = vid.start_ticks(k);
                            if head {
                                pieces.push(VideoPiece::Encode {
                                    start: a_media,
                                    end: media(cs),
                                    out_start: vtb.secs(out),
                                });
                                out += cs - ta;
                                src_start = ta;
                            } else {
                                src_start = cs;
                            }
                            let ce = vid.pend(e);
                            pieces.push(VideoPiece::Copy(PacketRange {
                                first: k,
                                end: e,
                                pts_floor: (k != 0).then(|| vid.pts[k]),
                                src_start: cs,
                                out_start: out,
                                src_end: ce,
                            }));
                            out += ce - cs;
                            if tbk - ce > vid.hf {
                                pieces.push(VideoPiece::Encode {
                                    start: media(ce),
                                    end: b,
                                    out_start: vtb.secs(out),
                                });
                                out += tbk - ce;
                                src_end = tbk;
                            } else {
                                src_end = ce;
                            }
                            prev_e = e;
                        }
                    }
                    vr.push(VRange {
                        src_start,
                        src_end,
                        out_start: first_out,
                        at_zero: at_start,
                        at_end: tbk >= vid.end_all - vid.hf,
                    });
                    kept.push(KeptPlan {
                        requested: (a, b),
                        effective: (media(src_start), media(src_end)),
                        out_start: vtb.secs(first_out),
                    });
                }
                duration = vtb.secs(out);
            }
            Precision::Exact => {
                let mut out = 0i64;
                let mut secs = 0.0;
                for &(a, b) in &ranges {
                    let (ta, tbk) = (index.source_ticks(v, a), index.source_ticks(v, b));
                    vr.push(VRange {
                        src_start: ta,
                        src_end: tbk,
                        out_start: out,
                        at_zero: false,
                        at_end: false,
                    });
                    kept.push(KeptPlan {
                        requested: (a, b),
                        effective: (a, b),
                        out_start: secs,
                    });
                    out += (tbk - ta).max(0);
                    secs += b - a;
                }
                duration = secs;
            }
        }
    }
    if vr.is_empty() {
        return Err(PlanError::NothingKept);
    }

    // Streams.
    let mut streams: Vec<StreamPlan> = Vec::new();
    let video_plan = |ranges: Vec<PacketRange>| StreamPlan {
        stream: index.streams[v].index,
        kind: StreamKind::Video,
        selector: selector_of(&index.packets[v]),
        ranges,
    };
    if precision == Precision::Fast {
        streams.push(video_plan(video_ranges));
    }
    let video_selector = selector_of(&index.packets[v]);
    for &p in &audio_pos {
        if Some(p) == mixed_pos {
            continue;
        }
        let ranges = if identity {
            identity_ranges(index, p)
        } else if precision == Precision::Exact {
            continue;
        } else {
            plan_audio(index, p, vtb, &vr)
        };
        streams.push(StreamPlan {
            stream: index.streams[p].index,
            kind: StreamKind::Audio,
            selector: selector_of(&index.packets[p]),
            ranges,
        });
    }
    for &p in &sub_pos {
        let ranges = if identity {
            identity_ranges(index, p)
        } else {
            plan_subtitles(index, p, vtb, &vr)
        };
        streams.push(StreamPlan {
            stream: index.streams[p].index,
            kind: StreamKind::Subtitle,
            selector: Selector::Pts,
            ranges,
        });
    }
    streams.sort_by_key(|s| s.stream);
    let position = |stream: usize| {
        index
            .streams
            .iter()
            .position(|s| s.index == stream)
            .unwrap_or(0)
    };

    // Size.
    let total_bytes = |pk: &[Packet]| pk.iter().map(|p| u64::from(p.size)).sum::<u64>() as f64;
    let mut bytes = 0.0;
    if precision == Precision::Exact {
        let mut source = total_bytes(&index.packets[v]);
        for &p in &audio_pos {
            source += total_bytes(&index.packets[p]);
        }
        bytes = source / index.duration_secs.max(1e-3) * duration;
    } else {
        for s in &streams {
            let pk = &index.packets[position(s.stream)];
            bytes += s.ranges.iter().map(|r| range_bytes(pk, r)).sum::<u64>() as f64;
        }
        for piece in &pieces {
            match piece {
                VideoPiece::Copy(r) => bytes += range_bytes(&index.packets[v], r) as f64,
                VideoPiece::Encode { start, end, .. } => {
                    bytes += total_bytes(&index.packets[v]) / index.duration_secs.max(1e-3)
                        * (end - start).max(0.0);
                }
                VideoPiece::Tail { .. } => {}
            }
        }
    }
    if mixing.is_some() {
        // The mixed stream's packets are not copied, so not counted above (except in exact
        // mode, which scales the whole source).
        bytes += MIX_BYTES_PER_SEC * duration;
    }
    let estimated_bytes = (bytes * 1.01 + OVERHEAD_BYTES) as u64;

    // Seeking to the first needed packet.
    let mut can_seek = precision != Precision::Exact;
    let mut earliest: Option<f64> = None;
    let note = |pk: &[Packet], first: usize| {
        if let Some(p) = pk.get(first) {
            let t = if p.dts != NO_TS { p.dts } else { p.pts };
            if t != NO_TS {
                return Some(t);
            }
        }
        None
    };
    for s in streams.iter().filter(|s| s.kind != StreamKind::Subtitle) {
        can_seek &= s.selector == Selector::Pos;
        let pos = position(s.stream);
        if let Some(r) = s.ranges.first()
            && let Some(t) = note(&index.packets[pos], r.first)
        {
            let m = index.media_secs(pos, t);
            earliest = Some(earliest.map_or(m, |e: f64| e.min(m)));
        }
    }
    if precision == Precision::Smart {
        can_seek &= video_selector == Selector::Pos;
        for piece in &pieces {
            let m = match piece {
                VideoPiece::Copy(r) => note(&index.packets[v], r.first).map(media),
                VideoPiece::Encode { start, .. } => Some(*start),
                VideoPiece::Tail { .. } => None,
            };
            if let Some(m) = m {
                earliest = Some(earliest.map_or(m, |e: f64| e.min(m)));
            }
        }
    }
    // The mix reads the source's sound from its start.
    can_seek &= mixing.is_none();
    let seek_to = earliest
        .filter(|_| can_seek)
        .map(|e| e - 2.0)
        .filter(|s| *s >= 1.0);

    let chapters = if options.chapters {
        chapters_for(index, &kept)
    } else {
        Vec::new()
    };
    let audio_mix = mixing.map(|t| {
        let (rate, layout) = mix_format(index, mixed_pos);
        AudioMix {
            stream: mixed_pos.map(|p| index.streams[p].index),
            timeline: t.clone(),
            duration: index.duration_secs,
            original_end: None,
            rate,
            layout,
            start_secs: index.start_secs,
            cuts: kept.iter().map(|k| k.effective).collect(),
            mono_clips: Vec::new(),
            limit: true,
        }
    });
    Ok(ExportPlan {
        precision,
        kept,
        streams,
        video_pieces: pieces,
        audio_streams: audio_pos.iter().map(|&p| index.streams[p].index).collect(),
        chapters,
        duration,
        estimated_bytes,
        seek_to,
        warnings,
        identity,
        audio_mix,
        masks: Vec::new(),
        overlays: Vec::new(),
    })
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

mod masks;
pub use masks::{encoded_seconds, plan_with_masks};
mod tail;

#[cfg(test)]
mod tests;
