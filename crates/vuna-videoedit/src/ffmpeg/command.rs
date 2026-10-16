//! ffmpeg command lines built from a plan. Pure functions, unit tested.

use super::locate::Caps;
use super::mix::{self, MixInputs};
use crate::index::{MediaIndex, NO_TS, StreamInfo, StreamKind};
use crate::naming::{self, Container};
use crate::plan::{ExportPlan, PacketRange, Selector, StreamPlan, VideoPiece};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Options every run starts with: quiet, no stdin, machine readable progress on stdout.
pub(super) fn base_args() -> Vec<OsString> {
    [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
    ]
    .iter()
    .map(OsString::from)
    .collect()
}

fn push(args: &mut Vec<OsString>, items: &[&str]) {
    args.extend(items.iter().map(OsString::from));
}

/// `\,` for every comma: ffmpeg's option parser would otherwise split the filter chain there.
fn esc(expr: &str) -> String {
    expr.replace(',', "\\,")
}

/// The condition that is true for the packets of range `r` of stream `sp`.
fn keep_term(index: &MediaIndex, sp: &StreamPlan, r: &PacketRange) -> String {
    let packets = index.packets.get(sp.stream).map_or(&[][..], Vec::as_slice);
    let mut term = match sp.selector {
        Selector::Pos => {
            let first = packets.get(r.first).map_or(0, |p| p.pos);
            let mut t = format!("gte(pos,{first})");
            if let Some(end) = packets.get(r.end) {
                t.push_str(&format!("*lt(pos,{})", end.pos));
            }
            t
        }
        Selector::Ordinal => {
            let mut t = if r.first > 0 {
                format!("gte(n,{})", r.first)
            } else {
                String::new()
            };
            if r.end < packets.len() {
                if !t.is_empty() {
                    t.push('*');
                }
                t.push_str(&format!("lt(n,{})", r.end));
            }
            if t.is_empty() { "1".to_string() } else { t }
        }
        Selector::Pts => return format!("gte(pts,{})*lt(pts,{})", r.src_start, r.src_end),
    };
    if let Some(floor) = r.pts_floor {
        // A closed GOP has nothing shown before its keyframe: the term would never drop a packet.
        let end = r.end.min(packets.len());
        let needed = packets
            .get(r.first..end)
            .is_none_or(|run| run.iter().any(|p| p.pts == NO_TS || p.pts < floor));
        if needed {
            term.push_str(&format!("*gte(pts,{floor})"));
        }
    }
    term
}

/// `not(range1+range2+...)`, or `None` when the only range keeps every packet.
fn drop_expr(index: &MediaIndex, sp: &StreamPlan) -> Option<String> {
    let packets = index.packets.get(sp.stream).map_or(0, Vec::len);
    if let [r] = sp.ranges.as_slice()
        && sp.selector != Selector::Pts
        && r.first == 0
        && r.end >= packets
        && r.pts_floor.is_none()
    {
        return None;
    }
    let terms: Vec<String> = sp.ranges.iter().map(|r| keep_term(index, sp, r)).collect();
    Some(format!("not({})", terms.join("+")))
}

/// The ticks to subtract: the first range's shift plus a step at the source pts of every later
/// range. `None` when nothing moves.
fn shift_expr(sp: &StreamPlan) -> Option<String> {
    let shifts: Vec<i64> = sp.ranges.iter().map(PacketRange::shift).collect();
    if shifts.iter().all(|&s| s == 0) {
        return None;
    }
    let mut out = String::new();
    if shifts[0] != 0 {
        out.push_str(&shifts[0].to_string());
    }
    for (r, pair) in sp.ranges.iter().skip(1).zip(shifts.windows(2)) {
        let step = pair[1] - pair[0];
        if step == 0 {
            continue;
        }
        if step > 0 && !out.is_empty() {
            out.push('+');
        }
        out.push_str(&format!("{step}*gte(PTS,{})", r.src_start));
    }
    let constant_only = !out.contains('*');
    if constant_only && !out.starts_with('-') {
        Some(out)
    } else {
        Some(format!("({out})"))
    }
}

/// The `noise=drop=...,setts=...` chain for one copied stream (commas escaped for `-bsf`). Empty
/// when the stream is copied unchanged.
pub fn bsf_chain(index: &MediaIndex, stream: &StreamPlan) -> String {
    let mut chain = String::new();
    if let Some(drop) = drop_expr(index, stream) {
        chain.push_str(&format!("noise=drop={}", esc(&drop)));
    }
    if let Some(shift) = shift_expr(stream) {
        if !chain.is_empty() {
            chain.push(',');
        }
        let shift = esc(&shift);
        chain.push_str(&format!("setts=pts=PTS-{shift}:dts=DTS-{shift}"));
    }
    chain
}

