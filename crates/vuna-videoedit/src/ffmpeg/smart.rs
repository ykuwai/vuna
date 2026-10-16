//! Smart mode: re-encode only from a cut to the next keyframe, copy the rest.
//!
//! The main video is written piece by piece as hidden MPEG-TS files next to the destination
//! (parameter sets travel in band, so a piece may carry its own): copied pieces use the fast mode
//! bitstream filters plus `h264_mp4toannexb`, re-encoded pieces use libx264 with a second
//! sequence parameter set id so they do not clash with the source's. The pieces are then joined
//! by the concat demuxer (each with its exact duration) while audio, subtitles, chapters and
//! metadata come from the source in the same run.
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
use super::{COPY_END, COUNTER, Ffmpeg, TempFiles, free_space};
use crate::backend::{CancelFlag, ExportError, ExportRequest, Progress, Stage};
use crate::index::{MediaIndex, NO_TS, StreamInfo, StreamKind};
use crate::naming::Container;
use crate::plan::{ExportPlan, PacketRange, Selector, StreamPlan, VideoPiece};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// What one smart export works on.
pub(super) struct Job<'a> {
    pub request: &'a ExportRequest,
    pub container: &'a Container,
    pub dir: &'a Path,
    pub out: &'a Path,
    pub chapters: Option<&'a Path>,
}

/// Seconds of slack when a time is compared with a frame's presentation time.
const EPS: f64 = 1e-6;
/// An encoded second costs about this many copied seconds of waiting, for the progress bar.
const ENCODE_WEIGHT: f64 = 12.0;
/// Where the pieces end in the progress bar; the join takes the rest of the copy range.
const PIECES_END: f64 = 0.85;

pub(super) fn supports(caps: &Caps, video: &StreamInfo) -> Result<(), String> {
    if !caps.libx264 {
        return Err("this ffmpeg has no libx264 encoder".into());
    }
    if video.codec != "h264" {
        return Err(format!(
            "the video is {}, smart cut needs h264",
            video.codec
        ));
    }
    if matches!(
        video.field_order.as_deref(),
        Some("tt" | "bb" | "tb" | "bt")
    ) {
        return Err("the video is interlaced".into());
    }
    if video.dolby_vision {
        return Err("the video has Dolby Vision".into());
    }
    if video.has_b_frames > 2 {
        return Err(format!(
            "the video reorders {} frames, smart cut handles two",
            video.has_b_frames
        ));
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
            .map(|p| if p.pts != NO_TS { p.pts } else { p.dts })
            .filter(|&t| t != NO_TS)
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

/// What a re-encoded piece draws: a simple chain (`-vf`), or a graph over more inputs (the
/// overlays, given with their options) whose output is `[vout]`.
#[derive(Default)]
struct Filters {
    vf: Option<String>,
    graph: Option<String>,
    inputs: Vec<OsString>,
}

/// One piece of the video, ready to be written.
enum Piece {
    Encode {
        /// The first frame's media time; `ss` is a little before it.
        first: f64,
        frames: usize,
        duration: f64,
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
    /// The frame at `first` held for `frames` frames (`duration` long), black when `black`, with
    /// the overlays from `start` on the timeline drawn over it.
    Tail {
        first: f64,
        frames: usize,
        duration: f64,
        filters: Filters,
    },
}

impl Piece {
    fn duration(&self) -> f64 {
        match self {
            Piece::Encode { duration, .. }
            | Piece::Copy { duration, .. }
            | Piece::Tail { duration, .. } => *duration,
        }
    }
}

/// Whether every packet has a byte position and the positions strictly increase.
fn selectable_by_pos(index: &MediaIndex, v: usize) -> bool {
    let pk = &index.packets[v];
    pk.iter().all(|p| p.pos >= 0) && pk.windows(2).all(|w| w[0].pos < w[1].pos)
}

fn pieces_of(index: &MediaIndex, v: usize, plan: &ExportPlan) -> Vec<Piece> {
    let frames = Frames::new(index, v);
    let by_pos = selectable_by_pos(index, v);
    let tb = index.streams[v]
        .time_base
        .unwrap_or(crate::time::TimeBase::MILLIS);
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
                // The piece's frames start at 0 (`setpts`), so a mask's media time is `t + first`.
                // These frames keep the coded orientation (`-noautorotate`).
                let masks = crate::mask::filter_chain(
                    &plan.masks,
                    &crate::mask::Picture::coded(&index.streams[v]),
                    first,
                    Some((first - EPS, first + duration)),
                );
                let base = match &masks {
                    Some(chain) => format!("setpts=PTS-STARTPTS,{chain}"),
                    None => "setpts=PTS-STARTPTS".to_string(),
                };
                let filters = with_overlays(plan, index, v, base, masks.is_some(), first, duration);
                out.push(Piece::Encode {
                    first,
                    frames: i1 - i0,
                    duration,
                    filters,
                });
            }
            VideoPiece::Copy(range) => {
                let pk = &index.packets[v][range.first];
                let dts = if pk.dts != NO_TS { pk.dts } else { pk.pts };
                let seek = (by_pos && dts != NO_TS)
                    .then(|| index.media_secs(v, dts) - 2.0)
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
                let Some(&first) = i.checked_sub(1).and_then(|i| frames.times.get(i)) else {
                    continue;
                };
                let masks = crate::mask::filter_chain(
                    &plan.masks,
                    &crate::mask::Picture::coded(&index.streams[v]),
                    first,
                    Some((first - EPS, first + EPS)),
                );
                let frames = (*n).max(1);
                let base = tail_filters(frames, *black, masks.as_deref());
                let filters = with_overlays(plan, index, v, base, true, *start, *secs);
                out.push(Piece::Tail {
                    first,
                    frames,
                    duration: *secs,
                    filters,
                });
            }
        }
    }
    out
}

