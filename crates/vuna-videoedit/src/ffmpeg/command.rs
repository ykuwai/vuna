//! ffmpeg command lines built from a plan. Pure functions, unit tested.

use super::locate::Caps;
use crate::index::{MediaIndex, NO_TS, StreamInfo, StreamKind};
use crate::naming::{self, Container};
use crate::plan::{ExportPlan, PacketRange, Selector, StreamPlan};
use std::ffi::OsString;
use std::path::Path;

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

/// The input options shared by every mode: the source, then the chapter file when there is one.
/// Returns the `-map_chapters` value.
fn inputs(args: &mut Vec<OsString>, source: &Path, seek_to: Option<f64>, chapters: Option<&Path>) {
    push(args, &["-copyts"]);
    if let Some(ss) = seek_to {
        push(args, &["-ss", &format!("{ss:.3}")]);
    }
    args.push("-i".into());
    args.push(source.into());
    if let Some(ch) = chapters {
        push(args, &["-f", "ffmetadata", "-i"]);
        args.push(ch.into());
        push(args, &["-map_chapters", "1"]);
    } else {
        push(args, &["-map_chapters", "-1"]);
    }
    push(args, &["-map_metadata", "0"]);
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
    inputs(&mut args, source, plan.seek_to, chapters);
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
    finish(&mut args, container, out);
    args
}

/// What the exact mode encodes video with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VideoEncoder {
    X264,
    X265,
    Vp9,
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
    } else {
        Err("this ffmpeg has no libx264 encoder".into())
    }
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

