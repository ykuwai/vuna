//! Smart mode: re-encode only from a cut to the next keyframe, copy the rest.
//!
//! The main video is written piece by piece as hidden MPEG-TS files next to the destination
//! (parameter sets travel in band, so a piece may carry its own): copied pieces use the fast mode
//! bitstream filters plus `h264_mp4toannexb`, re-encoded pieces use libx264 with a second
//! sequence parameter set id so they do not clash with the source's. Without libx264 (vuna.app's
//! own LGPL ffmpeg) they are made by Apple's encoder, told that other frames come before and after
//! them; its parameter sets take id 0 like the source's, which H.264 allows from a keyframe that
//! starts afresh (IDR), as every piece does. The pieces are then joined
//! by the concat demuxer (each with its exact duration) while audio, subtitles, chapters and
//! metadata come from the source in the same run.
//!
//! **Re-encoded pieces are cut by their frames' own times.** A piece's run reads the source with
//! `-copyts` from well before the keyframe its first frame needs (a GOP and a second earlier:
//! MPEG-TS has no index, and ffmpeg's seek there lands on the first keyframe *after* the asked
//! time, so seeking to just before the frame decoded the wrong frames and left masked moments
//! unmasked), keeps exactly the frames from its first to its last with `trim` on their source
//! times, and only then starts its own time at 0 for the masks. Every written piece is counted
//! (`ffprobe -count_packets`) and must hold exactly its frames, or the export fails.
//!
//! A tail after the end of the video (`plan/tail.rs`) is one more re-encoded piece: the last
//! frame of the picture decoded once (with the masks that cover it), held with `tpad` for the
//! tail's frames (or filled black first), encoded exactly like the other re-encoded pieces so
//! the join is as clean as theirs.
//!
//! Videos placed over the picture are drawn on the re-encoded pieces they touch (the tail's
//! included): each is one more input of that piece's run (`-noautorotate`, seeked to a little
//! before the part needed without dropping the frames before the seek point, so a frame that is
//! held through a still stretch is there), and the piece's filters become a `-filter_complex`
//! whose last label is mapped.

use super::command;
use super::locate::Caps;
use super::{COPY_END, Cut, Ffmpeg, TempFiles, free_space, push};
use crate::backend::{CancelFlag, ExportError, Progress, Stage};
use crate::index::{MediaIndex, Packet, StreamInfo, StreamKind};
use crate::plan::{ExportPlan, PacketRange, Selector, StreamPlan, VideoPiece};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Seconds of slack when a time is compared with a frame's presentation time.
const EPS: f64 = 1e-6;
/// An encoded second costs about this many copied seconds of waiting, for the progress bar.
const ENCODE_WEIGHT: f64 = 12.0;
/// Where the pieces end in the progress bar; the join takes the rest of the copy range.
const PIECES_END: f64 = 0.85;

pub(super) fn supports(caps: &Caps, video: &StreamInfo) -> Result<(), String> {
    if !caps.libx264 && !caps.h264_videotoolbox {
        return Err("this ffmpeg has no libx264 or h264_videotoolbox encoder".into());
    }
    if let Some(why) = crate::plan::smart_blocker(video) {
        return Err(why);
    }
    if video.pix_fmt.as_deref() != Some("yuv420p") {
        return Err("smart cut needs 8 bit 4:2:0 video".into());
    }
    if profile_option(video).is_none() {
        return Err("the H.264 profile is not one smart cut can match".into());
    }
    Ok(())
}

/// x264's name for the source's profile.
fn profile_option(video: &StreamInfo) -> Option<&'static str> {
    match video.profile.as_deref()?.to_ascii_lowercase().as_str() {
        "baseline" | "constrained baseline" => Some("baseline"),
        "main" => Some("main"),
        "high" => Some("high"),
        _ => None,
    }
}