/// The plan's streams in output order: video, then audio, then subtitles, each in plan order.
pub(super) fn ordered_streams(plan: &ExportPlan) -> Vec<&StreamPlan> {
    let mut v: Vec<&StreamPlan> = plan.streams.iter().collect();
    v.sort_by_key(|s| match s.kind {
        StreamKind::Video => 0,
        StreamKind::Audio => 1,
        StreamKind::Subtitle => 2,
        _ => 3,
    });
    v
}

/// The input options shared by every mode: the source, then the chapter file when there is one,
/// then the clip files of the sound's mix (`clips`, from input 1 or 2 on), then `more` (inputs
/// with their own options: the videos placed over the picture).
fn inputs(
    args: &mut Vec<OsString>,
    source: &Path,
    seek_to: Option<f64>,
    chapters: Option<&Path>,
    clips: &[PathBuf],
    more: &[OsString],
) {
    push(args, &["-copyts"]);
    if let Some(ss) = seek_to {
        push(args, &["-ss", &format!("{ss:.3}")]);
    }
    args.push("-i".into());
    args.push(source.into());
    if let Some(ch) = chapters {
        push(args, &["-f", "ffmetadata", "-i"]);
        args.push(ch.into());
    }
    for c in clips {
        args.push("-i".into());
        args.push(c.into());
    }
    args.extend(more.iter().cloned());
    if chapters.is_some() {
        push(args, &["-map_chapters", "1"]);
    } else {
        push(args, &["-map_chapters", "-1"]);
    }
    push(args, &["-map_metadata", "0"]);
}

/// The sound's mix as a `-filter_complex` graph with its output labelled `[aout]`, cut and
/// joined at the plan's kept ranges, and the clip files it reads (inputs from `first_clip` on).
pub(super) fn mix_filter(
    plan: &ExportPlan,
    source_input: usize,
    first_clip: usize,
) -> Option<(String, Vec<PathBuf>)> {
    let m = plan.audio_mix.as_ref()?;
    let g = mix::mix_graph(
        m,
        &MixInputs {
            source: source_input,
            first_clip,
        },
        "mix",
    );
    let graph = g.graph + &mix::cut_and_join(m, "mix", "aout");
    Some((mix::finish(graph), g.files))
}

/// Whether this ffmpeg can encode a mixed sound for `container`, and the encoder's name.
pub(super) fn mix_encoder(container: &Container, caps: &Caps) -> (bool, &'static str) {
    if container.muxer == "webm" {
        (caps.libopus, "libopus")
    } else {
        (caps.aac, "aac")
    }
}

/// The encoder options of a sound stream made again, as output stream `i`.
pub(super) fn audio_encoder(args: &mut Vec<OsString>, i: usize, container: &Container) {
    if container.muxer == "webm" {
        push(
            args,
            &[&format!("-c:{i}"), "libopus", &format!("-b:{i}"), "128k"],
        );
    } else {
        push(
            args,
            &[&format!("-c:{i}"), "aac", &format!("-b:{i}"), "192k"],
        );
    }
}

/// Maps the plan's copied streams of input `input` and the mixed sound (`[aout]`, first among
/// the sound streams), with `-c` and `-bsf` per output stream; `first` is the number of output
/// streams mapped before these. For plans with a mix.
pub(super) fn map_streams(
    args: &mut Vec<OsString>,
    plan: &ExportPlan,
    index: &MediaIndex,
    input: usize,
    first: usize,
    container: &Container,
) {
    let mut i = first;
    let mut mixed = false;
    for sp in ordered_streams(plan) {
        if !mixed && sp.kind != StreamKind::Video {
            push(args, &["-map", "[aout]"]);
            audio_encoder(args, i, container);
            mixed = true;
            i += 1;
        }
        push(args, &["-map", &format!("{input}:{}", sp.stream)]);
        push(args, &[&format!("-c:{i}"), "copy"]);
        if !plan.identity {
            let chain = bsf_chain(index, sp);
            if !chain.is_empty() {
                push(args, &[&format!("-bsf:{i}"), &chain]);
            }
        }
        i += 1;
    }
    if !mixed {
        push(args, &["-map", "[aout]"]);
        audio_encoder(args, i, container);
    }
}

