use super::*;
use crate::index::{Packet, StreamInfo, StreamKind};
use crate::mask::{MaskKind, Rect};
use crate::plan::{PlanOptions, encoded_seconds, plan};
use crate::time::TimeBase;

const VTB: TimeBase = TimeBase { num: 1, den: 30000 };
const ATB: TimeBase = TimeBase { num: 1, den: 48000 };
const FD: i64 = 1001;
/// Frames per GOP: a keyframe every 2 s at 29.97 fps.
const GOP: usize = 60;

/// An H.264 like video with closed GOPs and two B frames between anchors, in decode order.
fn video(n: usize) -> Vec<Packet> {
    let anchor = |d: usize| d == n - 1 || (d % GOP).is_multiple_of(3) || d % GOP == GOP - 1;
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
            let size = if d.is_multiple_of(GOP) { 20000 } else { 3000 };
            let p = Packet {
                pts: d as i64 * FD,
                dts: -2 * FD + m as i64 * FD,
                duration: FD,
                pos,
                size,
                key: d.is_multiple_of(GOP),
            };
            pos += i64::from(size);
            p
        })
        .collect()
}

fn index(frames: usize, codec: &str) -> MediaIndex {
    let v = StreamInfo {
        index: 0,
        kind: Some(StreamKind::Video),
        codec: codec.into(),
        time_base: Some(VTB),
        width: Some(1280),
        height: Some(720),
        has_b_frames: 2,
        avg_frame_rate: Some((30000, 1001)),
        field_order: Some("progressive".into()),
        ..StreamInfo::default()
    };
    let a = StreamInfo {
        index: 1,
        kind: Some(StreamKind::Audio),
        codec: "aac".into(),
        time_base: Some(ATB),
        ..StreamInfo::default()
    };
    let secs = frames as f64 * 1001.0 / 30000.0;
    let audio: Vec<Packet> = (0..(secs * 46.875) as usize + 2)
        .map(|i| Packet {
            pts: i as i64 * 1024,
            dts: i as i64 * 1024,
            duration: 1024,
            pos: 10_000_000 + i as i64 * 300,
            size: 300,
            key: true,
        })
        .collect();
    let mut ix = MediaIndex {
        format_name: "mov,mp4,m4a,3gp,3g2,mj2".into(),
        streams: vec![v, a],
        packets: vec![video(frames), audio],
        ..MediaIndex::default()
    };
    ix.duration_secs = ix.media_secs(0, ix.presentation_end(0).unwrap());
    ix
}

fn mask(start: f64, end: f64) -> Mask {
    Mask::new(
        1,
        MaskKind::Mosaic { block: 12.0 },
        start,
        end,
        Rect::new(0.1, 0.1, 0.2, 0.2),
    )
}

fn secs(frame: usize) -> f64 {
    frame as f64 * 1001.0 / 30000.0
}

/// Every frame the plan puts out, as source frame numbers in output order: copied pieces by
/// their packets, re-encoded ones by the frames shown in their time range.
fn frames_out(ix: &MediaIndex, p: &ExportPlan) -> Vec<usize> {
    let pk = &ix.packets[0];
    let mut all: Vec<i64> = pk.iter().map(|p| p.pts).collect();
    all.sort_unstable();
    let mut out = Vec::new();
    for piece in &p.video_pieces {
        match piece {
            VideoPiece::Copy(r) => {
                let mut f: Vec<i64> = pk[r.first..r.end]
                    .iter()
                    .filter(|p| r.pts_floor.is_none_or(|fl| p.pts >= fl))
                    .map(|p| p.pts)
                    .collect();
                f.sort_unstable();
                out.extend(f.iter().map(|&t| (t / FD) as usize));
            }
            VideoPiece::Encode { start, end, .. } => {
                out.extend(
                    all.iter()
                        .filter(|&&t| {
                            let s = VTB.secs(t);
                            s >= start - 1e-6 && s < end - 1e-6
                        })
                        .map(|&t| (t / FD) as usize),
                );
            }
            VideoPiece::Tail { .. } => {}
        }
    }
    out
}

fn encodes(p: &ExportPlan) -> Vec<(f64, f64)> {
    p.video_pieces
        .iter()
        .filter_map(|x| match x {
            VideoPiece::Encode { start, end, .. } => Some((*start, *end)),
            _ => None,
        })
        .collect()
}

/// Output positions follow each other with no hole.
fn assert_contiguous(p: &ExportPlan) {
    let mut at = 0.0;
    for piece in &p.video_pieces {
        let (start, len) = match piece {
            VideoPiece::Copy(r) => (VTB.secs(r.out_start), VTB.secs(r.src_end - r.src_start)),
            VideoPiece::Encode {
                start,
                end,
                out_start,
            } => (*out_start, end - start),
            VideoPiece::Tail {
                out_start, secs, ..
            } => (*out_start, *secs),
        };
        assert!((start - at).abs() < 1e-6, "{:?}", p.video_pieces);
        at = start + len;
    }
    assert!(
        (at - p.duration).abs() < 1e-6,
        "{at} against {}",
        p.duration
    );
}