/// Apple's encoder's name for the source's profile.
fn videotoolbox_profile(video: &StreamInfo) -> Option<&'static str> {
    match video.profile.as_deref()?.to_ascii_lowercase().as_str() {
        "baseline" => Some("baseline"),
        "constrained baseline" => Some("constrained_baseline"),
        "main" => Some("main"),
        "high" => Some("high"),
        _ => None,
    }
}

/// `4.1` for ffprobe's level 41.
fn level_option(level: i64) -> Option<String> {
    (level >= 10).then(|| format!("{}.{}", level / 10, level % 10))
}

/// Presentation times of the main video in media seconds, sorted.
struct Frames {
    times: Vec<f64>,
    /// The end of the last frame.
    end: f64,
}

impl Frames {
    fn new(index: &MediaIndex, v: usize) -> Frames {
        let mut times: Vec<f64> = index.packets[v]
            .iter()
            .filter_map(Packet::time)
            .map(|t| index.media_secs(v, t))
            .collect();
        times.sort_by(f64::total_cmp);
        let end = index
            .presentation_end(v)
            .map_or(0.0, |e| index.media_secs(v, e));
        Frames { times, end }
    }

    /// The index of the first frame shown at or after `t`.
    fn first_at_or_after(&self, t: f64) -> usize {
        self.times.partition_point(|&x| x < t - EPS)
    }

    fn time_or_end(&self, i: usize) -> f64 {
        self.times.get(i).copied().unwrap_or(self.end)
    }
}

/// What a re-encoded piece draws: a chain on the source's frames (`-vf`), or a graph over more
/// inputs (the overlays, given with their options) whose output is `[vout]`.
enum Filters {
    Chain(String),
    Graph {
        graph: String,
        inputs: Vec<OsString>,
    },
}

/// Where a re-encoded piece's run reads the source: the input seek (media seconds, `None`:
/// from the start) and the source times (seconds as the file has them, `-copyts`) between which
/// its frames are, midway to the frames around them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Window {
    seek: Option<f64>,
    from: f64,
    to: f64,
}

/// One piece of the video, ready to be written.
enum Piece {
    /// Made again: `frames` frames from the one at `first` (media seconds), `duration` long;
    /// also a tail (the frame at `first` held).
    Encode {
        first: f64,
        frames: usize,
        duration: f64,
        window: Window,
        /// The masks and overlays drawn on this piece.
        filters: Filters,
    },
    Copy {
        range: PacketRange,
        selector: Selector,
        /// Input seek in media seconds.
        seek: Option<f64>,
        duration: f64,
    },
}

impl Piece {
    fn duration(&self) -> f64 {
        match self {
            Piece::Encode { duration, .. } | Piece::Copy { duration, .. } => *duration,
        }
    }
}

/// Whether every packet has a byte position and the positions strictly increase.
fn selectable_by_pos(index: &MediaIndex, v: usize) -> bool {
    let pk = &index.packets[v];
    pk.iter().all(|p| p.pos >= 0) && pk.windows(2).all(|w| w[0].pos < w[1].pos)
}

/// The longest stretch between two keyframes of the main video, seconds.
fn longest_gop(keys: &[f64], end: f64) -> f64 {
    keys.windows(2)
        .map(|w| w[1] - w[0])
        .chain(keys.last().map(|k| end - k))
        .fold(0.0, f64::max)
}

/// The window of frames `i0..i1` (`i1 > i0`).
fn window_of(
    index: &MediaIndex,
    frames: &Frames,
    keys: &[f64],
    gop: f64,
    i0: usize,
    i1: usize,
) -> Window {
    let first = frames.times[i0];
    let last = frames.times[i1 - 1];
    let before = i0.checked_sub(1).map(|i| frames.times[i]);
    let after = frames.times.get(i1).copied();
    let from = before.map_or(first - 0.5, |b| (b + first) / 2.0);
    let to = after.map_or(last + 0.5, |a| (last + a) / 2.0);
    // The keyframe the first frame needs, and a GOP and a second before it.
    let key = keys
        .iter()
        .rev()
        .find(|&&k| k <= first + EPS)
        .copied()
        .unwrap_or(0.0);
    let seek = (key - gop - 1.0).max(0.0);
    Window {
        seek: (seek >= 1.0).then_some(seek),
        from: from + index.start_secs,
        to: to + index.start_secs,
    }
}

