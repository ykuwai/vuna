use super::*;
use crate::index::StreamInfo;
use crate::plan::{KeptPlan, StreamPlan};
use crate::time::TimeBase;

const TB: TimeBase = TimeBase { num: 1, den: 90000 };

fn packet(pts: i64, dts: i64, dur: i64) -> Packet {
    Packet {
        pts,
        dts,
        duration: dur,
        pos: 0,
        size: 1,
        key: false,
    }
}

/// 30 fps video of `n` frames from `start` (ticks of 1/90000), I and P only.
fn video(start: i64, n: i64) -> Vec<Packet> {
    (0..n)
        .map(|k| packet(start + k * 3000, start + k * 3000, 3000))
        .collect()
}

/// 48 kHz AAC (1024 samples) from `start` in 1/90000 ticks, 1920 ticks per packet.
fn audio(start: i64, n: i64) -> Vec<Packet> {
    (0..n)
        .map(|k| packet(start + k * 1920, start + k * 1920, 1920))
        .collect()
}

fn file(streams: Vec<(StreamKind, Vec<Packet>)>) -> MediaIndex {
    let mut idx = MediaIndex::default();
    for (i, (kind, packets)) in streams.into_iter().enumerate() {
        idx.streams.push(StreamInfo {
            index: i,
            kind: Some(kind),
            time_base: Some(TB),
            ..StreamInfo::default()
        });
        idx.packets.push(packets);
    }
    idx
}

fn plan(precision: Precision, duration: f64, audio: usize) -> ExportPlan {
    ExportPlan {
        precision,
        kept: vec![KeptPlan {
            speed: 1.0,
            requested: (0.0, duration),
            effective: (0.0, duration),
            out_start: 0.0,
        }],
        audio_streams: (1..=audio).collect(),
        duration,
        ..ExportPlan::default()
    }
}

#[test]
fn a_clean_file_passes() {
    // 3 s of video, 3 s of audio.
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert!(r.ok(), "{:?}", r.problems);
    assert!((r.duration - 3.0).abs() < 1e-9);
}

#[test]
fn duration_tolerance_differs_by_mode() {
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    // 25 ms off: more than a frame (33 ms)? No. 45 ms off: more than a frame, less than
    // half an audio packet plus a frame? Fast allows max(frame, half packet) = a frame.
    assert!(check(&idx, &plan(Precision::Fast, 3.03, 1)).ok());
    let r = check(&idx, &plan(Precision::Fast, 3.05, 1));
    assert!(matches!(
        r.problems[..],
        [VerifyProblem::DurationOff { .. }]
    ));
    let r = check(&idx, &plan(Precision::Exact, 2.9, 1));
    assert!(matches!(
        r.problems[..],
        [VerifyProblem::DurationOff { .. }]
    ));
}

#[test]
fn fast_mode_allows_half_a_long_audio_packet() {
    // AC-3 style 32 ms... use 100 ms audio packets: half is 50 ms, more than a frame.
    let a: Vec<Packet> = (0..30).map(|k| packet(k * 9000, k * 9000, 9000)).collect();
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, a),
    ]);
    assert!(check(&idx, &plan(Precision::Fast, 3.045, 1)).ok());
    assert!(!check(&idx, &plan(Precision::Exact, 3.045, 1)).ok());
}

#[test]
fn audio_priming_is_not_an_offset_but_a_late_start_is() {
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, audio(-1920, 142)),
    ]);
    assert!(check(&idx, &plan(Precision::Fast, 3.0, 1)).ok());
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, audio(9000, 130)),
    ]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert!(
        r.problems
            .iter()
            .any(|p| matches!(p, VerifyProblem::AvOffset(o) if (*o - 0.1).abs() < 1e-9)),
        "{:?}",
        r.problems
    );
}

#[test]
fn start_time_of_the_stream_is_preferred() {
    let mut idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, audio(-9000, 150)),
    ]);
    // Priming packets before 0 are hidden by the container: the stream starts at 0.
    idx.streams[1].start_pts = Some(0);
    assert!(check(&idx, &plan(Precision::Fast, 3.0, 1)).ok());
}