/// The filters of a re-encoded piece: `base` (a chain whose frames start at 0, which is `from`
/// on the timeline; `needed` when it must run even without overlays), and the overlays shown in
/// `[from, from + duration)` drawn over it, each one more input.
fn with_overlays(
    plan: &ExportPlan,
    index: &MediaIndex,
    v: usize,
    base: String,
    needed: bool,
    from: f64,
    duration: f64,
) -> Filters {
    let to = from + duration;
    let shown: Vec<&crate::overlay::OverlayClip> = crate::overlay::drawing_order(&plan.overlays)
        .into_iter()
        .filter(|o| o.at < to - EPS && o.end() > from + EPS)
        .collect();
    if shown.is_empty() {
        return Filters {
            vf: needed.then_some(base),
            ..Filters::default()
        };
    }
    let mut inputs: Vec<OsString> = Vec::new();
    let mut sources = Vec::new();
    for (k, o) in shown.iter().enumerate() {
        // The overlay's source time at the piece's start; read from a little before, from the
        // keyframe before that (`-noaccurate_seek` keeps those frames, their times stay the
        // source's minus the seek). No `-t`: it would count from that keyframe; the graph's
        // `trim` ends the input instead.
        let need = o.source_in + (from - o.at).max(0.0);
        let seek = (need - 0.5).max(0.0);
        push(
            &mut inputs,
            &[
                "-noautorotate",
                "-noaccurate_seek",
                "-ss",
                &format!("{seek:.6}"),
                "-i",
            ],
        );
        inputs.push(o.file.clone().into());
        sources.push(crate::overlay::Source {
            clip: o,
            input: format!("[{}:v:0]", k + 1),
            shift: seek,
        });
    }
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
    Filters {
        vf: None,
        graph: Some(graph),
        inputs,
    }
}