/// `chain` followed by the masks' chain, when there is one.
fn masked(chain: String, masks: Option<String>) -> String {
    match masks {
        Some(m) => format!("{chain},{m}"),
        None => chain,
    }
}

fn pieces_of(index: &MediaIndex, v: usize, plan: &ExportPlan) -> Result<Vec<Piece>, ExportError> {
    let frames = Frames::new(index, v);
    let keys = index.keyframes();
    let gop = longest_gop(&keys, frames.end);
    let by_pos = selectable_by_pos(index, v);
    let tb = index.streams[v]
        .time_base
        .unwrap_or(crate::time::TimeBase::MILLIS);
    // The masks over `within` on frames whose time starts at 0 at media time `first` (`setpts`
    // after `trim`), in the coded orientation (`-noautorotate`).
    let pic = crate::mask::Picture::coded(&index.streams[v]);
    let masks = |within: (f64, f64), first: f64| {
        crate::mask::try_labelled_chain(&plan.masks, &pic, first, Some(within), "", "")
            .map_err(|e| ExportError::Unsupported(e.to_string()))
    };
    let mut out = Vec::new();
    for piece in &plan.video_pieces {
        match piece {
            VideoPiece::Encode { start, end, .. } => {
                let i0 = frames.first_at_or_after(*start);
                let i1 = frames.first_at_or_after(*end).max(i0);
                if i0 >= frames.times.len() || i1 == i0 {
                    continue;
                }
                let first = frames.times[i0];
                let duration = frames.time_or_end(i1) - first;
                let window = window_of(index, &frames, &keys, gop, i0, i1);
                let base = masked(
                    crate::graph::trim(false, window.from, window.to),
                    masks((first - EPS, first + duration), first)?,
                );
                out.push(Piece::Encode {
                    first,
                    frames: i1 - i0,
                    duration,
                    window,
                    filters: with_overlays(plan, index, v, base, first, duration),
                });
            }
            VideoPiece::Copy(range) => {
                let seek = index.packets[v][range.first]
                    .decode_time()
                    .filter(|_| by_pos)
                    .map(|dts| index.media_secs(v, dts) - 2.0)
                    .filter(|&s| s >= 1.0);
                out.push(Piece::Copy {
                    range: *range,
                    selector: if by_pos {
                        Selector::Pos
                    } else {
                        Selector::Ordinal
                    },
                    seek,
                    duration: tb.secs(range.src_end - range.src_start),
                });
            }
            VideoPiece::Tail {
                at,
                frames: n,
                secs,
                black,
                start,
                ..
            } => {
                // The last frame shown before `at`.
                let i = frames.first_at_or_after(*at);
                let Some(k) = i.checked_sub(1).filter(|&k| k < frames.times.len()) else {
                    continue;
                };
                let first = frames.times[k];
                let window = window_of(index, &frames, &keys, gop, k, k + 1);
                let frames = (*n).max(1);
                // Exactly the masks the filters would draw on that frame in the body (a mask
                // starting up to `MASK_SLACK` after it included).
                let held = masks(crate::mask::frame_window(first), first)?;
                let base = tail_filters(frames, *black, held.as_deref(), &window);
                out.push(Piece::Encode {
                    first,
                    frames,
                    duration: *secs,
                    window,
                    filters: with_overlays(plan, index, v, base, *start, *secs),
                });
            }
        }
    }
    Ok(out)
}