#[test]
fn only_the_gops_a_mask_touches_are_made_again() {
    let ix = index(600, "h264");
    let options = PlanOptions::default();
    // A mask from 5 s to 7 s: GOPs start every 2.002 s (frames 0, 60, 120, ...).
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &options, &[mask(5.0, 7.0)]).unwrap();
    assert_eq!(p.precision, Precision::Smart);
    assert!(!p.identity);
    assert!(p.streams.iter().all(|s| s.kind != StreamKind::Video));
    assert_eq!(p.masks.len(), 1);
    let e = encodes(&p);
    assert_eq!(e, vec![(secs(120), secs(240))], "{:?}", p.video_pieces);
    assert!(matches!(p.video_pieces[0], VideoPiece::Copy(_)));
    assert!(matches!(p.video_pieces[2], VideoPiece::Copy(_)));
    assert_eq!(p.video_pieces.len(), 3);
    assert_eq!(frames_out(&ix, &p), (0..600).collect::<Vec<_>>());
    assert_contiguous(&p);
    // Two GOPs made again, the rest copied.
    let enc = encoded_seconds(&p);
    assert!((enc - secs(120)).abs() < 1e-6, "{enc}");
    // The sound is that of the same cut without masks.
    let plain = plan_impl(&ix, &[(0.0, 100.0)], &options, false).unwrap();
    let audio = |p: &ExportPlan| {
        p.streams
            .iter()
            .find(|s| s.kind == StreamKind::Audio)
            .cloned()
    };
    assert_eq!(audio(&p), audio(&plain));
    assert!((p.duration - plain.duration).abs() < 1e-9);
    // The estimate is about the source's size.
    let total: u64 = ix.packets.iter().flatten().map(|k| u64::from(k.size)).sum();
    let ratio = p.estimated_bytes as f64 / total as f64;
    assert!((0.9..1.2).contains(&ratio), "{ratio}");
}

#[test]
fn masks_at_the_ends_and_in_one_gop() {
    let ix = index(600, "h264");
    let o = PlanOptions::default();
    // At the very start, then to the very end.
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(0.0, 1.0)]).unwrap();
    assert_eq!(encodes(&p), vec![(0.0, secs(60))]);
    assert!(matches!(p.video_pieces[0], VideoPiece::Encode { .. }));
    assert_eq!(frames_out(&ix, &p), (0..600).collect::<Vec<_>>());
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(19.0, 25.0)]).unwrap();
    assert_eq!(encodes(&p), vec![(secs(540), secs(600))]);
    assert!(matches!(
        p.video_pieces.last(),
        Some(VideoPiece::Encode { .. })
    ));
    assert_eq!(frames_out(&ix, &p), (0..600).collect::<Vec<_>>());
    assert_contiguous(&p);
    // Two masks in the same GOPs: one stretch. Two far apart: two.
    let mut b = mask(4.5, 4.8);
    b.id = 2;
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(4.1, 4.3), b]).unwrap();
    assert_eq!(encodes(&p), vec![(secs(120), secs(180))]);
    let mut far = mask(15.0, 15.5);
    far.id = 3;
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(4.1, 4.3), far]).unwrap();
    assert_eq!(encodes(&p).len(), 2);
    assert_eq!(frames_out(&ix, &p), (0..600).collect::<Vec<_>>());
    assert_contiguous(&p);
    // A mask that ends right on a keyframe does not take the GOP after it.
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(2.5, secs(120))]).unwrap();
    assert_eq!(encodes(&p), vec![(secs(60), secs(120))]);
}

#[test]
fn masks_follow_the_cuts() {
    let ix = index(600, "h264");
    let o = PlanOptions::default();
    // Inside a removed part: nothing is made again (but the plan is still smart pieces).
    let p = plan_with_masks(&ix, &[(0.0, 4.0), (10.0, 20.0)], &o, &[mask(6.0, 8.0)]).unwrap();
    assert!(encodes(&p).is_empty(), "{:?}", p.video_pieces);
    // Across a cut: each kept side makes again only its own GOPs, and the output is the same
    // frames as the fast cut without masks.
    let keep = [(0.0, 7.0), (12.5, 20.0)];
    let p = plan_with_masks(&ix, &keep, &o, &[mask(6.0, 13.5)]).unwrap();
    let plain = plan(&ix, &keep, &o).unwrap();
    let plain_frames: Vec<usize> = {
        let v = plain
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .unwrap();
        let mut f = Vec::new();
        for r in &v.ranges {
            let mut part: Vec<usize> = ix.packets[0][r.first..r.end]
                .iter()
                .filter(|p| r.pts_floor.is_none_or(|fl| p.pts >= fl))
                .map(|p| (p.pts / FD) as usize)
                .collect();
            part.sort_unstable();
            f.extend(part);
        }
        f
    };
    assert_eq!(frames_out(&ix, &p), plain_frames);
    assert_eq!(encodes(&p).len(), 2, "{:?}", p.video_pieces);
    assert_contiguous(&p);
    assert_eq!(p.kept, plain.kept);
}

