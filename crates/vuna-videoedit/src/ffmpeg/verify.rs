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

/// The median distance between neighbouring times, in ticks (0 when there are fewer than two).
/// The upper one of an even count (unlike [`crate::index::median_gap`]): with frame steps that
/// alternate (variable frame rate) the typical step, and so the limits made of it, are the
/// larger of the two, not the smaller.
fn median_delta(sorted: &[i64]) -> i64 {
    let mut gaps: Vec<i64> = sorted
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&g| g > 0)
        .collect();
    if gaps.is_empty() {
        return 0;
    }
    let mid = gaps.len() / 2;
    *gaps.select_nth_unstable(mid).1
}

fn timeline(index: &MediaIndex, stream: usize) -> Option<Timeline> {
    let info = &index.streams[stream];
    let tb = info.time_base?;
    let packets = &index.packets[stream];
    let mut items: Vec<(i64, i64)> = packets
        .iter()
        .filter_map(|p| Some((p.time()?, p.duration)))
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
    } + usize::from(plan.audio_mix.as_ref().is_some_and(|m| m.stream.is_none()));
    if video.is_empty() && !plan.audio_only {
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

    // A file of sound only: the length of its first sound, within one of its packets.
    if plan.audio_only
        && main_video.is_none()
        && let Some(a) = atl.first()
    {
        report.duration = a.end - a.first.min(a.starts[0]);
        if (report.duration - plan.duration).abs() > largest_audio + 2.0 * tick {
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
mod tests;