/// The container tags that say where a video was recorded.
const LOCATION_TAGS: &[&str] = &[
    "location",
    "location-eng",
    "com.apple.quicktime.location.ISO6709",
    "com.apple.quicktime.location.accuracy.horizontal",
    "com.apple.quicktime.location.name",
    "com.apple.quicktime.location.body",
    "com.apple.quicktime.location.note",
    "com.apple.quicktime.location.role",
    "com.apple.quicktime.location.date",
];

/// Puts the output options of `options` in an argument list that ends with the output file
/// (`-metadata key=` with nothing after `=` leaves the tag out).
pub(super) fn output_options(args: &mut Vec<OsString>, options: &crate::backend::ExportOptions) {
    if !options.strip_location {
        return;
    }
    let at = args.len().saturating_sub(1);
    let mut more: Vec<OsString> = Vec::new();
    for tag in LOCATION_TAGS {
        more.push("-metadata".into());
        more.push(format!("{tag}=").into());
    }
    args.splice(at..at, more);
}

/// Container options and the output file.
pub(super) fn finish(args: &mut Vec<OsString>, container: &Container, out: &Path) {
    if container.mp4_like {
        push(args, &["-movflags", "+faststart+use_metadata_tags"]);
    }
    if container.m2ts {
        push(args, &["-mpegts_m2ts_mode", "1"]);
    }
    push(args, &["-f", container.muxer, "-y"]);
    args.push(out.into());
}

/// The full argument list (without the program and the [`base_args`]) of a fast mode export of
/// `source` into `out`; `chapters` is an ffmetadata file with the plan's chapters, if any.
pub fn fast_args(
    plan: &ExportPlan,
    index: &MediaIndex,
    source: &Path,
    out: &Path,
    container: &Container,
    chapters: Option<&Path>,
) -> Vec<OsString> {
    let mut args = Vec::new();
    let first_clip = 1 + usize::from(chapters.is_some());
    let mixed = mix_filter(plan, 0, first_clip);
    let clips = mixed.as_ref().map_or(&[][..], |m| m.1.as_slice());
    inputs(&mut args, source, plan.seek_to, chapters, clips, &[]);
    match &mixed {
        Some((graph, _)) => {
            push(&mut args, &["-filter_complex", graph]);
            map_streams(&mut args, plan, index, 0, 0, container);
        }
        None => {
            let streams = ordered_streams(plan);
            for sp in &streams {
                push(&mut args, &["-map", &format!("0:{}", sp.stream)]);
            }
            push(&mut args, &["-c", "copy"]);
            if !plan.identity {
                for (i, sp) in streams.iter().enumerate() {
                    let chain = bsf_chain(index, sp);
                    if !chain.is_empty() {
                        push(&mut args, &[&format!("-bsf:{i}"), &chain]);
                    }
                }
            }
        }
    }
    finish(&mut args, container, out);
    args
}

/// What the exact mode encodes video with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VideoEncoder {
    X264,
    X265,
    Vp9,
    /// Apple's encoder, when libx264 is missing (at a bit rate above the source's).
    VideoToolbox,
}

fn is_10bit(info: &StreamInfo) -> bool {
    info.pix_fmt.as_deref().is_some_and(|p| p.contains("10le"))
}

/// The container of an exact export: the source's, except that WebM needs both VP9 and Opus
/// encoders and is MKV otherwise.
pub(super) fn exact_container(source: &Path, index: &MediaIndex, caps: &Caps) -> Container {
    let c = naming::container_for(source, &index.format_name);
    if c.muxer == "webm" && !(caps.libvpx_vp9 && caps.libopus) {
        return naming::container_for(&source.with_extension("mkv"), "matroska");
    }
    c
}

/// The video encoder for an exact export, or why there is none.
pub(super) fn exact_video_encoder(
    info: &StreamInfo,
    container: &Container,
    caps: &Caps,
) -> Result<VideoEncoder, String> {
    if container.muxer == "webm" {
        return if caps.libvpx_vp9 {
            Ok(VideoEncoder::Vp9)
        } else {
            Err("this ffmpeg has no libvpx-vp9 encoder".into())
        };
    }
    if info.codec == "hevc" && is_10bit(info) {
        return if caps.libx265 {
            Ok(VideoEncoder::X265)
        } else {
            Err("this ffmpeg has no libx265 encoder for 10 bit HEVC".into())
        };
    }
    if caps.libx264 {
        Ok(VideoEncoder::X264)
    } else if caps.h264_videotoolbox && !is_10bit(info) {
        Ok(VideoEncoder::VideoToolbox)
    } else {
        Err("this ffmpeg has no libx264 or h264_videotoolbox encoder".into())
    }
}

