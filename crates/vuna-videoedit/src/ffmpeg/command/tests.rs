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

fn range(first: usize, end: usize, src_start: i64, out_start: i64, src_end: i64) -> PacketRange {
    PacketRange {
        first,
        end,
        pts_floor: None,
        src_start,
        out_start,
        src_end,
    }
}

fn stream(i: usize, kind: StreamKind, tb: TimeBase, packets: usize) -> (StreamInfo, Vec<Packet>) {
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
            speed: 1.0,
            requested: (0.0, 1.0),
            effective: (0.0, 1.0),
            out_start: 0.0,
        }],
        streams,
        duration: 1.0,
        ..ExportPlan::default()
    }
}

fn sp(stream: usize, kind: StreamKind, selector: Selector, ranges: Vec<PacketRange>) -> StreamPlan {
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
    let at = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("{flag} in {args:?}"))
    };
    // Seeking before the input, timestamps kept; the chapters from their own input.
    assert_eq!(args[..3], ["-copyts", "-ss", "1.500"]);
    assert_eq!(args[at("-i") + 1], "/in/a.mp4");
    assert_eq!(args[at("-map_chapters") + 1], "1");
    // The outputs in the source's order (not the plan's), each copied with its own filter.
    let maps: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "-map")
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(maps, ["0:0", "0:2", "0:3"]);
    for k in 0..3 {
        assert_eq!(args[at(&format!("-c:{k}")) + 1], "copy");
    }
    assert_eq!(
        args[at("-bsf:0") + 1],
        "noise=drop=not(gte(pos\\,1500)),setts=pts=PTS-50:dts=DTS-50"
    );
    assert_eq!(
        args[at("-bsf:1") + 1],
        "noise=drop=not(gte(n\\,2)*lt(n\\,9)),setts=pts=PTS-20:dts=DTS-20"
    );
    assert_eq!(
        args[at("-bsf:2") + 1],
        "noise=drop=not(gte(pts\\,0)*lt(pts\\,100))"
    );
    assert!(args[at("-movflags") + 1].contains("+faststart"));
    assert_eq!(args[args.len() - 4..], ["-f", "mp4", "-y", "/out/.a.tmp"]);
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
            speed: 1.0,
            requested: (0.0, 2.0),
            effective: (0.0, 2.0),
            out_start: 0.0,
        },
        KeptPlan {
            speed: 1.0,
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
        h264_videotoolbox: false,
        version: Some((9, 0)),
        mix_filters: true,
        scale_transfer: true,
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
            &Default::default(),
        )
        .unwrap(),
    );
    let at = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .unwrap_or_else(|| panic!("{flag} in {args:?}"))
    };
    let graph = &args[at("-filter_complex") + 1];
    // Each kept range trimmed from the picture and both sounds, then joined in order.
    for part in [
        "[0:0]split=2",
        "trim=start=1.400000:end=3.400000,setpts=PTS-STARTPTS[vt0]",
        "trim=start=6.400000:end=8.400000,setpts=PTS-STARTPTS[vt1]",
        "[0:1]asplit=2",
        "[0:2]asplit=2",
        "atrim=start=6.400000:end=8.400000,asetpts=PTS-STARTPTS[a1t1]",
    ] {
        assert!(graph.contains(part), "{part} in {graph}");
    }
    assert!(
        graph.ends_with("[vt0][a0t0][a1t0][vt1][a0t1][a1t1]concat=n=2:v=1:a=2[v][a0][a1]"),
        "{graph}"
    );
    assert_eq!(args[..3], ["-copyts", "-i", "in.mkv"]);
    assert_eq!(args[at("-map_chapters") + 1], "-1");
    // The joined outputs first, then the subtitles copied with their own filter.
    let maps: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "-map")
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(maps, ["[v]", "[a0]", "[a1]", "0:3"]);
    assert_eq!(args[at("-c:v") + 1], "libx264");
    assert_eq!(args[at("-crf") + 1], "18");
    assert_eq!(args[at("-c:a") + 1], "aac");
    assert_eq!(args[at("-c:s") + 1], "copy");
    assert_eq!(
        args[at("-bsf:3") + 1],
        "noise=drop=not(gte(pts\\,1400)*lt(pts\\,3400)+gte(pts\\,6400)*lt(pts\\,8400)),\
         setts=pts=PTS-(1400+3000*gte(PTS\\,6400)):dts=DTS-(1400+3000*gte(PTS\\,6400))"
    );
    assert_eq!(args[args.len() - 4..], ["-f", "matroska", "-y", "o"]);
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
            &Default::default(),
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
            &Default::default(),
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
            None,
            &Default::default()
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

#[test]
fn exact_falls_back_to_videotoolbox_and_draws_masks_first() {
    let (mut idx, mut plan) = exact_fixture();
    idx.streams[0].width = Some(640);
    idx.streams[0].height = Some(360);
    let no_x264 = Caps {
        libx264: false,
        h264_videotoolbox: true,
        ..caps()
    };
    plan.masks = vec![crate::mask::Mask::new(
        1,
        crate::mask::MaskKind::Blur { sigma: 5.0 },
        2.0,
        3.0,
        crate::mask::Rect::new(0.1, 0.1, 0.2, 0.2),
    )];
    let run = |caps: &Caps| {
        exact_args(
            &plan,
            &idx,
            caps,
            Path::new("in.mkv"),
            Path::new("o"),
            &naming::container_for(Path::new("a.mkv"), ""),
            None,
            &Default::default(),
        )
    };
    let args = strings(&run(&no_x264).unwrap());
    let at = |flag: &str| args.iter().position(|a| a == flag).unwrap();
    assert_eq!(args[at("-c:v") + 1], "h264_videotoolbox");
    assert!(args[at("-b:v") + 1].parse::<u64>().unwrap() >= 2_000_000);
    // The masks are drawn on the whole video before it is cut, in the source's own time (the
    // source starts at 1.4 s).
    let graph = &args[at("-filter_complex") + 1];
    assert!(graph.starts_with("[0:0]split=2[mmain][ms0];"), "{graph}");
    assert!(
        graph.contains("enable='gte(t,3.3995)*lt(t,4.3995)'"),
        "{graph}"
    );
    assert!(graph.contains("[vmask];[vmask]split=2"), "{graph}");
    // Neither encoder: refused, saying so.
    let none = Caps {
        libx264: false,
        h264_videotoolbox: false,
        ..caps()
    };
    assert!(run(&none).unwrap_err().contains("libx264"));
}