#[test]
fn smart_heads_and_masks_join_into_one_piece() {
    let ix = index(600, "h264");
    let o = PlanOptions {
        precision: Precision::Smart,
        ..PlanOptions::default()
    };
    // The kept part starts between keyframes (a re-encoded head up to 6.006 s) and a mask
    // starts in that same GOP.
    let p = plan_with_masks(&ix, &[(5.0, 100.0)], &o, &[mask(5.5, 7.0)]).unwrap();
    let e = encodes(&p);
    assert_eq!(e.len(), 1, "{:?}", p.video_pieces);
    assert!(
        (e[0].0 - 5.0).abs() < 1e-6 && (e[0].1 - secs(240)).abs() < 1e-6,
        "{e:?}"
    );
    assert_contiguous(&p);
}

#[test]
fn other_codecs_and_exact_mode() {
    let ix = index(300, "hevc");
    let o = PlanOptions::default();
    assert!(matches!(
        plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(1.0, 2.0)]),
        Err(PlanError::SmartUnavailable(_))
    ));
    // Exact mode draws them on everything, whatever the codec.
    let exact = PlanOptions {
        precision: Precision::Exact,
        ..PlanOptions::default()
    };
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &exact, &[mask(1.0, 2.0)]).unwrap();
    assert_eq!(p.precision, Precision::Exact);
    assert!(!p.identity);
    assert_eq!(p.masks.len(), 1);
    assert!((encoded_seconds(&p) - p.duration).abs() < 1e-9);
    // No masks: the plain plan, an untouched file is a copy.
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[]).unwrap();
    assert!(p.identity && p.masks.is_empty());
    assert_eq!(encoded_seconds(&p), 0.0);
}

/// No B frames, a keyframe every 60 frames, and the frame after each keyframe only 5 ms after
/// it (a variable frame rate).
fn vfr_index(frames: usize) -> MediaIndex {
    let mut ix = index(frames, "h264");
    ix.streams[0].has_b_frames = 0;
    let mut pos = 48;
    ix.packets[0] = (0..frames)
        .map(|d| {
            let pts = if d % GOP == 1 {
                (d as i64 - 1) * FD + 150
            } else {
                d as i64 * FD
            };
            let p = Packet {
                pts,
                dts: pts,
                duration: FD,
                pos,
                size: 3000,
                key: d.is_multiple_of(GOP),
            };
            pos += 3000;
            p
        })
        .collect();
    ix.duration_secs = ix.media_secs(0, ix.presentation_end(0).unwrap());
    ix
}

/// The source times of every frame the plan copies.
fn copied_times(ix: &MediaIndex, p: &ExportPlan) -> Vec<f64> {
    let mut out = Vec::new();
    for piece in &p.video_pieces {
        if let VideoPiece::Copy(r) = piece {
            out.extend(
                ix.packets[0][r.first..r.end]
                    .iter()
                    .filter(|k| r.pts_floor.is_none_or(|fl| k.pts >= fl))
                    .map(|k| VTB.secs(k.pts)),
            );
        }
    }
    out
}

#[test]
fn a_masked_frame_is_never_copied_with_a_variable_frame_rate() {
    let ix = vfr_index(300);
    let o = PlanOptions::default();
    // The mask starts on the keyframe at frame 120 (4.004 s), whose next frame is 5 ms later:
    // the clean end "at" the keyframe would copy the keyframe's frame.
    let start = secs(120);
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(start, start + 1.0)]).unwrap();
    for t in copied_times(&ix, &p) {
        assert!(
            t < start - MASK_SLACK || t >= start + 1.0 - MASK_SLACK,
            "the frame at {t} is copied unmasked: {:?}",
            p.video_pieces
        );
    }
    // Only the keyframe's own GOP is made again, from the keyframe.
    assert_eq!(encodes(&p)[0].0, start, "{:?}", p.video_pieces);
    assert_contiguous(&p);
}

#[test]
fn copying_resumes_only_after_the_last_masked_frame() {
    let ix = index(600, "h264");
    let o = PlanOptions::default();
    // The mask ends 0.7 ms after the keyframe at frame 180: that frame is still masked (it is
    // before `end - MASK_SLACK`), so copying may not start again there.
    let key = secs(180);
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(5.0, key + 0.0007)]).unwrap();
    for t in copied_times(&ix, &p) {
        assert!(
            t < 5.0 - MASK_SLACK || t >= key + 0.0007 - MASK_SLACK,
            "the frame at {t} is copied unmasked: {:?}",
            p.video_pieces
        );
    }
    assert_eq!(frames_out(&ix, &p), (0..600).collect::<Vec<_>>());
    // Ending right on the keyframe, the keyframe is not masked and copying starts there.
    let p = plan_with_masks(&ix, &[(0.0, 100.0)], &o, &[mask(5.0, key)]).unwrap();
    assert!(
        (encodes(&p)[0].1 - key).abs() < 1e-9,
        "{:?}",
        p.video_pieces
    );
}