/// The filters of a tail piece: its first frame alone, from time 0, masked, filled black when
/// asked, then held for `frames` frames.
fn tail_filters(frames: usize, black: bool, masks: Option<&str>) -> String {
    let mut f = String::from("trim=end_frame=1,setpts=PTS-STARTPTS");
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

fn push(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

/// The arguments that re-encode one piece into an MPEG-TS file.
fn encode_args(
    index: &MediaIndex,
    v: usize,
    source: &Path,
    out: &Path,
    first: f64,
    frames: usize,
    filters: &Filters,
) -> Vec<OsString> {
    let info = &index.streams[v];
    let mut a = Vec::new();
    // The copied pieces keep the source's coded size and its display matrix, so these must too.
    push(&mut a, &["-noautorotate"]);
    push(
        &mut a,
        &["-ss", &format!("{:.6}", (first - 0.001).max(0.0))],
    );
    a.push("-i".into());
    a.push(source.into());
    a.extend(filters.inputs.iter().cloned());
    match &filters.graph {
        Some(g) => push(&mut a, &["-filter_complex", g, "-map", "[vout]"]),
        None => push(&mut a, &["-map", &format!("0:{v}")]),
    }
    push(&mut a, &["-an", "-sn", "-dn"]);
    push(&mut a, &["-frames:v", &frames.to_string()]);
    if let Some(f) = &filters.vf {
        push(&mut a, &["-vf", f]);
    }
    push(
        &mut a,
        &["-c:v", "libx264", "-preset", "medium", "-crf", "16"],
    );
    // Keep the source's own parameter set (id 0) apart from this one.
    let mut x264 = String::from("sps-id=1");
    match info.has_b_frames {
        0 => push(&mut a, &["-bf", "0"]),
        1 => {
            push(&mut a, &["-bf", "1", "-b_strategy", "0"]);
            x264.push_str(":b-pyramid=none");
        }
        _ => push(&mut a, &["-bf", "2"]),
    }
    push(&mut a, &["-x264-params", &x264]);
    if let Some(p) = profile_option(info) {
        push(&mut a, &["-profile:v", p]);
    }
    if let Some(l) = info.level.and_then(level_option) {
        push(&mut a, &["-level", &l]);
    }
    push(&mut a, &["-pix_fmt", "yuv420p"]);
    command::color_args(&mut a, info);
    push(&mut a, &["-fps_mode", "passthrough", "-f", "mpegts", "-y"]);
    a.push(out.into());
    a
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
        let p = path.to_string_lossy().replace('\'', "'\\''");
        s.push_str(&format!("file '{p}'\nduration {duration:.6}\n"));
    }
    s
}

/// The arguments of the join: video from the concat list, everything else from the source.
fn join_args(
    plan: &ExportPlan,
    index: &MediaIndex,
    job: &Job<'_>,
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
    if let Some(ss) = plan.seek_to {
        push(&mut a, &["-ss", &format!("{ss:.3}")]);
    }
    a.push("-i".into());
    a.push(job.request.source.clone().into());
    if let Some(ch) = job.chapters {
        push(&mut a, &["-f", "ffmetadata", "-i"]);
        a.push(ch.into());
    }
    // The sound made again reads the source (input 1) and the clips after the chapters.
    let first_clip = 2 + usize::from(job.chapters.is_some());
    let mixed = command::mix_filter(plan, 1, first_clip);
    for c in mixed.iter().flat_map(|m| &m.1) {
        a.push("-i".into());
        a.push(c.into());
    }
    if job.chapters.is_some() {
        push(&mut a, &["-map_chapters", "2"]);
    } else {
        push(&mut a, &["-map_chapters", "-1"]);
    }
    push(&mut a, &["-map_metadata", "1", "-map", "0:v:0"]);
    if let Some((graph, _)) = &mixed {
        push(&mut a, &["-filter_complex", graph, "-c:0", "copy"]);
        command::map_streams(&mut a, plan, index, 1, 1, job.container);
        command::finish(&mut a, job.container, job.out);
        return a;
    }
    let streams = command::ordered_streams(plan);
    for sp in &streams {
        push(&mut a, &["-map", &format!("1:{}", sp.stream)]);
    }
    push(&mut a, &["-c", "copy"]);
    for (i, sp) in streams.iter().enumerate() {
        let chain = command::bsf_chain(index, sp);
        if !chain.is_empty() {
            push(&mut a, &[&format!("-bsf:{}", i + 1), &chain]);
        }
    }
    command::finish(&mut a, job.container, job.out);
    a
}

fn temp_error(dir: &Path, e: std::io::Error) -> ExportError {
    super::io_error("create a temporary file in", dir, e)
}

pub(super) fn run(
    ff: &Ffmpeg,
    job: &Job<'_>,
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
    let pieces = pieces_of(index, v, plan);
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

    let stem = request
        .source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".into());
    let encodes = pieces
        .iter()
        .filter(|p| matches!(p, Piece::Encode { .. } | Piece::Tail { .. }))
        .count();
    let weight = |p: &Piece| match p {
        Piece::Encode { duration, .. } | Piece::Tail { duration, .. } => duration * ENCODE_WEIGHT,
        Piece::Copy { duration, .. } => *duration,
    };
    let total: f64 = pieces.iter().map(weight).sum::<f64>().max(EPS);

    let mut done = 0.0;
    let mut encoded = 0;
    let mut written: Vec<(PathBuf, f64)> = Vec::new();
    for (n, piece) in pieces.iter().enumerate() {
        let (path, file) = vuna_edit::create_temp_file(job.dir, &format!("{stem}.part{n}"))
            .map_err(|e| temp_error(job.dir, e))?;
        drop(file);
        files.add_noted(path.clone());
        let (stage, args) = match piece {
            Piece::Encode {
                first,
                frames,
                filters,
                ..
            } => {
                encoded += 1;
                (
                    Stage::Encode {
                        piece: encoded,
                        of: encodes,
                    },
                    encode_args(index, v, &request.source, &path, *first, *frames, filters),
                )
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
            Piece::Tail {
                first,
                frames,
                filters,
                ..
            } => {
                encoded += 1;
                (
                    Stage::Encode {
                        piece: encoded,
                        of: encodes,
                    },
                    encode_args(index, v, &request.source, &path, *first, *frames, filters),
                )
            }
        };
        let share = weight(piece) / total;
        let length = piece.duration().max(EPS);
        let base = done / total;
        ff.run(args, cancel, &mut |secs| {
            // An encoded piece reports from its own zero, a copied one in source time.
            let inside = match piece {
                Piece::Encode { .. } | Piece::Tail { .. } => secs / length,
                Piece::Copy { .. } => (secs / length).min(1.0),
            }
            .clamp(0.0, 1.0);
            progress(Progress {
                stage,
                fraction: (base + share * inside) * PIECES_END,
            });
        })?;
        done += weight(piece);
        written.push((path, piece.duration()));
    }

    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let list =
        std::env::temp_dir().join(format!("vuna-concat-{}-{n}.ffconcat", std::process::id()));
    files.add(list.clone());
    fs::write(&list, concat_list(&written)).map_err(|e| super::io_error("write", &list, e))?;

    let rotation = index.streams[v].rotation.filter(|r| r.abs() > f64::EPSILON);
    let args = join_args(plan, index, job, &list, rotation);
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