/// The bit rate for an encoder that cannot aim at a quality: half again the source's video
/// rate, at least 2 Mbit/s.
fn target_bit_rate(index: &MediaIndex, video: usize) -> u64 {
    let bytes: u64 = index.packets[video].iter().map(|p| u64::from(p.size)).sum();
    let rate = bytes as f64 * 8.0 / index.duration_secs.max(0.1);
    (rate * 1.5).max(2e6) as u64
}

fn known(tag: &Option<String>) -> Option<&str> {
    tag.as_deref()
        .filter(|t| !t.is_empty() && *t != "unknown" && *t != "unspecified")
}

/// Colour tags of the source, as encoder options.
pub(super) fn color_args(args: &mut Vec<OsString>, info: &StreamInfo) {
    for (flag, value) in [
        ("-color_primaries", &info.color_primaries),
        ("-color_trc", &info.color_transfer),
        ("-colorspace", &info.color_space),
        ("-color_range", &info.color_range),
    ] {
        if let Some(v) = known(value) {
            push(args, &[flag, v]);
        }
    }
}

fn pix_fmt(info: &StreamInfo) -> &'static str {
    match info.pix_fmt.as_deref() {
        Some("yuv420p10le") => "yuv420p10le",
        _ => "yuv420p",
    }
}

/// The videos placed over the picture in an exact export: inputs of their own (options and all),
/// drawn over the source's frames up to the end of the video (`body`) and again over the tail
/// (`tail`) when they reach into it.
struct ExactOverlays<'a> {
    args: Vec<OsString>,
    body: Vec<crate::overlay::Source<'a>>,
    tail: Vec<crate::overlay::Source<'a>>,
}

/// The tail of a plan: where it starts on the timeline and in the output, and how long it is.
fn tail_of(plan: &ExportPlan) -> Option<(f64, f64, f64)> {
    plan.video_pieces.iter().find_map(|p| match p {
        VideoPiece::Tail {
            start,
            out_start,
            secs,
            ..
        } => Some((*start, *out_start, *secs)),
        _ => None,
    })
}

/// The end of the source's picture, media seconds.
fn video_end(index: &MediaIndex, video: usize) -> f64 {
    index
        .presentation_end(video)
        .map_or(index.duration_secs, |e| index.media_secs(video, e))
}

/// The overlays' inputs, from input `first` on. With `-copyts` an input's frames keep their own
/// times: the overlay's source time plus its start.
fn exact_overlays<'a>(
    plan: &'a ExportPlan,
    index: &MediaIndex,
    video: usize,
    first: usize,
) -> ExactOverlays<'a> {
    let end = video_end(index, video);
    let tail = tail_of(plan);
    let mut out = ExactOverlays {
        args: Vec::new(),
        body: Vec::new(),
        tail: Vec::new(),
    };
    let mut n = first;
    for o in crate::overlay::drawing_order(&plan.overlays) {
        let mut add = |from: f64, list: &mut Vec<crate::overlay::Source<'a>>| {
            let seek = (o.source_in + (from - o.at).max(0.0) - 0.5).max(0.0);
            push(
                &mut out.args,
                &[
                    "-noautorotate",
                    "-noaccurate_seek",
                    "-ss",
                    &format!("{seek:.6}"),
                    "-i",
                ],
            );
            out.args.push(o.file.clone().into());
            list.push(crate::overlay::Source {
                clip: o,
                input: format!("[{n}:v:0]"),
                shift: -o.media.start,
            });
            n += 1;
        };
        if o.at < end {
            add(o.at, &mut out.body);
        }
        if let Some((start, _, secs)) = tail
            && o.at < start + secs
            && o.end() > start
        {
            add(start, &mut out.tail);
        }
    }
    out
}