/// The filters of a re-encoded piece: `base` (a chain whose frames start at 0, which is `from`
/// on the timeline; `needed` when it must run even without overlays), and the overlays shown in
/// `[from, from + duration)` drawn over it, each one more input.
fn with_overlays(
    plan: &ExportPlan,
    index: &MediaIndex,
    v: usize,
    base: String,
    from: f64,
    duration: f64,
) -> Filters {
    let to = from + duration;
    let shown: Vec<&crate::overlay::OverlayClip> = crate::overlay::drawing_order(&plan.overlays)
        .into_iter()
        .filter(|o| o.at < to - EPS && o.end() > from + EPS)
        .collect();
    if shown.is_empty() {
        return Filters::Chain(base);
    }
    let mut inputs: Vec<OsString> = Vec::new();
    let sources: Vec<_> = shown
        .iter()
        .enumerate()
        .map(|(k, o)| command::overlay_input(&mut inputs, o, from, k + 1))
        .collect();
    let pic = crate::mask::Picture::coded(&index.streams[v]);
    let chain = crate::overlay::labelled_chain(
        &sources,
        &pic,
        from,
        Some((from, to)),
        "[base]",
        "[vout]",
        "ov",
    );
    let graph = match chain {
        Some(chain) => format!("[0:{v}]{base}[base];{chain}"),
        None => format!("[0:{v}]{base}[vout]"),
    };
    Filters::Graph { graph, inputs }
}

/// The filters of a tail piece: its first frame alone (by its source time), from time 0, masked,
/// filled black when asked, then held for `frames` frames.
fn tail_filters(frames: usize, black: bool, masks: Option<&str>, window: &Window) -> String {
    let mut f = format!(
        "trim=start={:.6}:end={:.6},trim=end_frame=1,setpts=PTS-STARTPTS",
        window.from, window.to
    );
    if let Some(m) = masks {
        f.push(',');
        f.push_str(m);
    }
    if black {
        f.push_str(",drawbox=c=black:t=fill");
    }
    f.push_str(&format!(
        ",tpad=stop_mode=clone:stop={}",
        frames.saturating_sub(1)
    ));
    f
}

/// The arguments that re-encode one piece into an MPEG-TS file.
#[allow(clippy::too_many_arguments)]
fn encode_args(
    caps: &Caps,
    index: &MediaIndex,
    v: usize,
    source: &Path,
    out: &Path,
    window: &Window,
    frames: usize,
    filters: &Filters,
) -> Vec<OsString> {
    let info = &index.streams[v];
    let mut a = Vec::new();
    // Every input keeps its own times: the frames are picked by them (`trim` in the filters).
    push(&mut a, &["-copyts"]);
    // The copied pieces keep the source's coded size and its display matrix, so these must too.
    push(&mut a, &["-noautorotate"]);
    if let Some(seek) = window.seek {
        // Decoding starts at a keyframe well before the frames needed; `trim` drops the rest.
        push(&mut a, &["-noaccurate_seek", "-ss", &format!("{seek:.6}")]);
    }
    a.push("-i".into());
    a.push(source.into());
    match filters {
        Filters::Graph { graph, inputs } => {
            a.extend(inputs.iter().cloned());
            push(&mut a, &["-filter_complex", graph, "-map", "[vout]"]);
        }
        Filters::Chain(vf) => push(&mut a, &["-map", &format!("0:{v}"), "-vf", vf]),
    }
    push(&mut a, &["-an", "-sn", "-dn"]);
    push(&mut a, &["-frames:v", &frames.to_string()]);
    if caps.libx264 {
        x264_args(&mut a, info);
    } else {
        videotoolbox_args(&mut a, index, v);
    }
    push(&mut a, &["-pix_fmt", "yuv420p"]);
    command::color_args(&mut a, info);
    push(&mut a, &["-fps_mode", "passthrough", "-f", "mpegts", "-y"]);
    a.push(out.into());
    a
}

