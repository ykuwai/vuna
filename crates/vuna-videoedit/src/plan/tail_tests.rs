use super::*;
use crate::audio::{AudioClip, AudioTimeline, ClipKind};
use crate::index::{Packet, StreamInfo, StreamKind};
use crate::mask::{Mask, MaskKind, Rect};
use crate::plan::{encoded_seconds, plan, plan_with_masks};
use crate::time::TimeBase;

const VTB: TimeBase = TimeBase { num: 1, den: 30000 };
const ATB: TimeBase = TimeBase { num: 1, den: 48000 };
const FD: i64 = 1001;
const GOP: usize = 60;

/// An H.264 like video, closed GOPs of 2 s, two B frames, in decode order.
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

const FRAME: f64 = 1001.0 / 30000.0;

/// A sound with one clip from `at`, `len` long.
fn sound(at: f64, len: f64) -> AudioTimeline {
    let mut t = AudioTimeline::default();
    t.add(AudioClip::new("/takes/1.wav", len, at, ClipKind::Recording));
    t
}

fn options(precision: Precision, audio: AudioTimeline, mode: TailMode) -> PlanOptions {
    PlanOptions {
        precision,
        audio: Some(audio),
        tail_mode: mode,
        ..PlanOptions::default()
    }
}

fn tail_of(p: &ExportPlan) -> (f64, usize, f64, f64, bool) {
    match p.video_pieces.last() {
        Some(VideoPiece::Tail {
            at,
            frames,
            secs,
            out_start,
            black,
            ..
        }) => (*at, *frames, *secs, *out_start, *black),
        other => panic!("no tail: {other:?}"),
    }
}

#[test]
fn a_sound_past_the_end_adds_whole_frames_of_held_picture() {
    // 300 frames: 10.01 s.
    let ix = index(300, "h264");
    let end = ix.duration_secs;
    let o = options(Precision::Fast, sound(end - 1.0, 3.0), TailMode::Hold);
    let p = plan(&ix, &[(0.0, end)], &o).unwrap();
    assert!(
        !p.identity,
        "an untouched file with a tail is no plain copy"
    );
    assert_eq!(p.precision, Precision::Smart);
    // The video is copied as it is, then the tail.
    assert_eq!(p.video_pieces.len(), 2, "{:?}", p.video_pieces);
    let VideoPiece::Copy(r) = &p.video_pieces[0] else {
        panic!("{:?}", p.video_pieces[0]);
    };
    assert_eq!((r.first, r.end), (0, 300));
    assert!(p.streams.iter().all(|s| s.kind != StreamKind::Video));
    let (at, frames, secs, out_start, black) = tail_of(&p);
    assert!(!black);
    assert!((at - end).abs() < 1e-9);
    // 2 s of sound after the end, rounded up to whole frames.
    assert_eq!(frames, (2.0 / FRAME).ceil() as usize);
    assert!((secs - frames as f64 * FRAME).abs() < 1e-9);
    assert!((2.0 - 1e-9..2.0 + FRAME).contains(&secs));
    assert!((out_start - end).abs() < 1e-6);
    assert!((p.duration - (end + secs)).abs() < 1e-6);
    // The sound runs on to the tail's end: one more cut, the original stopping at the source's
    // end.
    let m = p.audio_mix.as_ref().unwrap();
    assert!((m.duration - (end + secs)).abs() < 1e-9);
    assert_eq!(m.original_end, Some(end));
    assert_eq!(m.cuts.len(), 2);
    assert!((m.cuts[1].0 - end).abs() < 1e-9 && (m.cuts[1].1 - (end + secs)).abs() < 1e-9);
    let audio: f64 = m.cuts.iter().map(|c| c.1 - c.0).sum();
    assert!(
        (audio - p.duration).abs() < 1e-6,
        "sound and picture as long"
    );
    // Counted in the estimates.
    assert!((encoded_seconds(&p) - secs).abs() < 1e-9);
}

#[test]
fn black_and_a_removed_end() {
    let ix = index(300, "h264");
    let end = ix.duration_secs;
    // The last 4 s are removed; a clip runs from 8 s to 1.5 s past the end.
    let o = options(
        Precision::Fast,
        sound(8.0, end - 8.0 + 1.5),
        TailMode::Black,
    );
    let p = plan(&ix, &[(0.0, 6.0)], &o).unwrap();
    let (at, _, secs, out_start, black) = tail_of(&p);
    assert!(black);
    // The last frame of the output is the one before the end of what is kept.
    let kept_end = p.kept[0].effective.1;
    assert!((at - kept_end).abs() < 1e-9);
    assert!((out_start - kept_end).abs() < 1e-6);
    // The tail's sound comes from after the end of the video: what lies between is removed.
    let m = p.audio_mix.as_ref().unwrap();
    assert!((m.cuts.last().unwrap().0 - end).abs() < 1e-9);
    assert!((secs - 1.5).abs() < FRAME);
}

