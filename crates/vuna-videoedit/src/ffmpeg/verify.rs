//! Checking a new file against its plan. Reads the packet index of the new file (no decoding).

use super::run;
use crate::backend::{CancelFlag, VerifyProblem, VerifyReport};
use crate::index::{MediaIndex, NO_TS, Packet, StreamKind};
use crate::plan::{ExportPlan, Precision};
use std::path::Path;

/// Probes `out` and checks it against `plan`. A file that cannot be probed is one
/// [`VerifyProblem::Unreadable`].
pub fn verify(ffprobe: &Path, out: &Path, plan: &ExportPlan, cancel: &CancelFlag) -> VerifyReport {
    match run::probe_index(ffprobe, out, cancel) {
        Ok(index) => check(&index, plan),
        Err(e) => VerifyReport {
            expected_duration: plan.duration,
            duration: 0.0,
            problems: vec![VerifyProblem::Unreadable(e.to_string())],
        },
    }
}

/// The median distance between neighbouring times, in ticks (0 when there are fewer than two).
fn median_delta(times: &[i64]) -> i64 {
    let mut d: Vec<i64> = times
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&d| d > 0)
        .collect();
    if d.is_empty() {
        return 0;
    }
    d.sort_unstable();
    d[d.len() / 2]
}

/// One stream of the new file, with times in seconds.
struct Timeline {
    index: usize,
    /// Presentation starts, sorted.
    starts: Vec<f64>,
    /// The length of the packet that starts at the same position in `starts`.
    lengths: Vec<f64>,
    /// The typical packet length.
    typical: f64,
    /// The first presentation time (the stream's `start_time`, else the earliest packet).
    first: f64,
    /// The end of the last packet.
    end: f64,
    tick: f64,
}