/// libx264 made to match the source: its profile, level and B frame delay, at a quality the
/// copied pieces around it do not outshine.
fn x264_args(a: &mut Vec<OsString>, info: &StreamInfo) {
    push(a, &["-c:v", "libx264", "-preset", "medium", "-crf", "16"]);
    // Keep the source's own parameter set (id 0) apart from this one.
    let mut x264 = String::from("sps-id=1");
    match info.has_b_frames {
        0 => push(a, &["-bf", "0"]),
        1 => {
            push(a, &["-bf", "1", "-b_strategy", "0"]);
            x264.push_str(":b-pyramid=none");
        }
        _ => push(a, &["-bf", "2"]),
    }
    push(a, &["-x264-params", &x264]);
    if let Some(p) = profile_option(info) {
        push(a, &["-profile:v", p]);
    }
    if let Some(l) = info.level.and_then(level_option) {
        push(a, &["-level", &l]);
    }
}

/// Apple's encoder made to match the source as far as it can be told: its profile, level and
/// whether frames are reordered. It aims at a bit rate (twice the source's: a re-encoded piece is
/// short and must not look worse than the copied ones around it), and is told the piece goes
/// between other frames so its start and end join smoothly.
fn videotoolbox_args(a: &mut Vec<OsString>, index: &MediaIndex, v: usize) {
    let info = &index.streams[v];
    let rate = command::target_bit_rate(index, v) as f64 / 1.5 * 2.0;
    push(
        a,
        &[
            "-c:v",
            "h264_videotoolbox",
            "-b:v",
            &(rate.max(2e6) as u64).to_string(),
            "-allow_sw",
            "1",
            "-frames_before",
            "1",
            "-frames_after",
            "1",
        ],
    );
    // B frames only where the source has them: the pieces' frame delays must agree.
    push(a, &["-bf", if info.has_b_frames == 0 { "0" } else { "2" }]);
    let profile = videotoolbox_profile(info);
    if let Some(p) = profile {
        push(a, &["-profile:v", p]);
    }
    // Apple's encoder writes no frame rate into its parameter set (x264 does): without one, the
    // last frame of a piece at the end of the video loses its length in the join. H.264 counts
    // fields, so the tick rate is twice the frame rate.
    if let Some((num, den)) = info.avg_frame_rate.filter(|(n, d)| *n > 0 && *d > 0) {
        push(
            a,
            &[
                "-bsf:v",
                &format!("h264_metadata=tick_rate={}/{den}", num * 2),
            ],
        );
    }
    let baseline = profile.is_some_and(|p| p.ends_with("baseline"));
    if let Some(l) = info.level.and_then(|l| videotoolbox_level(l, baseline)) {
        push(a, &["-level", &l.to_string()]);
    }
}

/// The level Apple's encoder is given for the source's: the same, or the nearest above it the
/// encoder knows (it refuses the others: 1.3 is for baseline only); `None` leaves the choice to
/// it.
fn videotoolbox_level(level: i64, baseline: bool) -> Option<i64> {
    const KNOWN: [i64; 10] = [13, 30, 31, 32, 40, 41, 42, 50, 51, 52];
    (level >= 10)
        .then(|| {
            KNOWN
                .into_iter()
                .filter(|k| baseline || *k >= 30)
                .find(|k| *k >= level)
        })
        .flatten()
}

/// The arguments that copy one range of the video into an MPEG-TS file with in band parameter
/// sets.
fn copy_args(
    index: &MediaIndex,
    v: usize,
    source: &Path,
    out: &Path,
    range: &PacketRange,
    selector: Selector,
    seek: Option<f64>,
) -> Vec<OsString> {
    // The file starts at its own zero: the concat demuxer places it by its duration.
    let sp = StreamPlan {
        stream: v,
        kind: StreamKind::Video,
        selector,
        ranges: vec![PacketRange {
            out_start: 0,
            ..*range
        }],
    };
    let mut chain = command::bsf_chain(index, &sp);
    if !chain.is_empty() {
        chain.push(',');
    }
    chain.push_str("h264_mp4toannexb");
    let mut a = Vec::new();
    push(&mut a, &["-copyts"]);
    if let Some(ss) = seek {
        push(&mut a, &["-ss", &format!("{ss:.3}")]);
    }
    a.push("-i".into());
    a.push(source.into());
    push(&mut a, &["-map", &format!("0:{v}"), "-an", "-sn", "-dn"]);
    push(
        &mut a,
        &["-c:v", "copy", "-bsf:v", &chain, "-f", "mpegts", "-y"],
    );
    a.push(out.into());
    a
}