#[test]
fn no_tail_without_a_sound_past_the_end() {
    let ix = index(300, "h264");
    let end = ix.duration_secs;
    for audio in [
        sound(2.0, 3.0),
        // Less than half a frame past the end.
        sound(end - 1.0, 1.0 + FRAME * 0.4),
    ] {
        let p = plan(
            &ix,
            &[(0.0, end)],
            &options(Precision::Fast, audio, TailMode::Hold),
        )
        .unwrap();
        assert!(
            !p.video_pieces
                .iter()
                .any(|v| matches!(v, VideoPiece::Tail { .. }))
        );
        assert!((p.duration - end).abs() < 1e-6);
    }
    // A muted clip runs on silently: no tail either.
    let mut t = sound(end - 1.0, 3.0);
    t.set_muted(1, true);
    t.set_original_gain(-3.0);
    let p = plan(
        &ix,
        &[(0.0, end)],
        &options(Precision::Fast, t, TailMode::Hold),
    )
    .unwrap();
    assert!(p.video_pieces.is_empty());
}

#[test]
fn exact_mode_pads_and_other_codecs_need_it() {
    let ix = index(300, "h264");
    let end = ix.duration_secs;
    let o = options(Precision::Exact, sound(end - 1.0, 2.0), TailMode::Hold);
    let p = plan(&ix, &[(0.0, 5.0), (7.0, end)], &o).unwrap();
    assert_eq!(p.precision, Precision::Exact);
    assert_eq!(p.video_pieces.len(), 1);
    let (_, _, secs, out_start, _) = tail_of(&p);
    assert!((out_start - (end - 2.0)).abs() < 1e-6);
    assert!((p.duration - (end - 2.0 + secs)).abs() < 1e-6);
    assert_eq!(p.audio_mix.as_ref().unwrap().cuts.len(), 3);
    // HEVC cannot get a tail by copying: smart mode's rules say why, exact mode can.
    let hevc = index(300, "hevc");
    let o = options(Precision::Fast, sound(end - 1.0, 2.0), TailMode::Hold);
    assert!(matches!(
        plan(&hevc, &[(0.0, end)], &o),
        Err(PlanError::SmartUnavailable(_))
    ));
    let o = options(Precision::Exact, sound(end - 1.0, 2.0), TailMode::Hold);
    assert!(plan(&hevc, &[(0.0, end)], &o).is_ok());
}

#[test]
fn masks_and_a_tail_go_together() {
    let ix = index(300, "h264");
    let end = ix.duration_secs;
    let m = Mask::new(
        1,
        MaskKind::Mosaic { block: 12.0 },
        8.5,
        end,
        Rect::new(0.1, 0.1, 0.2, 0.2),
    );
    let o = options(Precision::Fast, sound(end - 1.0, 2.0), TailMode::Hold);
    let p = plan_with_masks(&ix, &[(0.0, end)], &o, &[m]).unwrap();
    assert_eq!(p.masks.len(), 1);
    assert!(matches!(
        p.video_pieces[p.video_pieces.len() - 2],
        VideoPiece::Encode { .. }
    ));
    let (_, _, secs, out_start, _) = tail_of(&p);
    assert!((out_start - end).abs() < 1e-6);
    assert!((p.duration - (end + secs)).abs() < 1e-6);
}

#[test]
fn the_span_rounds_up_to_frames() {
    let p = ExportPlan {
        precision: Precision::Fast,
        kept: vec![crate::plan::KeptPlan {
            requested: (0.0, 10.0),
            effective: (0.0, 10.0),
            out_start: 0.0,
        }],
        streams: Vec::new(),
        video_pieces: Vec::new(),
        audio_streams: Vec::new(),
        chapters: Vec::new(),
        duration: 10.0,
        estimated_bytes: 0,
        seek_to: None,
        warnings: Vec::new(),
        identity: false,
        audio_mix: None,
        masks: Vec::new(),
        overlays: Vec::new(),
    };
    let s = span(&p, 10.0, 11.01, 0.1).unwrap();
    assert_eq!((s.start, s.frames), (10.0, 11));
    assert!((s.secs - 1.1).abs() < 1e-9);
    // Exactly whole frames are not rounded up a frame more.
    assert_eq!(span(&p, 10.0, 11.0, 0.1).unwrap().frames, 10);
    assert!(span(&p, 10.0, 10.04, 0.1).is_none());
    assert!(span(&p, 10.0, 9.0, 0.1).is_none());
}