/// The `-filter_complex` graph that keeps the plan's ranges: every range of the video and of each
/// selected audio stream is cut with `trim` and joined by `concat`. Outputs `[v]`, `[a0]`, ...
fn exact_graph(
    plan: &ExportPlan,
    index: &MediaIndex,
    video: usize,
    first_clip: usize,
    overlays: &ExactOverlays<'_>,
) -> Result<String, String> {
    let n = plan.kept.len();
    let audio = exact_audio(plan);
    let offset = index.start_secs;
    let mut g = String::new();
    // The mixed sound is cut by its own sample exact chain into `[a<k>t<i>]`.
    if let Some(m) = &plan.audio_mix {
        let mg = mix::mix_graph(
            m,
            &MixInputs {
                source: 0,
                first_clip,
            },
            "mix",
        );
        g.push_str(&mg.graph);
        let k = audio.iter().position(Option::is_none).unwrap_or(0);
        let (cut, _) = mix::cut_graph(m, "mix", &format!("a{k}t"));
        g.push_str(&cut);
    }
    // Masks are drawn on the whole video first. ffmpeg has turned the frames upright, and with
    // `-copyts` their time is the source's own: media seconds plus the start.
    let masked = crate::mask::try_labelled_chain(
        &plan.masks,
        &crate::mask::Picture::displayed(&index.streams[video]),
        -offset,
        None,
        &format!("[0:{video}]"),
        "[vmask]",
    )
    .map_err(|e| e.to_string())?;
    let video_input = match masked {
        Some(chain) => {
            g.push_str(&chain);
            g.push(';');
            "vmask".to_string()
        }
        None => format!("0:{video}"),
    };
    // Then the overlays, over the source's own frames up to the end of the video.
    let video_input = match crate::overlay::labelled_chain(
        &overlays.body,
        &crate::mask::Picture::displayed(&index.streams[video]),
        -offset,
        Some((-1e9, video_end(index, video))),
        &format!("[{video_input}]"),
        "[vover]",
        "oa",
    ) {
        Some(chain) => {
            g.push_str(&chain);
            g.push(';');
            "vover".to_string()
        }
        None => video_input,
    };
    let sources: Vec<(String, &str, &str, &str, String)> =
        std::iter::once((video_input, "split", "trim", "setpts", "v".to_string()))
            .chain(audio.iter().enumerate().filter_map(|(k, s)| {
                s.map(|s| {
                    (
                        format!("0:{s}"),
                        "asplit",
                        "atrim",
                        "asetpts",
                        format!("a{k}"),
                    )
                })
            }))
            .collect();
    for (input, split, trim, setpts, name) in &sources {
        let src = if n > 1 {
            g.push_str(&format!("[{input}]{split}={n}"));
            for i in 0..n {
                g.push_str(&format!("[{name}s{i}]"));
            }
            g.push(';');
            None
        } else {
            Some(input)
        };
        for (i, k) in plan.kept.iter().enumerate() {
            let from = match src {
                Some(input) => format!("[{input}]"),
                None => format!("[{name}s{i}]"),
            };
            g.push_str(&format!(
                "{from}{trim}=start={:.6}:end={:.6},{setpts}=PTS-STARTPTS[{name}t{i}];",
                k.effective.0 + offset,
                k.effective.1 + offset,
            ));
        }
    }
    for i in 0..n {
        g.push_str(&format!("[vt{i}]"));
        for k in 0..audio.len() {
            g.push_str(&format!("[a{k}t{i}]"));
        }
    }
    // A tail: the joined picture is padded, the mixed sound gets its last cut (`a<k>t<n>`).
    let tail = plan.video_pieces.iter().find_map(|p| match p {
        VideoPiece::Tail { frames, black, .. } => Some((*frames, *black)),
        _ => None,
    });
    let mixed = audio.iter().position(Option::is_none);
    let tailed = |k: usize| tail.is_some() && plan.audio_mix.is_some() && mixed == Some(k);
    let vname = if tail.is_some() { "vbody" } else { "v" };
    g.push_str(&format!("concat=n={n}:v=1:a={}[{vname}]", audio.len()));
    for k in 0..audio.len() {
        if tailed(k) {
            g.push_str(&format!("[a{k}body]"));
        } else {
            g.push_str(&format!("[a{k}]"));
        }
    }
    if let Some((frames, black)) = tail {
        let pad = if black {
            "stop_mode=add:color=black"
        } else {
            "stop_mode=clone"
        };
        // The overlays over the tail: its first frame is `start` on the timeline.
        let over = tail_of(plan).and_then(|(start, out_start, secs)| {
            crate::overlay::labelled_chain(
                &overlays.tail,
                &crate::mask::Picture::displayed(&index.streams[video]),
                start - out_start,
                Some((start, start + secs)),
                "[vpad]",
                "[v]",
                "ob",
            )
        });
        match over {
            Some(chain) => g.push_str(&format!(";[vbody]tpad={pad}:stop={frames}[vpad];{chain}")),
            None => g.push_str(&format!(";[vbody]tpad={pad}:stop={frames}[v]")),
        }
        for k in (0..audio.len()).filter(|&k| tailed(k)) {
            g.push_str(&format!(";[a{k}body][a{k}t{n}]concat=n=2:v=0:a=1[a{k}]"));
        }
    }
    Ok(g)
}