/// The concat demuxer's list: every piece with its exact length.
fn concat_list(pieces: &[(PathBuf, f64)]) -> String {
    let mut s = String::from("ffconcat version 1.0\n");
    for (path, duration) in pieces {
        // The pieces' names are made here (no line breaks); quotes are escaped.
        let p = path.to_string_lossy().replace('\'', "'\\''");
        s.push_str(&format!("file '{p}'\nduration {duration:.6}\n"));
    }
    s
}

/// The arguments of the join: video from the concat list, everything else from the source.
fn join_args(
    plan: &ExportPlan,
    index: &MediaIndex,
    job: &Cut<'_>,
    list: &Path,
    rotation: Option<f64>,
) -> Vec<OsString> {
    let mut a = Vec::new();
    push(&mut a, &["-copyts", "-f", "concat", "-safe", "0"]);
    if let Some(r) = rotation {
        push(&mut a, &["-display_rotation:v:0", &format!("{r}")]);
    }
    a.push("-i".into());
    a.push(list.into());
    // Everything but the picture from the source (input 1), the sound made again from it and
    // the clips after the chapters.
    let first_clip = 2 + usize::from(job.chapters.is_some());
    let source = &job.request.source;
    let (mixed, sound) = command::copied_with_mix(plan, source, first_clip);
    let clips = mixed.as_ref().map_or(&[][..], |m| m.1.as_slice());
    command::inputs(&mut a, 1, source, plan.seek_to, job.chapters, clips, &sound);
    push(&mut a, &["-map", "0:v:0", "-c:0", "copy"]);
    if let Some((graph, _)) = &mixed {
        push(&mut a, &["-filter_complex", graph]);
    }
    command::map_streams(&mut a, plan, index, (1, 1), job.container, mixed.is_some());
    command::finish(&mut a, job.container, job.out);
    a
}

/// A re-encoded piece must hold exactly the frames it was made for: fewer or more means its
/// frames are not the ones planned (and masks would be on the wrong pictures).
fn check_frames(
    ff: &Ffmpeg,
    part: &Path,
    want: usize,
    first: f64,
    cancel: &CancelFlag,
) -> Result<(), ExportError> {
    let args = super::probe_args(
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_packets",
            "-show_entries",
            "stream=nb_read_packets",
            "-of",
            "csv=p=0",
        ],
        part,
    );
    let out = super::run::run_capture(&ff.ffprobe, &args, cancel)?;
    let got: Option<usize> = out
        .lines()
        .find_map(|l| l.trim().trim_end_matches(',').parse().ok());
    match got {
        Some(n) if n == want => Ok(()),
        got => Err(ExportError::Unsupported(format!(
            "the piece re-encoded from {first:.3} s holds {} frames instead of {want}: \
             its frames could not be read exactly (choose the exact precision)",
            got.map_or_else(|| "an unknown number of".to_string(), |n| n.to_string())
        ))),
    }
}

fn temp_error(dir: &Path, e: std::io::Error) -> ExportError {
    super::io_error("create a temporary file in", dir, e)
}