fn timeline(index: &MediaIndex, stream: usize) -> Option<Timeline> {
    let info = &index.streams[stream];
    let tb = info.time_base?;
    let packets = &index.packets[stream];
    let mut items: Vec<(i64, i64)> = packets
        .iter()
        .filter_map(|p| {
            let t = if p.pts != NO_TS { p.pts } else { p.dts };
            (t != NO_TS).then_some((t, p.duration))
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    items.sort_unstable();
    let times: Vec<i64> = items.iter().map(|i| i.0).collect();
    let typical = median_delta(&times).max(1);
    let lengths_ticks: Vec<i64> = items
        .iter()
        .map(|&(_, d)| if d > 0 { d } else { typical })
        .collect();
    let starts: Vec<f64> = times.iter().map(|&t| tb.secs(t)).collect();
    let lengths: Vec<f64> = lengths_ticks.iter().map(|&d| tb.secs(d)).collect();
    let end = starts
        .iter()
        .zip(&lengths)
        .map(|(s, l)| s + l)
        .fold(f64::MIN, f64::max);
    let first = info
        .start_pts
        .filter(|&s| s != NO_TS)
        .map_or(starts[0], |s| tb.secs(s));
    Some(Timeline {
        index: stream,
        starts,
        lengths,
        typical: tb.secs(typical),
        first,
        end,
        tick: tb.tick_secs(),
    })
}

/// Decode times that go backwards, in file order. Skipped when any is missing (Matroska).
fn dts_goes_back(packets: &[Packet], strict: bool) -> bool {
    if packets.iter().any(|p| p.dts == NO_TS) {
        return false;
    }
    packets.windows(2).any(|w| {
        if strict {
            w[1].dts <= w[0].dts
        } else {
            w[1].dts < w[0].dts
        }
    })
}

/// The checks of [`verify`] on an already read index of the new file.
pub(super) fn check(index: &MediaIndex, plan: &ExportPlan) -> VerifyReport {
    let mut report = VerifyReport {
        expected_duration: plan.duration,
        duration: index.duration_secs,
        problems: Vec::new(),
    };
    let problems = &mut report.problems;

    let streams_of = |kind: StreamKind| -> Vec<usize> {
        index
            .streams
            .iter()
            .enumerate()
            .filter(|(i, s)| {
                s.kind == Some(kind)
                    && !s.attached_pic
                    && !index.packets.get(*i).is_none_or(Vec::is_empty)
            })
            .map(|(i, _)| i)
            .collect()
    };
    let video = streams_of(StreamKind::Video);
    let audio = streams_of(StreamKind::Audio);

    // Which kinds the plan promises.
    let want_audio = if plan.audio_streams.is_empty() {
        plan.streams
            .iter()
            .filter(|s| s.kind == StreamKind::Audio)
            .count()
    } else {
        plan.audio_streams.len()
    };
    if video.is_empty() {
        problems.push(VerifyProblem::MissingStream(StreamKind::Video));
    }
    if audio.len() < want_audio {
        problems.push(VerifyProblem::MissingStream(StreamKind::Audio));
    }
    let want_subs = plan
        .streams
        .iter()
        .filter(|s| s.kind == StreamKind::Subtitle)
        .count();
    let subs = index
        .streams
        .iter()
        .filter(|s| s.kind == Some(StreamKind::Subtitle))
        .count();
    if subs < want_subs {
        problems.push(VerifyProblem::MissingStream(StreamKind::Subtitle));
    }

    let vtl: Vec<Timeline> = video.iter().filter_map(|&i| timeline(index, i)).collect();
    let atl: Vec<Timeline> = audio.iter().filter_map(|&i| timeline(index, i)).collect();
    let main_video = index
        .main_video()
        .and_then(|m| vtl.iter().find(|t| t.index == m))
        .or(vtl.first());

    // The coarsest time stamp resolution of any stream.
    let tick = vtl
        .iter()
        .chain(&atl)
        .map(|t| t.tick)
        .fold(0.0_f64, f64::max);
    let frame = main_video.map_or(0.0, |t| t.typical);
    let audio_packet = atl.iter().map(|t| t.typical).fold(0.0_f64, f64::max);
    let largest_audio = atl
        .iter()
        .flat_map(|t| t.lengths.iter().copied())
        .fold(0.0_f64, f64::max);

    // Duration: the presentation span of the main video.
    if let Some(v) = main_video {
        report.duration = v.end - v.first.min(v.starts[0]);
        let tolerance = match plan.precision {
            Precision::Fast => frame.max(largest_audio / 2.0) + 2.0 * tick,
            _ => frame + 2.0 * tick,
        };
        if (report.duration - plan.duration).abs() > tolerance {
            problems.push(VerifyProblem::DurationOff {
                expected: plan.duration,
                actual: report.duration,
            });
        }
    }

    // Audio and video start together, within one audio packet.
    if let (Some(v), Some(a)) = (main_video, atl.first()) {
        let offset = a.first - v.first;
        if offset.abs() > audio_packet + 2.0 * tick {
            problems.push(VerifyProblem::AvOffset(offset));
        }
    }

    // Decode times. Matroska stores none, ffprobe guesses them: not checked there.
    let matroska = index.format_name.contains("matroska") || index.format_name.contains("webm");
    for t in vtl.iter().chain(&atl).filter(|_| !matroska) {
        let strict = index.streams[t.index].kind == Some(StreamKind::Video);
        if dts_goes_back(&index.packets[t.index], strict) {
            problems.push(VerifyProblem::NonMonotonic { stream: t.index });
        }
    }

    // Holes. `at` is the output time (seconds from the stream's first presentation time) where
    // the hole starts.
    for v in &vtl {
        let limit = 2.5 * v.typical;
        if let Some(i) = (1..v.starts.len()).find(|&i| v.starts[i] - v.starts[i - 1] > limit) {
            problems.push(VerifyProblem::Gap {
                stream: v.index,
                at: v.starts[i - 1] - v.first,
            });
        }
    }
    for a in &atl {
        let limit = a.typical + 2.0 * a.tick;
        let hole = (1..a.starts.len())
            .find(|&i| a.starts[i] - (a.starts[i - 1] + a.lengths[i - 1]) > limit);
        if let Some(i) = hole {
            problems.push(VerifyProblem::Gap {
                stream: a.index,
                at: a.starts[i - 1] + a.lengths[i - 1] - a.first,
            });
        }
    }
    report
}

#[cfg(test)]
mod tests {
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
                requested: (0.0, duration),
                effective: (0.0, duration),
                out_start: 0.0,
            }],
            streams: vec![],
            video_pieces: vec![],
            audio_streams: (1..=audio).collect(),
            chapters: vec![],
            duration,
            estimated_bytes: 0,
            seek_to: None,
            warnings: vec![],
            identity: false,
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
}