/// The `-filter_complex` graph that keeps the plan's ranges: every range of the video and of each
/// selected audio stream is cut with `trim` and joined by `concat`. Outputs `[v]`, `[a0]`, ...
fn exact_graph(plan: &ExportPlan, index: &MediaIndex, video: usize) -> String {
    let n = plan.kept.len();
    let audio = &plan.audio_streams;
    let offset = index.start_secs;
    let mut g = String::new();
    let sources: Vec<(String, &str, &str, &str, String)> = std::iter::once((
        format!("0:{video}"),
        "split",
        "trim",
        "setpts",
        "v".to_string(),
    ))
    .chain(audio.iter().enumerate().map(|(k, &s)| {
        (
            format!("0:{s}"),
            "asplit",
            "atrim",
            "asetpts",
            format!("a{k}"),
        )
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
    g.push_str(&format!("concat=n={n}:v=1:a={}[v]", audio.len()));
    for k in 0..audio.len() {
        g.push_str(&format!("[a{k}]"));
    }
    g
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
    if !plan.audio_streams.is_empty() {
        let ok = if webm { caps.libopus } else { caps.aac };
        if !ok {
            return Err(format!(
                "this ffmpeg has no {} encoder",
                if webm { "libopus" } else { "aac" }
            ));
        }
    }
    let mut args = Vec::new();
    inputs(&mut args, source, None, chapters);
    push(
        &mut args,
        &["-filter_complex", &exact_graph(plan, index, video)],
    );
    push(&mut args, &["-map", "[v]"]);
    for k in 0..plan.audio_streams.len() {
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
    }
    push(&mut args, &["-pix_fmt", pix_fmt(info)]);
    color_args(&mut args, info);
    if !plan.audio_streams.is_empty() {
        if webm {
            push(&mut args, &["-c:a", "libopus", "-b:a", "128k"]);
        } else {
            push(&mut args, &["-c:a", "aac", "-b:a", "192k"]);
        }
    }
    if !subs.is_empty() {
        push(&mut args, &["-c:s", "copy"]);
    }
    let first_sub = 1 + plan.audio_streams.len();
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
mod tests {
    use super::*;
    use crate::index::Packet;
    use crate::plan::{KeptPlan, Precision};
    use crate::time::TimeBase;

    fn pk(pts: i64, pos: i64) -> Packet {
        Packet {
            pts,
            dts: pts,
            duration: 0,
            pos,
            size: 1,
            key: false,
        }
    }

    fn range(
        first: usize,
        end: usize,
        src_start: i64,
        out_start: i64,
        src_end: i64,
    ) -> PacketRange {
        PacketRange {
            first,
            end,
            pts_floor: None,
            src_start,
            out_start,
            src_end,
        }
    }

    fn stream(
        i: usize,
        kind: StreamKind,
        tb: TimeBase,
        packets: usize,
    ) -> (StreamInfo, Vec<Packet>) {
        let info = StreamInfo {
            index: i,
            kind: Some(kind),
            time_base: Some(tb),
            ..StreamInfo::default()
        };
        let pk: Vec<Packet> = (0..packets as i64)
            .map(|k| pk(k * 10, 1000 + k * 100))
            .collect();
        (info, pk)
    }

    fn index_of(streams: Vec<(StreamInfo, Vec<Packet>)>) -> MediaIndex {
        let mut idx = MediaIndex::default();
        for (s, p) in streams {
            idx.streams.push(s);
            idx.packets.push(p);
        }
        idx
    }

    fn plan_of(streams: Vec<StreamPlan>) -> ExportPlan {
        ExportPlan {
            precision: Precision::Fast,
            kept: vec![KeptPlan {
                requested: (0.0, 1.0),
                effective: (0.0, 1.0),
                out_start: 0.0,
            }],
            streams,
            video_pieces: vec![],
            audio_streams: vec![],
            chapters: vec![],
            duration: 1.0,
            estimated_bytes: 0,
            seek_to: None,
            warnings: vec![],
            identity: false,
        }
    }

    fn sp(
        stream: usize,
        kind: StreamKind,
        selector: Selector,
        ranges: Vec<PacketRange>,
    ) -> StreamPlan {
        StreamPlan {
            stream,
            kind,
            selector,
            ranges,
        }
    }

    fn mp4() -> Container {
        naming::container_for(Path::new("a.mp4"), "")
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn position_ranges_with_floor_and_shift() {
        let idx = index_of(vec![stream(
            0,
            StreamKind::Video,
            TimeBase { num: 1, den: 90000 },
            20,
        )]);
        let mut r2 = range(10, 20, 500, 300, 900);
        r2.pts_floor = Some(500);
        let s = sp(
            0,
            StreamKind::Video,
            Selector::Pos,
            vec![range(0, 5, 0, 0, 300), r2],
        );
        // First range: pos 1000..1500. Second: from packet 10 (pos 2000) to the end (no `lt`).
        // Shift is 0 for range one and 200 for range two.
        assert_eq!(
            bsf_chain(&idx, &s),
            "noise=drop=not(gte(pos\\,1000)*lt(pos\\,1500)+gte(pos\\,2000)*gte(pts\\,500)),\
             setts=pts=PTS-(200*gte(PTS\\,500)):dts=DTS-(200*gte(PTS\\,500))"
        );
    }

    #[test]
    fn a_floor_nothing_is_below_is_left_out() {
        let idx = index_of(vec![stream(
            0,
            StreamKind::Video,
            TimeBase { num: 1, den: 90000 },
            20,
        )]);
        // Packets 10.. have pts 100.. : a floor at 100 drops nothing, one at 150 drops some.
        let mut r = range(10, 20, 100, 0, 300);
        r.pts_floor = Some(100);
        let s = sp(0, StreamKind::Video, Selector::Pos, vec![r]);
        assert_eq!(
            bsf_chain(&idx, &s),
            "noise=drop=not(gte(pos\\,2000)),setts=pts=PTS-100:dts=DTS-100"
        );
        r.pts_floor = Some(150);
        let s = sp(0, StreamKind::Video, Selector::Pos, vec![r]);
        assert!(bsf_chain(&idx, &s).contains("*gte(pts\\,150)"));
    }

    #[test]
    fn ordinal_and_pts_selection() {
        let idx = index_of(vec![
            stream(0, StreamKind::Audio, TimeBase { num: 1, den: 48000 }, 20),
            stream(1, StreamKind::Subtitle, TimeBase::MILLIS, 3),
        ]);
        let a = sp(
            0,
            StreamKind::Audio,
            Selector::Ordinal,
            vec![range(0, 4, 0, 0, 40), range(8, 20, 80, 40, 200)],
        );
        assert_eq!(
            bsf_chain(&idx, &a),
            "noise=drop=not(lt(n\\,4)+gte(n\\,8)),\
             setts=pts=PTS-(40*gte(PTS\\,80)):dts=DTS-(40*gte(PTS\\,80))"
        );
        let s = sp(
            1,
            StreamKind::Subtitle,
            Selector::Pts,
            vec![range(0, 0, 1000, 0, 2000), range(0, 0, 5000, 1000, 6000)],
        );
        assert_eq!(
            bsf_chain(&idx, &s),
            "noise=drop=not(gte(pts\\,1000)*lt(pts\\,2000)+gte(pts\\,5000)*lt(pts\\,6000)),\
             setts=pts=PTS-(1000+3000*gte(PTS\\,5000)):dts=DTS-(1000+3000*gte(PTS\\,5000))"
        );
    }

    #[test]
    fn negative_steps_and_constants() {
        let idx = index_of(vec![stream(0, StreamKind::Video, TimeBase::MILLIS, 20)]);
        // Trimmed start only: a constant shift, and an end bound.
        let s = sp(
            0,
            StreamKind::Video,
            Selector::Pos,
            vec![range(5, 20, 50, 0, 200)],
        );
        assert_eq!(
            bsf_chain(&idx, &s),
            "noise=drop=not(gte(pos\\,1500)),setts=pts=PTS-50:dts=DTS-50"
        );
        // A negative first shift is parenthesised, a negative step has its own sign.
        let s = sp(
            0,
            StreamKind::Video,
            Selector::Pos,
            vec![range(0, 2, -30, 0, 10), range(4, 20, 100, 160, 200)],
        );
        assert_eq!(
            bsf_chain(&idx, &s),
            "noise=drop=not(gte(pos\\,1000)*lt(pos\\,1200)+gte(pos\\,1400)),\
             setts=pts=PTS-(-30-30*gte(PTS\\,100)):dts=DTS-(-30-30*gte(PTS\\,100))"
        );
    }

    #[test]
    fn identity_has_no_bsf() {
        let idx = index_of(vec![
            stream(0, StreamKind::Video, TimeBase::MILLIS, 20),
            stream(1, StreamKind::Audio, TimeBase::MILLIS, 20),
        ]);
        let mut plan = plan_of(vec![
            sp(
                0,
                StreamKind::Video,
                Selector::Pos,
                vec![range(0, 20, 0, 0, 200)],
            ),
            sp(
                1,
                StreamKind::Audio,
                Selector::Ordinal,
                vec![range(0, 20, 0, 0, 200)],
            ),
        ]);
        plan.identity = true;
        let args = strings(&fast_args(
            &plan,
            &idx,
            Path::new("in.mp4"),
            Path::new("out.tmp"),
            &mp4(),
            None,
        ));
        assert!(!args.iter().any(|a| a.starts_with("-bsf")), "{args:?}");
        // Without the flag the chains are empty anyway: every packet, no shift.
        plan.identity = false;
        assert_eq!(bsf_chain(&idx, &plan.streams[0]), "");
        assert_eq!(bsf_chain(&idx, &plan.streams[1]), "");
    }

    #[test]
    fn fast_command_line() {
        let idx = index_of(vec![
            stream(0, StreamKind::Video, TimeBase::MILLIS, 20),
            stream(1, StreamKind::Audio, TimeBase::MILLIS, 20),
            stream(2, StreamKind::Audio, TimeBase::MILLIS, 20),
            stream(3, StreamKind::Subtitle, TimeBase::MILLIS, 3),
        ]);
        // Plan order is deliberately not the output order.
        let mut plan = plan_of(vec![
            sp(
                3,
                StreamKind::Subtitle,
                Selector::Pts,
                vec![range(0, 0, 0, 0, 100)],
            ),
            sp(
                2,
                StreamKind::Audio,
                Selector::Ordinal,
                vec![range(2, 9, 20, 0, 90)],
            ),
            sp(
                0,
                StreamKind::Video,
                Selector::Pos,
                vec![range(5, 20, 50, 0, 200)],
            ),
        ]);
        plan.seek_to = Some(1.5);
        let args = strings(&fast_args(
            &plan,
            &idx,
            Path::new("/in/a.mp4"),
            Path::new("/out/.a.tmp"),
            &mp4(),
            Some(Path::new("/tmp/ch.txt")),
        ));
        let line = args.join(" ");
        assert_eq!(
            line,
            "-copyts -ss 1.500 -i /in/a.mp4 -f ffmetadata -i /tmp/ch.txt -map_chapters 1 \
             -map_metadata 0 -map 0:0 -map 0:2 -map 0:3 -c copy \
             -bsf:0 noise=drop=not(gte(pos\\,1500)),setts=pts=PTS-50:dts=DTS-50 \
             -bsf:1 noise=drop=not(gte(n\\,2)*lt(n\\,9)),setts=pts=PTS-20:dts=DTS-20 \
             -bsf:2 noise=drop=not(gte(pts\\,0)*lt(pts\\,100)) \
             -movflags +faststart+use_metadata_tags -f mp4 -y /out/.a.tmp"
        );
        // No chapters: the source's are not copied, and m2ts mode is set for .mts.
        let mts = naming::container_for(Path::new("a.MTS"), "");
        let args = strings(&fast_args(
            &plan,
            &idx,
            Path::new("a.MTS"),
            Path::new("o"),
            &mts,
            None,
        ));
        let line = args.join(" ");
        assert!(line.contains("-map_chapters -1 -map_metadata 0"), "{line}");
        assert!(
            line.ends_with("-mpegts_m2ts_mode 1 -f mpegts -y o"),
            "{line}"
        );
        assert!(!line.contains("movflags"));
    }

    #[test]
    fn worst_case_command_line_fits_windows() {
        // 40 ranges of one video, four audio and two subtitle streams, ten digit numbers.
        let big = 9_876_543_210_i64;
        let n = 40usize;
        let mut streams = vec![(
            StreamInfo {
                index: 0,
                kind: Some(StreamKind::Video),
                time_base: Some(TimeBase::MILLIS),
                ..StreamInfo::default()
            },
            (0..400).map(|k| pk(big + k, big + k)).collect::<Vec<_>>(),
        )];
        for i in 1..7 {
            let kind = if i < 5 {
                StreamKind::Audio
            } else {
                StreamKind::Subtitle
            };
            streams.push((
                StreamInfo {
                    index: i,
                    kind: Some(kind),
                    time_base: Some(TimeBase::MILLIS),
                    ..StreamInfo::default()
                },
                (0..400).map(|k| pk(big + k, big + k)).collect(),
            ));
        }
        let idx = index_of(streams);
        // Ten digit positions and times everywhere, and a shift that jumps by about ten digits
        // at every join. Only the video has a pts floor.
        let ranges = |floor: bool| -> Vec<PacketRange> {
            (0..n)
                .map(|k| {
                    let src_start = 9_900_000_000 + k as i64 * 1_000;
                    let shift = if k % 2 == 0 {
                        9_000_000_000
                    } else {
                        1_000_000_000
                    };
                    PacketRange {
                        first: k * 10,
                        end: k * 10 + 5,
                        pts_floor: floor.then_some(src_start),
                        src_start,
                        out_start: src_start - shift,
                        src_end: src_start + 500,
                    }
                })
                .collect()
        };
        let mut sps = vec![sp(0, StreamKind::Video, Selector::Pos, ranges(true))];
        for i in 1..5 {
            sps.push(sp(i, StreamKind::Audio, Selector::Pos, ranges(false)));
        }
        for i in 5..7 {
            sps.push(sp(i, StreamKind::Subtitle, Selector::Pts, ranges(false)));
        }
        let plan = plan_of(sps);
        let out = std::path::PathBuf::from(
            "/media/some/long/folder/name/".to_string() + &"x".repeat(150) + ".mp4",
        );
        let args = fast_args(&plan, &idx, &out, &out, &mp4(), Some(&out));
        let total: usize = args.iter().map(|a| a.len() + 1).sum::<usize>() + 260;
        eprintln!("worst case command line: {total} characters");
        assert!(total < 32_000, "command line is {total} characters");
    }

    #[test]
    fn missing_packets_do_not_panic() {
        let idx = index_of(vec![stream(0, StreamKind::Video, TimeBase::MILLIS, 2)]);
        let s = sp(
            0,
            StreamKind::Video,
            Selector::Pos,
            vec![range(5, 9, 0, 0, 1)],
        );
        assert!(bsf_chain(&idx, &s).starts_with("noise=drop=not(gte(pos\\,0))"));
        let none = MediaIndex::default();
        let _ = bsf_chain(&none, &s);
        assert_eq!(NO_TS, i64::MIN);
    }

    fn exact_fixture() -> (MediaIndex, ExportPlan) {
        let mut v = stream(0, StreamKind::Video, TimeBase::MILLIS, 10);
        v.0.codec = "h264".into();
        v.0.pix_fmt = Some("yuv422p".into());
        v.0.color_primaries = Some("bt709".into());
        v.0.color_range = Some("unknown".into());
        let a = stream(1, StreamKind::Audio, TimeBase::MILLIS, 10);
        let b = stream(2, StreamKind::Audio, TimeBase::MILLIS, 10);
        let s = stream(3, StreamKind::Subtitle, TimeBase::MILLIS, 3);
        let mut idx = index_of(vec![v, a, b, s]);
        idx.start_secs = 1.4;
        let mut plan = plan_of(vec![sp(
            3,
            StreamKind::Subtitle,
            Selector::Pts,
            vec![range(0, 0, 1400, 0, 3400), range(0, 0, 6400, 2000, 8400)],
        )]);
        plan.precision = Precision::Exact;
        plan.kept = vec![
            KeptPlan {
                requested: (0.0, 2.0),
                effective: (0.0, 2.0),
                out_start: 0.0,
            },
            KeptPlan {
                requested: (5.0, 7.0),
                effective: (5.0, 7.0),
                out_start: 2.0,
            },
        ];
        plan.audio_streams = vec![1, 2];
        (idx, plan)
    }

    fn caps() -> Caps {
        Caps {
            libx264: true,
            libx265: true,
            aac: true,
            libopus: true,
            libvpx_vp9: true,
        }
    }

    #[test]
    fn exact_command_line() {
        let (idx, plan) = exact_fixture();
        let args = strings(
            &exact_args(
                &plan,
                &idx,
                &caps(),
                Path::new("in.mkv"),
                Path::new("o"),
                &naming::container_for(Path::new("a.mkv"), ""),
                None,
            )
            .unwrap(),
        );
        let line = args.join(" ");
        let graph = args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1].clone();
        assert_eq!(
            graph,
            "[0:0]split=2[vs0][vs1];\
             [vs0]trim=start=1.400000:end=3.400000,setpts=PTS-STARTPTS[vt0];\
             [vs1]trim=start=6.400000:end=8.400000,setpts=PTS-STARTPTS[vt1];\
             [0:1]asplit=2[a0s0][a0s1];\
             [a0s0]atrim=start=1.400000:end=3.400000,asetpts=PTS-STARTPTS[a0t0];\
             [a0s1]atrim=start=6.400000:end=8.400000,asetpts=PTS-STARTPTS[a0t1];\
             [0:2]asplit=2[a1s0][a1s1];\
             [a1s0]atrim=start=1.400000:end=3.400000,asetpts=PTS-STARTPTS[a1t0];\
             [a1s1]atrim=start=6.400000:end=8.400000,asetpts=PTS-STARTPTS[a1t1];\
             [vt0][a0t0][a1t0][vt1][a0t1][a1t1]concat=n=2:v=1:a=2[v][a0][a1]"
        );
        assert!(
            line.starts_with("-copyts -i in.mkv -map_chapters -1 -map_metadata 0 -filter_complex")
        );
        assert!(
            line.contains(
                " -map [v] -map [a0] -map [a1] -map 0:3 -c:v libx264 -preset medium -crf 18 \
             -pix_fmt yuv420p -color_primaries bt709 -c:a aac -b:a 192k -c:s copy \
             -bsf:3 noise=drop=not(gte(pts\\,1400)*lt(pts\\,3400)+gte(pts\\,6400)*lt(pts\\,8400)),\
             setts=pts=PTS-(1400+3000*gte(PTS\\,6400)):dts=DTS-(1400+3000*gte(PTS\\,6400)) \
             -f matroska -y o"
            ),
            "{line}"
        );
    }

    #[test]
    fn exact_single_range_and_encoder_choice() {
        let (mut idx, mut plan) = exact_fixture();
        plan.kept.truncate(1);
        plan.audio_streams = vec![];
        plan.streams.clear();
        let mp4c = mp4();
        let args = strings(
            &exact_args(
                &plan,
                &idx,
                &caps(),
                Path::new("a"),
                Path::new("o"),
                &mp4c,
                None,
            )
            .unwrap(),
        );
        let graph = args[args.iter().position(|a| a == "-filter_complex").unwrap() + 1].clone();
        assert_eq!(
            graph,
            "[0:0]trim=start=1.400000:end=3.400000,setpts=PTS-STARTPTS[vt0];[vt0]concat=n=1:v=1:a=0[v]"
        );
        assert!(!args.contains(&"-c:a".to_string()));
        // 10 bit HEVC goes to x265 with the hvc1 tag in MP4.
        idx.streams[0].codec = "hevc".into();
        idx.streams[0].pix_fmt = Some("yuv420p10le".into());
        let args = strings(
            &exact_args(
                &plan,
                &idx,
                &caps(),
                Path::new("a"),
                Path::new("o"),
                &mp4c,
                None,
            )
            .unwrap(),
        );
        let line = args.join(" ");
        assert!(
            line.contains("-c:v libx265 -preset medium -crf 20 -tag:v hvc1 -pix_fmt yuv420p10le"),
            "{line}"
        );
        let mut no265 = caps();
        no265.libx265 = false;
        assert!(
            exact_args(
                &plan,
                &idx,
                &no265,
                Path::new("a"),
                Path::new("o"),
                &mp4c,
                None
            )
            .is_err()
        );
        // WebM needs VP9 and Opus, else the container becomes MKV.
        let webm = exact_container(Path::new("x.webm"), &idx, &caps());
        assert_eq!(webm.muxer, "webm");
        let mut novpx = caps();
        novpx.libvpx_vp9 = false;
        let mkv = exact_container(Path::new("x.webm"), &idx, &novpx);
        assert_eq!((mkv.muxer, mkv.extension.as_str()), ("matroska", "mkv"));
    }
}