pub(super) fn run(
    ff: &Ffmpeg,
    job: &Cut<'_>,
    files: &mut TempFiles,
    progress: &mut dyn FnMut(Progress),
    cancel: &CancelFlag,
) -> Result<(), ExportError> {
    let request = job.request;
    let plan = &request.plan;
    let index = &*request.index;
    let v = index
        .main_video()
        .ok_or_else(|| ExportError::Unsupported("the file has no video".into()))?;
    let pieces = pieces_of(index, v, plan)?;
    if pieces.is_empty() {
        return Err(ExportError::Unsupported("nothing to join".into()));
    }

    // The pieces and the result exist side by side for a while.
    let needed = (plan.estimated_bytes as f64 * 2.1) as u64 + (2 << 20);
    if let Some(available) = free_space(job.dir)
        && available < needed
    {
        return Err(ExportError::NoSpace { needed, available });
    }

    let encodes = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Encode { .. }))
        .count();
    let weight = |p: &Piece| match p {
        Piece::Encode { duration, .. } => duration * ENCODE_WEIGHT,
        Piece::Copy { duration, .. } => *duration,
    };
    let total: f64 = pieces.iter().map(weight).sum::<f64>().max(EPS);

    let mut done = 0.0;
    let mut encoded = 0;
    let mut written: Vec<(PathBuf, f64)> = Vec::new();
    for (n, piece) in pieces.iter().enumerate() {
        // Not named after the source: a long name or a line break in it must not matter here.
        let (path, file) = vuna_edit::create_temp_file(job.dir, &format!("vuna-part{n}.ts"))
            .map_err(|e| temp_error(job.dir, e))?;
        drop(file);
        files.add_noted(path.clone());
        let (stage, args) = match piece {
            Piece::Encode {
                window,
                frames,
                filters,
                ..
            } => {
                encoded += 1;
                let stage = Stage::Encode {
                    piece: encoded,
                    of: encodes,
                };
                let args = encode_args(
                    &ff.caps,
                    index,
                    v,
                    &request.source,
                    &path,
                    window,
                    *frames,
                    filters,
                );
                (stage, args)
            }
            Piece::Copy {
                range,
                selector,
                seek,
                ..
            } => (
                Stage::Copy,
                copy_args(index, v, &request.source, &path, range, *selector, *seek),
            ),
        };
        let share = weight(piece) / total;
        let length = piece.duration().max(EPS);
        let base = done / total;
        ff.run(args, cancel, &mut |secs| {
            // An encoded piece reports from its own zero, a copied one in source time.
            let inside = (secs / length).clamp(0.0, 1.0);
            progress(Progress {
                stage,
                fraction: (base + share * inside) * PIECES_END,
            });
        })?;
        if let Piece::Encode { frames, first, .. } = piece {
            check_frames(ff, &path, *frames, *first, cancel)?;
        }
        done += weight(piece);
        written.push((path, piece.duration()));
    }
    let list = files.write("concat", "ffconcat", &concat_list(&written))?;

    let rotation = index.streams[v].rotation.filter(|r| r.abs() > f64::EPSILON);
    let mut args = join_args(plan, index, job, &list, rotation);
    command::output_options(&mut args, job.options);
    ff.run(args, cancel, &mut |secs| {
        let inside = if plan.duration > 0.0 {
            (secs / plan.duration).clamp(0.0, 1.0)
        } else {
            0.0
        };
        progress(Progress {
            stage: Stage::Join,
            fraction: PIECES_END + (COPY_END - PIECES_END) * inside,
        });
    })
}

#[cfg(test)]
mod videotoolbox_tests {
    use super::*;

    #[test]
    fn apples_encoder_gets_a_level_it_knows() {
        assert_eq!(videotoolbox_level(41, false), Some(41));
        assert_eq!(videotoolbox_level(21, true), Some(30));
        assert_eq!(videotoolbox_level(12, true), Some(13));
        assert_eq!(
            videotoolbox_level(12, false),
            Some(30),
            "1.3 is baseline's only"
        );
        assert_eq!(
            videotoolbox_level(62, false),
            None,
            "past 5.2: its own choice"
        );
        assert_eq!(videotoolbox_level(0, false), None);
    }
}
