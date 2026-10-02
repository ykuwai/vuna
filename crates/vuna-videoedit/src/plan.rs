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

use crate::index::{Chapter, MediaIndex, NO_TS, Packet, StreamKind};
use crate::time::TimeBase;
use serde::{Deserialize, Serialize};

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
}

/// Plans an export of `keep` (media seconds, sorted, not overlapping; adjacent ranges are merged
/// first, and everything is clamped to the file's duration).
pub fn plan(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
) -> Result<ExportPlan, PlanError> {
    plan_impl(index, keep, options)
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
                VideoPiece::Copy(_) => 0.0,
            })
            .sum(),
        Precision::Exact => plan.duration,
    };
    read + encoded / speed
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
    Ok(())
}

/// Container indexes (positions in `index.streams`) of the audio streams to keep.
fn audio_positions(index: &MediaIndex, options: &PlanOptions) -> Vec<usize> {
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
fn plan_impl(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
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

    let identity =
        ranges.len() == 1 && ranges[0].0 <= hf_secs && ranges[0].1 >= index.duration_secs - hf_secs;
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
            }
        }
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
            };
            if let Some(m) = m {
                earliest = Some(earliest.map_or(m, |e: f64| e.min(m)));
            }
        }
    }
    let seek_to = earliest
        .filter(|_| can_seek)
        .map(|e| e - 2.0)
        .filter(|s| *s >= 1.0);

    let chapters = if options.chapters {
        chapters_for(index, &kept)
    } else {
        Vec::new()
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::StreamInfo;

    const VTB: TimeBase = TimeBase { num: 1, den: 30000 };
    const ATB: TimeBase = TimeBase { num: 1, den: 48000 };
    const FD: i64 = 1001;

    /// An H.264 like video: display order frames, key frames every `gop`, `nb` B frames
    /// between anchors, decode order with a B frame delay (negative dts like an MP4 edit list).
    struct V {
        frames: usize,
        gop: usize,
        nb: usize,
        open: bool,
        off: i64,
        vfr: bool,
    }

    impl V {
        fn closed(frames: usize) -> V {
            V {
                frames,
                gop: 30,
                nb: 2,
                open: false,
                off: 0,
                vfr: false,
            }
        }

        fn pts(&self, d: usize) -> i64 {
            let jitter = if self.vfr {
                (((d * 37) % 11) as i64 - 5) * FD / 20
            } else {
                0
            };
            self.off + d as i64 * FD + jitter
        }

        fn packets(&self) -> Vec<Packet> {
            let n = self.frames;
            let anchor = |d: usize| {
                d == n - 1
                    || if self.open {
                        d.is_multiple_of(self.nb + 1)
                    } else {
                        (d % self.gop).is_multiple_of(self.nb + 1) || d % self.gop == self.gop - 1
                    }
            };
            let mut order: Vec<usize> = Vec::new();
            let mut prev: Option<usize> = None;
            for a in (0..n).filter(|&d| anchor(d)) {
                order.push(a);
                if let Some(p) = prev {
                    order.extend(p + 1..a);
                }
                prev = Some(a);
            }
            let mut pos = 48;
            order
                .iter()
                .enumerate()
                .map(|(m, &d)| {
                    let size = if d.is_multiple_of(self.gop) {
                        20000
                    } else if anchor(d) {
                        8000
                    } else {
                        2000
                    };
                    let next = if d + 1 < n {
                        self.pts(d + 1)
                    } else {
                        self.pts(d) + FD
                    };
                    let p = Packet {
                        pts: self.pts(d),
                        dts: self.off - self.nb as i64 * FD + m as i64 * FD,
                        duration: next - self.pts(d),
                        pos,
                        size,
                        key: d.is_multiple_of(self.gop),
                    };
                    pos += i64::from(size);
                    p
                })
                .collect()
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum PosMode {
        Real,
        Missing,
        Repeated,
    }

    fn audio(n: usize, dur: i64, first: i64, mode: PosMode) -> Vec<Packet> {
        (0..n)
            .map(|i| Packet {
                pts: first + i as i64 * dur,
                dts: first + i as i64 * dur,
                duration: dur,
                pos: match mode {
                    PosMode::Real => 1_000_000 + i as i64 * 400,
                    PosMode::Missing => -1,
                    PosMode::Repeated => 1_000_000 + (i / 2) as i64 * 800,
                },
                size: 300,
                key: true,
            })
            .collect()
    }

    fn stream(index: usize, kind: StreamKind, codec: &str, tb: TimeBase) -> StreamInfo {
        StreamInfo {
            index,
            kind: Some(kind),
            codec: codec.into(),
            time_base: Some(tb),
            ..StreamInfo::default()
        }
    }

    fn index_of(
        vpk: Vec<Packet>,
        extras: Vec<(StreamKind, &str, TimeBase, Vec<Packet>)>,
    ) -> MediaIndex {
        let mut v = stream(0, StreamKind::Video, "h264", VTB);
        v.width = Some(1920);
        v.height = Some(1080);
        v.has_b_frames = 2;
        v.avg_frame_rate = Some((30000, 1001));
        v.field_order = Some("progressive".into());
        let mut ix = MediaIndex {
            format_name: "mov,mp4,m4a,3gp,3g2,mj2".into(),
            streams: vec![v],
            packets: vec![vpk],
            ..MediaIndex::default()
        };
        for (i, (kind, codec, tb, pk)) in extras.into_iter().enumerate() {
            ix.streams.push(stream(i + 1, kind, codec, tb));
            ix.packets.push(pk);
        }
        ix.duration_secs = ix.media_secs(0, ix.presentation_end(0).unwrap());
        ix
    }

    fn std_index(frames: usize) -> MediaIndex {
        let secs = frames as f64 * 1001.0 / 30000.0;
        let a = audio((secs * 46.875) as usize + 4, 1024, -1024, PosMode::Real);
        index_of(
            V::closed(frames).packets(),
            vec![(StreamKind::Audio, "aac", ATB, a)],
        )
    }

    fn fast(index: &MediaIndex, keep: &[(f64, f64)]) -> ExportPlan {
        plan(index, keep, &PlanOptions::default()).unwrap()
    }

    /// Applies a stream plan to the packets: (pts, dts) of the output in output order.
    fn apply(pk: &[Packet], ranges: &[PacketRange]) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        for r in ranges {
            for p in &pk[r.first..r.end] {
                if r.pts_floor.is_some_and(|f| p.pts < f) {
                    continue;
                }
                out.push((p.pts - r.shift(), p.dts - r.shift()));
            }
        }
        out
    }

    /// Frames are contiguous (`FD` apart, no duplicates) and the output starts at 0.
    fn assert_pts_continuous(pk: &[Packet], ranges: &[PacketRange]) {
        let out = apply(pk, ranges);
        let mut pts: Vec<i64> = out.iter().map(|o| o.0).collect();
        pts.sort_unstable();
        assert_eq!(pts[0], 0, "output starts at 0");
        for w in pts.windows(2) {
            assert_eq!(w[1] - w[0], FD, "hole or duplicate at {}", w[0]);
        }
    }

    /// As [`assert_pts_continuous`], and decode times strictly increase.
    fn assert_continuous(pk: &[Packet], ranges: &[PacketRange]) {
        assert_pts_continuous(pk, ranges);
        let out = apply(pk, ranges);
        for w in out.windows(2) {
            assert!(w[1].1 > w[0].1, "dts goes back at {:?} {:?}", w[0], w[1]);
        }
    }

    fn video_plan(p: &ExportPlan) -> &StreamPlan {
        p.streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .unwrap()
    }

    fn audio_plan(p: &ExportPlan, stream: usize) -> &StreamPlan {
        p.streams.iter().find(|s| s.stream == stream).unwrap()
    }

    #[test]
    fn inner_cut_with_b_frames() {
        let ix = std_index(600);
        let p = fast(&ix, &[(0.0, 6.5), (13.2, ix.duration_secs)]);
        assert!(!p.identity);
        let v = video_plan(&p);
        assert_eq!(v.ranges.len(), 2);
        assert_eq!(v.selector, Selector::Pos);
        let r1 = &v.ranges[1];
        // Starts on the key frame before 13.2 s (frame 390).
        assert_eq!(r1.src_start, 390 * FD);
        assert_eq!(r1.pts_floor, Some(390 * FD));
        assert!(p.kept[1].effective.0 <= 13.2);
        // The first range ends on a clean boundary near 6.5 s.
        let r0 = &v.ranges[0];
        assert!(r0.pts_floor.is_none());
        assert!((VTB.secs(r0.src_end) - 6.5).abs() < 0.1);
        assert_eq!(r0.out_start, 0);
        assert_eq!(r1.out_start, r0.src_end - r0.src_start);
        assert_continuous(&ix.packets[0], &v.ranges);
        // Frame counts add up to the planned duration.
        let frames = apply(&ix.packets[0], &v.ranges).len() as i64;
        assert_eq!(VTB.ticks(p.duration), frames * FD);
        assert!(
            p.warnings
                .iter()
                .any(|w| matches!(w, PlanWarning::StartMoved { range: 1, .. }))
        );
    }

    #[test]
    fn open_gop_leading_pictures_are_dropped() {
        let v = V {
            open: true,
            ..V::closed(600)
        };
        let ix = index_of(v.packets(), vec![]);
        let p = fast(&ix, &[(10.0, 13.2), (16.0, 19.0)]);
        let vp = video_plan(&p);
        for r in &vp.ranges {
            let floor = r.pts_floor.expect("a floor on an inner start");
            assert!(
                ix.packets[0][r.first..r.end].iter().any(|k| k.pts < floor),
                "the open GOP has leading pictures"
            );
        }
        // An open GOP key frame decodes earlier than a closed one, so the decode times
        // at a join can step back by a few frames; only the presentation is checked.
        assert_pts_continuous(&ix.packets[0], &vp.ranges);
    }

    #[test]
    fn vfr_video() {
        let v = V {
            vfr: true,
            ..V::closed(600)
        };
        let ix = index_of(v.packets(), vec![]);
        let p = fast(&ix, &[(2.0, 5.0), (9.0, 12.5)]);
        let vp = video_plan(&p);
        let out = apply(&ix.packets[0], &vp.ranges);
        let mut pts: Vec<i64> = out.iter().map(|o| o.0).collect();
        pts.sort_unstable();
        assert_eq!(pts[0], 0);
        assert!(pts.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 2 * FD));
        assert!(out.windows(2).all(|w| w[1].1 > w[0].1));
        let last = pts.last().copied().unwrap();
        assert!((VTB.secs(last) - p.duration).abs() < 0.1);
    }

    #[test]
    fn adjacent_and_short_cuts_merge() {
        let ix = std_index(600);
        // The removed part is shorter than a GOP: it stays in.
        let p = fast(&ix, &[(0.0, 5.0), (5.3, 20.0)]);
        assert_eq!(video_plan(&p).ranges.len(), 1);
        assert_eq!(
            p.warnings
                .iter()
                .filter(|w| matches!(w, PlanWarning::MergedCut { .. }))
                .count(),
            1
        );
        assert!(p.warnings.contains(&PlanWarning::MergedCut { at: 5.0 }));
        assert_continuous(&ix.packets[0], &video_plan(&p).ranges);
        // Two short removed parts next to each other.
        let p = fast(&ix, &[(1.0, 5.0), (5.2, 10.0), (10.2, 15.0)]);
        assert_eq!(video_plan(&p).ranges.len(), 1);
        assert_eq!(p.kept.len(), 1);
        assert_eq!(p.kept[0].requested, (1.0, 15.0));
        let mergeds: Vec<f64> = p
            .warnings
            .iter()
            .filter_map(|w| match w {
                PlanWarning::MergedCut { at } => Some(*at),
                _ => None,
            })
            .collect();
        assert_eq!(mergeds, vec![5.0, 10.0]);
        // A removed part of several GOPs is a real cut.
        let p = fast(&ix, &[(1.0, 5.0), (9.0, 15.0)]);
        assert_eq!(video_plan(&p).ranges.len(), 2);
        assert!(
            p.warnings
                .iter()
                .all(|w| !matches!(w, PlanWarning::MergedCut { .. }))
        );
    }

    #[test]
    fn cut_near_the_end_takes_every_packet() {
        let ix = std_index(600);
        let p = fast(&ix, &[(3.0, ix.duration_secs - 0.01)]);
        let v = video_plan(&p);
        let r = v.ranges.last().unwrap();
        assert_eq!(r.end, 600);
        assert_eq!(r.src_end, 600 * FD);
        let a = audio_plan(&p, 1);
        assert_eq!(a.ranges.last().unwrap().end, ix.packets[1].len());
    }

    #[test]
    fn start_of_file_keeps_leading_packets_and_priming() {
        let ix = std_index(600);
        let p = fast(&ix, &[(0.0, 5.0), (8.0, 12.0)]);
        let v = video_plan(&p);
        let r = &v.ranges[0];
        assert_eq!(
            (r.first, r.pts_floor, r.src_start, r.out_start),
            (0, None, 0, 0)
        );
        assert_eq!(r.shift(), 0);
        let a = &audio_plan(&p, 1).ranges[0];
        assert_eq!(a.first, 0, "the priming packet is kept");
        assert_eq!(ix.packets[1][0].pts, -1024);
        assert_eq!((a.src_start, a.out_start, a.shift()), (0, 0, 0));
        // A video that starts late (MPEG-TS style) keeps its audio relation.
        let v = V {
            off: 90_000 * 14 / 10 * 30000 / 90000,
            ..V::closed(300)
        };
        let late = index_of(
            v.packets(),
            vec![(
                StreamKind::Audio,
                "aac",
                ATB,
                audio(500, 1024, 1000, PosMode::Real),
            )],
        );
        let p = fast(&late, &[(0.0, 4.0), (6.0, 8.0)]);
        let vr = &video_plan(&p).ranges[0];
        assert_eq!(vr.first, 0);
        let ar = &audio_plan(&p, 1).ranges[0];
        assert_eq!(ar.first, 0);
        assert_eq!(ar.src_start, VTB.rescale(vr.src_start, ATB));
        assert_eq!(ar.out_start, 0);
    }

    #[test]
    fn a_file_that_starts_mid_gop_starts_at_packet_zero() {
        let mut vpk = V::closed(600).packets();
        // Cut the head off so the first key frame is frame 30 (packet 30).
        vpk[0].key = false;
        vpk[30].key = true;
        let ix = index_of(
            vpk,
            vec![(
                StreamKind::Audio,
                "aac",
                ATB,
                audio(1000, 1024, 0, PosMode::Real),
            )],
        );
        for snap in [StartSnap::Before, StartSnap::After, StartSnap::Nearest] {
            let o = PlanOptions {
                start_snap: snap,
                ..PlanOptions::default()
            };
            let p = plan(&ix, &[(0.0, 5.0), (9.0, 12.0)], &o).unwrap();
            let r = &video_plan(&p).ranges[0];
            assert_eq!((r.first, r.pts_floor, r.shift()), (0, None, 0));
            assert_eq!(audio_plan(&p, 1).ranges[0].first, 0);
        }
    }

    #[test]
    fn start_snap_modes() {
        let ix = std_index(600);
        let start = |snap: StartSnap, a: f64| {
            let o = PlanOptions {
                start_snap: snap,
                ..PlanOptions::default()
            };
            let p = plan(&ix, &[(a, 15.0)], &o).unwrap();
            video_plan(&p).ranges[0].src_start / FD
        };
        assert_eq!(start(StartSnap::Before, 5.5), 150);
        assert_eq!(start(StartSnap::After, 5.5), 180);
        assert_eq!(start(StartSnap::Nearest, 5.5), 150);
        assert_eq!(start(StartSnap::Nearest, 5.7), 180);
        assert_eq!(start(StartSnap::Before, 6.006), 180);
        assert_eq!(start(StartSnap::After, 6.006), 180);
        // Before the first key frame is the start of the file.
        assert_eq!(start(StartSnap::After, 0.0), 0);
        // After snapping past the end of the range, the range is dropped.
        let o = PlanOptions {
            start_snap: StartSnap::After,
            ..PlanOptions::default()
        };
        assert_eq!(plan(&ix, &[(5.5, 5.9)], &o), Err(PlanError::NothingKept));
    }

    #[test]
    fn selectors_and_seek() {
        let ix = std_index(600);
        let p = fast(&ix, &[(10.0, 15.0)]);
        assert_eq!(audio_plan(&p, 1).selector, Selector::Pos);
        let s = p.seek_to.expect("a seek for a late start");
        let first_dts = VTB.secs(ix.packets[0][video_plan(&p).ranges[0].first].dts);
        assert!(s >= 1.0 && s <= first_dts - 2.0 + 1e-9, "{s} {first_dts}");
        // Near the start: no seek.
        assert_eq!(fast(&ix, &[(0.5, 3.0)]).seek_to, None);
        // Missing or repeated positions select by ordinal and forbid the seek.
        for mode in [PosMode::Missing, PosMode::Repeated] {
            let ix = index_of(
                V::closed(600).packets(),
                vec![(StreamKind::Audio, "ac3", ATB, audio(1000, 1536, 0, mode))],
            );
            let p = fast(&ix, &[(10.0, 15.0)]);
            assert_eq!(audio_plan(&p, 1).selector, Selector::Ordinal);
            assert_eq!(video_plan(&p).selector, Selector::Pos);
            assert_eq!(p.seek_to, None);
        }
        // Subtitles do not block the seek.
        let mut ix = std_index(600);
        ix.streams
            .push(stream(2, StreamKind::Subtitle, "subrip", TimeBase::MILLIS));
        ix.packets.push(Vec::new());
        assert!(fast(&ix, &[(10.0, 15.0)]).seek_to.is_some());
    }

    /// The audio to video offset at every join, in seconds, and the total length difference.
    fn audio_offsets(
        p: &ExportPlan,
        ix: &MediaIndex,
        stream: usize,
        pos: usize,
    ) -> (Vec<f64>, f64) {
        let vp = video_plan(p);
        let ap = audio_plan(p, stream);
        let atb = ix.streams[pos].time_base.unwrap();
        let packet = atb.secs(ix.packets[pos][1].pts - ix.packets[pos][0].pts);
        let mut offsets = Vec::new();
        for ar in &ap.ranges {
            let s = atb.secs(ar.src_start);
            let vr = vp
                .ranges
                .iter()
                .rev()
                .find(|v| VTB.secs(v.src_start) <= s + packet)
                .unwrap();
            let expected = VTB.secs(vr.out_start) + (s - VTB.secs(vr.src_start));
            offsets.push(atb.secs(ar.out_start) - expected);
        }
        let last = ap.ranges.last().unwrap();
        let total = atb.secs(last.out_start + last.src_end - last.src_start);
        (offsets, total - p.duration)
    }

    #[test]
    fn fifty_cuts_keep_audio_in_sync() {
        let ix = std_index(5700);
        let keep: Vec<(f64, f64)> = (0..50)
            .map(|i| {
                let a = 1.0 + i as f64 * 3.5 + ((i * 37) % 100) as f64 * 0.003;
                (a, a + 1.1 + ((i * 53) % 100) as f64 * 0.004)
            })
            .collect();
        let o = PlanOptions {
            max_ranges: 60,
            ..PlanOptions::default()
        };
        let p = plan(&ix, &keep, &o).unwrap();
        assert_eq!(video_plan(&p).ranges.len(), 50);
        assert_continuous(&ix.packets[0], &video_plan(&p).ranges);
        let half = 1024.0 / 48000.0 / 2.0;
        let (offsets, total) = audio_offsets(&p, &ix, 1, 1);
        assert!(offsets.len() >= 50);
        for (i, o) in offsets.iter().enumerate() {
            assert!(o.abs() <= half + 1e-6, "join {i}: {o}");
        }
        assert!(total.abs() <= half + 1e-6, "total {total}");
        // Audio packets never overlap between ranges.
        let ar = &audio_plan(&p, 1).ranges;
        assert!(ar.windows(2).all(|w| w[0].end <= w[1].first));
    }

    #[test]
    fn several_audio_tracks_each_within_half_a_packet() {
        let secs = 130.0;
        let ix = index_of(
            V::closed(3900).packets(),
            vec![
                (
                    StreamKind::Audio,
                    "aac",
                    ATB,
                    audio((secs * 46.875) as usize, 1024, -1024, PosMode::Real),
                ),
                (
                    StreamKind::Audio,
                    "ac3",
                    ATB,
                    audio((secs * 31.25) as usize, 1536, 0, PosMode::Missing),
                ),
            ],
        );
        let keep: Vec<(f64, f64)> = (0..30)
            .map(|i| {
                let a = 2.0 + i as f64 * 4.1 + ((i * 29) % 100) as f64 * 0.005;
                (a, a + 1.7 + ((i * 41) % 100) as f64 * 0.01)
            })
            .collect();
        let o = PlanOptions {
            max_ranges: 60,
            ..PlanOptions::default()
        };
        let p = plan(&ix, &keep, &o).unwrap();
        assert_eq!(p.audio_streams, vec![1, 2]);
        for (stream, pkt) in [(1, 1024.0), (2, 1536.0)] {
            let half = pkt / 48000.0 / 2.0;
            let (offsets, total) = audio_offsets(&p, &ix, stream, stream);
            for (i, o) in offsets.iter().enumerate() {
                assert!(o.abs() <= half + 1e-6, "stream {stream} join {i}: {o}");
            }
            assert!(total.abs() <= half + 1e-6, "stream {stream} total {total}");
        }
        assert_eq!(audio_plan(&p, 2).selector, Selector::Ordinal);
        // Selecting one track drops the other.
        let o = PlanOptions {
            audio_streams: Some(vec![2]),
            ..o
        };
        let p = plan(&ix, &keep, &o).unwrap();
        assert_eq!(p.audio_streams, vec![2]);
        assert!(p.streams.iter().all(|s| s.stream != 1));
    }

    #[test]
    fn chapters_are_clipped_merged_and_dropped() {
        let mut ix = std_index(600);
        let ch = |s: f64, e: f64, t: &str| Chapter {
            start: s,
            end: e,
            title: t.into(),
        };
        ix.chapters = vec![
            ch(0.0, 5.0, "A"),
            ch(5.0, 12.0, "B"),
            ch(3.0, 9.0, "X"),
            ch(4.2, 4.5, "gone"),
            ch(3.8, 4.2, "short"),
            ch(12.0, 20.0, "C"),
        ];
        let o = PlanOptions {
            precision: Precision::Exact,
            ..PlanOptions::default()
        };
        let p = plan(&ix, &[(0.0, 4.0), (8.0, 10.0)], &o).unwrap();
        let got: Vec<(&str, f64, f64)> = p
            .chapters
            .iter()
            .map(|c| (c.title.as_str(), c.start, c.end))
            .collect();
        assert_eq!(got, vec![("A", 0.0, 4.0), ("B", 4.0, 6.0), ("X", 3.0, 5.0)]);
        let o = PlanOptions {
            chapters: false,
            ..o
        };
        assert!(plan(&ix, &[(0.0, 4.0)], &o).unwrap().chapters.is_empty());
    }

    #[test]
    fn identity_plan_touches_nothing() {
        let ix = std_index(600);
        let p = fast(&ix, &[(0.0, ix.duration_secs)]);
        assert!(p.identity);
        assert_eq!(p.streams.len(), 2);
        for s in &p.streams {
            let pk = &ix.packets[s.stream];
            assert_eq!(s.ranges.len(), 1);
            let r = &s.ranges[0];
            assert_eq!(
                (r.first, r.end, r.pts_floor, r.shift()),
                (0, pk.len(), None, 0)
            );
        }
        assert!((p.duration - ix.duration_secs).abs() < 1e-9);
        assert_eq!(p.seek_to, None);
        // Slightly over the end still counts.
        assert!(fast(&ix, &[(0.005, ix.duration_secs + 5.0)]).identity);
        assert!(!fast(&ix, &[(1.0, ix.duration_secs)]).identity);
    }

    #[test]
    fn exact_plan() {
        let mut ix = std_index(600);
        let subs: Vec<Packet> = (0..20)
            .map(|i| Packet {
                pts: i * 1000,
                dts: i * 1000,
                duration: 900,
                pos: 100 + i * 50,
                size: 40,
                key: true,
            })
            .collect();
        ix.streams
            .push(stream(2, StreamKind::Subtitle, "subrip", TimeBase::MILLIS));
        ix.packets.push(subs);
        let o = PlanOptions {
            precision: Precision::Exact,
            ..PlanOptions::default()
        };
        let p = plan(&ix, &[(2.0, 4.5), (8.0, 9.0)], &o).unwrap();
        assert_eq!(p.precision, Precision::Exact);
        assert_eq!(p.streams.len(), 1);
        assert_eq!(p.streams[0].kind, StreamKind::Subtitle);
        assert_eq!(p.streams[0].selector, Selector::Pts);
        assert_eq!(p.audio_streams, vec![1]);
        assert!((p.duration - 3.5).abs() < 1e-9);
        assert_eq!(p.kept[1].requested, (8.0, 9.0));
        assert_eq!(p.kept[1].effective, (8.0, 9.0));
        assert!((p.kept[1].out_start - 2.5).abs() < 1e-9);
        let s = &p.streams[0].ranges;
        assert_eq!((s[0].first, s[0].end), (2, 5));
        assert_eq!(s[1].out_start, 2500);
        assert_eq!(s[1].src_start, 8000);
        assert!(p.video_pieces.is_empty());
        assert!(p.estimated_bytes > 65536);
        let f = fast(&ix, &[(2.0, 4.5), (8.0, 9.0)]);
        assert!(estimate_seconds(&p, &ix) > estimate_seconds(&f, &ix));
        assert!(estimate_seconds(&f, &ix) > 0.0);
        // Subtitles can be turned off.
        let o = PlanOptions {
            subtitles: false,
            ..o
        };
        assert!(plan(&ix, &[(2.0, 4.5)], &o).unwrap().streams.is_empty());
    }

    #[test]
    fn smart_plan() {
        let ix = std_index(600);
        let o = PlanOptions {
            precision: Precision::Smart,
            ..PlanOptions::default()
        };
        // Start between key frames 150 (5.005 s) and 180 (6.006 s).
        let p = plan(&ix, &[(5.5, 12.0)], &o).unwrap();
        assert_eq!(p.precision, Precision::Smart);
        assert!(p.streams.iter().all(|s| s.kind != StreamKind::Video));
        assert_eq!(audio_plan(&p, 1).ranges.len(), 1);
        let pieces = &p.video_pieces;
        assert!(
            matches!(pieces.first(), Some(VideoPiece::Encode { start, .. }) if (*start - 5.5).abs() < 1e-9)
        );
        let VideoPiece::Encode { end, out_start, .. } = pieces[0] else {
            unreachable!()
        };
        assert_eq!(out_start, 0.0);
        assert!((end - 6.006).abs() < 0.001);
        let VideoPiece::Copy(c) = &pieces[1] else {
            panic!("copy expected")
        };
        assert_eq!(c.src_start, 180 * FD);
        assert_eq!(c.pts_floor, Some(180 * FD));
        assert!((VTB.secs(c.out_start) - (end - 5.5)).abs() < 1e-3);
        // The tail is re-encoded up to 12.0 when the clean end is further away.
        let total: f64 = pieces
            .iter()
            .map(|pc| match pc {
                VideoPiece::Encode { start, end, .. } => end - start,
                VideoPiece::Copy(r) => VTB.secs(r.src_end - r.src_start),
            })
            .sum();
        assert!((total - 6.5).abs() < 0.02, "{total}");
        assert!((p.duration - 6.5).abs() < 0.02);
        // Pieces are placed one after the other.
        let mut at = 0.0;
        for pc in pieces {
            let (o, len) = match pc {
                VideoPiece::Encode {
                    start,
                    end,
                    out_start,
                } => (*out_start, end - start),
                VideoPiece::Copy(r) => (VTB.secs(r.out_start), VTB.secs(r.src_end - r.src_start)),
            };
            assert!((o - at).abs() < 1e-3, "{o} vs {at}");
            at += len;
        }
        // On a key frame it is a plain copy.
        let p = plan(&ix, &[(6.006, 12.0)], &o).unwrap();
        assert!(matches!(p.video_pieces[0], VideoPiece::Copy(_)));
        // No key frame inside the range: one encode.
        let p = plan(&ix, &[(5.1, 5.6)], &o).unwrap();
        assert_eq!(p.video_pieces.len(), 1);
        assert!(matches!(p.video_pieces[0], VideoPiece::Encode { .. }));
        // Two ranges: the second piece list continues the output.
        let p = plan(&ix, &[(2.0, 5.0), (9.0, 11.0)], &o).unwrap();
        assert_eq!(p.kept.len(), 2);
        assert!((p.kept[1].out_start - 3.0).abs() < 0.02);
        assert!((p.duration - 5.0).abs() < 0.02);
    }

    #[test]
    fn smart_is_unavailable_for_some_sources() {
        let mut ix = std_index(600);
        let o = PlanOptions {
            precision: Precision::Smart,
            ..PlanOptions::default()
        };
        let keep = [(2.0, 5.0)];
        ix.streams[0].codec = "hevc".into();
        assert!(matches!(
            plan(&ix, &keep, &o),
            Err(PlanError::SmartUnavailable(_))
        ));
        ix.streams[0].codec = "h264".into();
        assert!(plan(&ix, &keep, &o).is_ok());
        ix.streams[0].field_order = Some("tt".into());
        assert!(matches!(
            plan(&ix, &keep, &o),
            Err(PlanError::SmartUnavailable(_))
        ));
        ix.streams[0].field_order = Some("progressive".into());
        ix.streams[0].dolby_vision = true;
        assert!(matches!(
            plan(&ix, &keep, &o),
            Err(PlanError::SmartUnavailable(_))
        ));
        ix.streams[0].dolby_vision = false;
        ix.streams[0].has_b_frames = 3;
        assert!(matches!(
            plan(&ix, &keep, &o),
            Err(PlanError::SmartUnavailable(_))
        ));
    }

    #[test]
    fn errors_and_normalisation() {
        let ix = std_index(600);
        let o = PlanOptions::default();
        assert_eq!(plan(&ix, &[], &o), Err(PlanError::NothingKept));
        assert_eq!(plan(&ix, &[(3.0, 3.0004)], &o), Err(PlanError::NothingKept));
        assert_eq!(plan(&ix, &[(30.0, 40.0)], &o), Err(PlanError::NothingKept));
        // Unsorted, overlapping and out of range input is cleaned up.
        let p = plan(
            &ix,
            &[(9.0, 12.0), (-4.0, 3.0), (2.5, 4.0), (11.0, 99.0)],
            &o,
        )
        .unwrap();
        assert_eq!(p.kept.len(), 2);
        assert_eq!(p.kept[0].requested, (0.0, 4.0));
        assert_eq!(p.kept[1].requested.0, 9.0);
        assert!((p.kept[1].requested.1 - ix.duration_secs).abs() < 1e-9);
        // Too many ranges.
        let many: Vec<(f64, f64)> = (0..4)
            .map(|i| (i as f64 * 3.0, i as f64 * 3.0 + 1.0))
            .collect();
        let o3 = PlanOptions {
            max_ranges: 3,
            ..PlanOptions::default()
        };
        assert_eq!(
            plan(&ix, &many, &o3),
            Err(PlanError::TooManySegments { max: 3 })
        );
        assert!(plan(&ix, &many[..3], &o3).is_ok());
        // No video, no key frame.
        let mut no_video = ix.clone();
        no_video.streams[0].kind = Some(StreamKind::Audio);
        assert_eq!(plan(&no_video, &[(1.0, 2.0)], &o), Err(PlanError::NoVideo));
        let mut no_key = ix.clone();
        no_key.packets[0].iter_mut().for_each(|p| p.key = false);
        assert_eq!(plan(&no_key, &[(1.0, 2.0)], &o), Err(PlanError::NoKeyframe));
    }

    #[test]
    fn subtitles_follow_the_video() {
        let mut ix = std_index(600);
        let subs: Vec<Packet> = (0..20)
            .map(|i| Packet {
                pts: i * 1000,
                dts: i * 1000,
                duration: 900,
                pos: -1,
                size: 40,
                key: true,
            })
            .collect();
        ix.streams
            .push(stream(2, StreamKind::Subtitle, "subrip", TimeBase::MILLIS));
        ix.packets.push(subs);
        let p = fast(&ix, &[(2.0, 4.5), (10.0, 14.0)]);
        let s = p
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Subtitle)
            .unwrap();
        assert_eq!(s.selector, Selector::Pts);
        let v = &video_plan(&p).ranges;
        assert_eq!(s.ranges.len(), 2);
        for (sr, vr) in s.ranges.iter().zip(v) {
            assert_eq!(sr.src_start, VTB.rescale(vr.src_start, TimeBase::MILLIS));
            assert_eq!(sr.out_start, VTB.rescale(vr.out_start, TimeBase::MILLIS));
            assert_eq!(sr.shift(), sr.src_start - sr.out_start);
        }
        assert!(s.ranges[0].end > s.ranges[0].first);
    }

    #[test]
    fn planner_is_fast_on_a_million_packets() {
        let frames = 1_000_000;
        let v = V::closed(frames);
        let vpk = v.packets();
        let secs = frames as f64 * 1001.0 / 30000.0;
        let apk = audio((secs * 46.875) as usize, 1024, -1024, PosMode::Real);
        let ix = index_of(vpk, vec![(StreamKind::Audio, "aac", ATB, apk)]);
        let keep: Vec<(f64, f64)> = (0..20)
            .map(|i| {
                let a = 100.0 + i as f64 * 1500.0;
                (a, a + 700.0)
            })
            .collect();
        let o = PlanOptions {
            max_ranges: 40,
            ..PlanOptions::default()
        };
        let t = std::time::Instant::now();
        let p = plan(&ix, &keep, &o).unwrap();
        let elapsed = t.elapsed();
        assert_eq!(video_plan(&p).ranges.len(), 20);
        assert!(audio_plan(&p, 1).ranges.len() >= 20);
        if !cfg!(debug_assertions) {
            assert!(elapsed.as_secs_f64() < 1.0, "{elapsed:?}");
        }
    }
}
