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
fn audio_offsets(p: &ExportPlan, ix: &MediaIndex, stream: usize, pos: usize) -> (Vec<f64>, f64) {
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
            VideoPiece::Tail { secs, .. } => *secs,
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
            VideoPiece::Tail {
                out_start, secs, ..
            } => (*out_start, *secs),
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

fn with_take() -> PlanOptions {
    use crate::audio::{AudioClip, ClipKind};
    let mut t = AudioTimeline::default();
    t.add(AudioClip::new(
        "/takes/1.wav",
        2.0,
        5.0,
        ClipKind::Recording,
    ));
    PlanOptions {
        audio: Some(t),
        ..PlanOptions::default()
    }
}

#[test]
fn a_changed_sound_is_mixed_and_the_picture_planned_as_before() {
    let ix = std_index(30 * 60);
    let keep = [(0.0, 20.0), (40.0, 60.0)];
    let plain = fast(&ix, &keep);
    let mixed = plan(&ix, &keep, &with_take()).unwrap();
    // The picture: the same packets, the same shifts.
    let video = |p: &ExportPlan| {
        p.streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .cloned()
    };
    assert_eq!(video(&plain), video(&mixed));
    assert_eq!(mixed.precision, Precision::Fast);
    // The sound: not copied, but still promised, and cut where the picture really is.
    assert!(mixed.streams.iter().all(|s| s.kind != StreamKind::Audio));
    assert_eq!(mixed.audio_streams, vec![1]);
    let m = mixed.audio_mix.as_ref().unwrap();
    assert_eq!(m.stream, Some(1));
    let effective: Vec<(f64, f64)> = mixed.kept.iter().map(|k| k.effective).collect();
    assert_eq!(m.cuts, effective);
    assert_eq!(m.duration, ix.duration_secs);
    assert!(mixed.seek_to.is_none());
    // A little more to write and a moment more to make, still a fast export.
    assert!(mixed.estimated_bytes > plain.estimated_bytes / 2);
    let t = estimate_seconds(&mixed, &ix);
    assert!(t > estimate_seconds(&plain, &ix) && t < 2.0, "{t}");
}

#[test]
fn a_sound_only_change_keeps_the_whole_picture_as_it_is() {
    let ix = std_index(30 * 20);
    let p = plan(&ix, &[(0.0, ix.duration_secs)], &with_take()).unwrap();
    assert!(p.identity);
    assert_eq!(p.precision, Precision::Fast);
    let m = p.audio_mix.as_ref().unwrap();
    assert_eq!(m.cuts, vec![(0.0, ix.duration_secs)]);
    // A muted take changes nothing: no mix.
    let mut o = with_take();
    o.audio.as_mut().unwrap().clips[0].muted = true;
    assert!(
        plan(&ix, &[(0.0, ix.duration_secs)], &o)
            .unwrap()
            .audio_mix
            .is_none()
    );
}

#[test]
fn a_mix_takes_the_sound_format_of_the_source() {
    let mut ix = std_index(300);
    ix.streams[1].sample_rate = Some(44_100);
    ix.streams[1].channels = Some(1);
    ix.streams[1].channel_layout = Some("mono".into());
    let m = plan(&ix, &[(0.0, 5.0)], &with_take())
        .unwrap()
        .audio_mix
        .unwrap();
    assert_eq!((m.rate, m.layout.as_str()), (44_100, "mono"));
    ix.streams[1].sample_rate = Some(1);
    ix.streams[1].channel_layout = None;
    ix.streams[1].channels = Some(6);
    let m = plan(&ix, &[(0.0, 5.0)], &with_take())
        .unwrap()
        .audio_mix
        .unwrap();
    assert_eq!((m.rate, m.layout.as_str()), (48_000, "stereo"));
    // Without sound in the source the mix is a new stereo track.
    let silent = index_of(V::closed(300).packets(), vec![]);
    let p = plan(&silent, &[(0.0, 5.0)], &with_take()).unwrap();
    assert!(p.audio_streams.is_empty());
    assert_eq!(p.audio_mix.unwrap().stream, None);
    let preview = preview_mix(&ix, &with_take().audio.unwrap());
    assert_eq!(preview.cuts, vec![(0.0, ix.duration_secs)]);
}