/// The sound streams of an exact export in output order: the source's container indexes, the
/// mixed one as `None` in its place (or first, when the source has no sound).
fn exact_audio(plan: &ExportPlan) -> Vec<Option<usize>> {
    let mix = plan.audio_mix.as_ref();
    let mut audio: Vec<Option<usize>> = plan
        .audio_streams
        .iter()
        .map(|&s| (mix.and_then(|m| m.stream) != Some(s) || mix.is_none()).then_some(s))
        .collect();
    if mix.is_some_and(|m| m.stream.is_none()) {
        audio.insert(0, None);
    }
    audio
}

/// The full argument list of an exact export: one run that decodes, trims, joins and encodes.
/// Subtitles of the plan are copied with their bitstream filters.
pub(super) fn exact_args(
    plan: &ExportPlan,
    index: &MediaIndex,
    caps: &Caps,
    source: &Path,
    out: &Path,
    container: &Container,
    chapters: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    let video = index.main_video().ok_or("the file has no video")?;
    let info = &index.streams[video];
    let encoder = exact_video_encoder(info, container, caps)?;
    let webm = container.muxer == "webm";
    let audio_count = exact_audio(plan).len();
    if audio_count > 0 {
        let ok = if webm { caps.libopus } else { caps.aac };
        if !ok {
            return Err(format!(
                "this ffmpeg has no {} encoder",
                if webm { "libopus" } else { "aac" }
            ));
        }
    }
    let mut args = Vec::new();
    let first_clip = 1 + usize::from(chapters.is_some());
    let clips = mix_filter(plan, 0, first_clip).map_or_else(Vec::new, |m| m.1);
    let overlays = exact_overlays(plan, index, video, first_clip + clips.len());
    inputs(&mut args, source, None, chapters, &clips, &overlays.args);
    push(
        &mut args,
        &[
            "-filter_complex",
            &exact_graph(plan, index, video, first_clip, &overlays)?,
        ],
    );
    push(&mut args, &["-map", "[v]"]);
    for k in 0..audio_count {
        push(&mut args, &["-map", &format!("[a{k}]")]);
    }
    let subs: Vec<&StreamPlan> = ordered_streams(plan)
        .into_iter()
        .filter(|s| s.kind == StreamKind::Subtitle)
        .collect();
    for sp in &subs {
        push(&mut args, &["-map", &format!("0:{}", sp.stream)]);
    }
    match encoder {
        VideoEncoder::X264 => push(
            &mut args,
            &["-c:v", "libx264", "-preset", "medium", "-crf", "18"],
        ),
        VideoEncoder::X265 => {
            push(
                &mut args,
                &["-c:v", "libx265", "-preset", "medium", "-crf", "20"],
            );
            if container.mp4_like {
                push(&mut args, &["-tag:v", "hvc1"]);
            }
        }
        VideoEncoder::Vp9 => push(
            &mut args,
            &["-c:v", "libvpx-vp9", "-crf", "30", "-b:v", "0"],
        ),
        VideoEncoder::VideoToolbox => push(
            &mut args,
            &[
                "-c:v",
                "h264_videotoolbox",
                "-b:v",
                &target_bit_rate(index, video).to_string(),
                "-profile:v",
                "high",
            ],
        ),
    }
    push(&mut args, &["-pix_fmt", pix_fmt(info)]);
    color_args(&mut args, info);
    if audio_count > 0 {
        if webm {
            push(&mut args, &["-c:a", "libopus", "-b:a", "128k"]);
        } else {
            push(&mut args, &["-c:a", "aac", "-b:a", "192k"]);
        }
    }
    if !subs.is_empty() {
        push(&mut args, &["-c:s", "copy"]);
    }
    let first_sub = 1 + audio_count;
    for (i, sp) in subs.iter().enumerate() {
        let chain = bsf_chain(index, sp);
        if !chain.is_empty() {
            push(&mut args, &[&format!("-bsf:{}", first_sub + i), &chain]);
        }
    }
    finish(&mut args, container, out);
    Ok(args)
}

#[cfg(test)]
mod tests;