#[test]
fn dts_must_not_go_backwards() {
    let mut v = video(0, 90);
    v[50].dts = v[49].dts; // equal: not strictly increasing
    let idx = file(vec![
        (StreamKind::Video, v),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert_eq!(r.problems, [VerifyProblem::NonMonotonic { stream: 0 }]);

    // Audio may repeat a dts but not go back.
    let mut a = audio(0, 141);
    a[10].dts = a[9].dts;
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, a.clone()),
    ]);
    assert!(check(&idx, &plan(Precision::Fast, 3.0, 1)).ok());
    a[10].dts = a[9].dts - 1;
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, a),
    ]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert_eq!(r.problems, [VerifyProblem::NonMonotonic { stream: 1 }]);

    // Missing dts (Matroska) are not checked.
    let mut v = video(0, 90);
    for p in &mut v {
        p.dts = NO_TS;
    }
    v[50].pts = v[49].pts + 3000;
    let idx = file(vec![
        (StreamKind::Video, v),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    assert!(check(&idx, &plan(Precision::Fast, 3.0, 1)).ok());
}

#[test]
fn video_gaps_and_b_frame_order() {
    // B frames: decode order 0 2 1 3 ..., presentation sorted gives no gap.
    let mut v = video(0, 90);
    v.swap(1, 2);
    v.swap(5, 6);
    for (k, p) in v.iter_mut().enumerate() {
        p.dts = k as i64 * 3000 - 6000;
    }
    let idx = file(vec![
        (StreamKind::Video, v),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    assert!(check(&idx, &plan(Precision::Fast, 3.0, 1)).ok());

    // A hole of one second after frame 29.
    let mut v = video(0, 90);
    for p in &mut v[30..] {
        p.pts += 90000;
        p.dts += 90000;
    }
    let idx = file(vec![
        (StreamKind::Video, v),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    let r = check(&idx, &plan(Precision::Fast, 4.0, 1));
    let gap = r
        .problems
        .iter()
        .find_map(|p| match p {
            VerifyProblem::Gap { stream: 0, at } => Some(*at),
            _ => None,
        })
        .expect("a video gap");
    assert!((gap - 29.0 / 30.0).abs() < 1e-9);
}

#[test]
fn audio_gaps_are_found_and_rounding_is_not() {
    let mut a = audio(0, 141);
    for p in &mut a[70..] {
        p.pts += 1920 * 3;
        p.dts += 1920 * 3;
    }
    let idx = file(vec![
        (StreamKind::Video, video(0, 90)),
        (StreamKind::Audio, a),
    ]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert!(
        r.problems
            .iter()
            .any(|p| matches!(p, VerifyProblem::Gap { stream: 1, .. })),
        "{:?}",
        r.problems
    );

    // Matroska: millisecond ticks, 21.333 ms packets rounded to 21 or 22 ms, no durations.
    let ms = TimeBase::MILLIS;
    let mut idx = file(vec![(StreamKind::Video, video(0, 90))]);
    idx.streams.push(StreamInfo {
        index: 1,
        kind: Some(StreamKind::Audio),
        time_base: Some(ms),
        ..StreamInfo::default()
    });
    idx.packets
        .push((0..140).map(|k| packet(k * 64 / 3, NO_TS, 21)).collect());
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert!(r.ok(), "{:?}", r.problems);
}

#[test]
fn missing_streams_and_unreadable() {
    let idx = file(vec![(StreamKind::Video, video(0, 90))]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert_eq!(
        r.problems,
        [VerifyProblem::MissingStream(StreamKind::Audio)]
    );

    let mut p = plan(Precision::Fast, 3.0, 0);
    p.streams.push(StreamPlan {
        stream: 2,
        kind: StreamKind::Subtitle,
        selector: crate::plan::Selector::Pts,
        ranges: vec![],
    });
    let r = check(&idx, &p);
    assert_eq!(
        r.problems,
        [VerifyProblem::MissingStream(StreamKind::Subtitle)]
    );

    let idx = file(vec![(StreamKind::Audio, audio(0, 10))]);
    let r = check(&idx, &plan(Precision::Fast, 3.0, 1));
    assert_eq!(
        r.problems,
        [VerifyProblem::MissingStream(StreamKind::Video)]
    );

    let r = verify(
        Path::new("/no/such/ffprobe"),
        Path::new("/no/such/file.mp4"),
        &plan(Precision::Fast, 3.0, 1),
        &CancelFlag::new(),
    );
    assert!(matches!(r.problems[..], [VerifyProblem::Unreadable(_)]));
}

/// Variable frame rate whose steps alternate (an even count of them): the typical step is the
/// upper median, so the long step of each pair is not taken for a hole.
#[test]
fn alternating_frame_steps_are_not_a_gap() {
    let mut v = Vec::new();
    let mut t = 0;
    for k in 0..91 {
        let step = if k % 2 == 0 { 1500 } else { 4500 };
        v.push(packet(t, t, step));
        t += step;
    }
    assert_eq!(
        median_delta(&v.iter().map(|p| p.pts).collect::<Vec<_>>()),
        4500
    );
    let idx = file(vec![
        (StreamKind::Video, v),
        (StreamKind::Audio, audio(0, 141)),
    ]);
    for precision in [Precision::Fast, Precision::Smart, Precision::Exact] {
        let r = check(&idx, &plan(precision, 3.0, 1));
        assert!(
            !r.problems
                .iter()
                .any(|p| matches!(p, VerifyProblem::Gap { .. })),
            "{precision:?}: {:?}",
            r.problems
        );
    }
}
