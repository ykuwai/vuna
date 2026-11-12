//! Plans of a file with sound and no picture: a song, a podcast, an audiobook, a voice memo.
//!
//! The rules (each has a unit test below):
//! - The first kept audio stream is cut where the video would be. Every audio packet starts a
//!   frame of its own, so a kept range `[a, b)` starts at the packet whose start is nearest to
//!   `a` (never before the end of the previous range) and ends at the packet boundary nearest to
//!   `b`; a range that starts within half a packet of the first one takes packet 0 with the
//!   file's own timestamps, and one that ends within half a packet of the end takes every packet
//!   that remains. The output is contiguous: each range lands where the previous one ended.
//! - Other kept audio streams follow the first one's ranges as they follow the video's.
//! - A cover picture (a stream with the `attached_pic` disposition) is copied whole.
//! - Always [`Precision::Fast`]: nothing is made again, and a cut is at most half a packet
//!   (about 13 ms of AAC at 44.1 kHz, 13 ms of MP3, 47 ms of FLAC) away from where it was asked.
//!   Speeds, transitions, masks, overlays and the edit's own sound (takes, gains) are not part of
//!   such an edit; the planner leaves them out.
//! - Chapters are kept as in a video plan. Subtitles (lyrics streams) are left out.
//! - One range over the whole file is the identity plan: every packet as it is.

use super::{
    ExportPlan, KeptPlan, OVERHEAD_BYTES, PacketRange, PlanError, PlanOptions, Precision, Selector,
    StreamPlan, VRange, audio_positions, chapters_for, identity_ranges, lower_bound, normalize,
    plan_audio, range_bytes, selector_of, timestamps,
};
use crate::index::{MediaIndex, StreamKind, median_gap};

/// Whether `index` is a file of sound only: no picture to cut by, at least one audio stream.
pub fn is_audio_only(index: &MediaIndex) -> bool {
    index.main_video().is_none() && super::first_audio(index).is_some()
}

/// Plans the export of the kept ranges `keep` of a file of sound only ([`is_audio_only`]).
pub(super) fn plan(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
) -> Result<ExportPlan, PlanError> {
    let ranges = normalize(keep, index.duration_secs);
    if ranges.is_empty() {
        return Err(PlanError::NothingKept);
    }
    if ranges.len() > options.max_ranges {
        return Err(PlanError::TooManySegments {
            max: options.max_ranges,
        });
    }
    // The streams asked for, else every one (a list that names none of this file's).
    let mut audio = audio_positions(index, options);
    if audio.is_empty() {
        audio = audio_positions(index, &PlanOptions::default());
    }
    let Some(&main) = audio.first() else {
        return Err(PlanError::NothingKept);
    };
    let Some(atb) = index.streams[main].time_base else {
        return Err(PlanError::NothingKept);
    };
    let pk = &index.packets[main];
    let ts = timestamps(pk);
    let n = ts.len();
    let sorted = ts.windows(2).all(|w| w[0] <= w[1]);
    let aend = index.presentation_end(main).unwrap_or(ts[n - 1]);
    let bound = |j: usize| if j < n { ts[j] } else { aend };
    let mut by_time = ts.clone();
    if !sorted {
        by_time.sort_unstable();
    }
    let packet = median_gap(&by_time).unwrap_or(1).max(1);
    let half = atb.secs(packet) / 2.0;
    let first_secs = index.media_secs(main, ts[0]);
    let end_secs = index.media_secs(main, aend).min(index.duration_secs);

    let identity =
        ranges.len() == 1 && ranges[0].0 <= first_secs + half && ranges[0].1 >= end_secs - half;

    let mut vr: Vec<VRange> = Vec::new();
    let mut kept: Vec<KeptPlan> = Vec::new();
    let mut copied: Vec<PacketRange> = Vec::new();
    let (mut prev_end, mut out) = (0usize, 0i64);
    for (r, &(a, b)) in ranges.iter().enumerate() {
        if prev_end >= n {
            break;
        }
        let at_zero = r == 0 && a <= first_secs + half;
        let at_end = b >= end_secs - half;
        let i = if at_zero {
            0
        } else {
            let want = index.source_ticks(main, a);
            let l = lower_bound(&ts, sorted, want);
            [l.checked_sub(1), Some(l)]
                .into_iter()
                .flatten()
                .filter(|&c| c < n && c >= prev_end)
                .min_by_key(|&c| (ts[c] - want).abs())
                .unwrap_or(prev_end)
        };
        if i >= n {
            break;
        }
        let j = if at_end {
            n
        } else {
            let want = index.source_ticks(main, b);
            let l = lower_bound(&ts, sorted, want);
            [l.saturating_sub(1), l]
                .into_iter()
                .map(|c| c.clamp(i + 1, n))
                .min_by_key(|&c| (bound(c) - want).abs())
                .unwrap_or(n)
        };
        let (src_start, src_end) = (ts[i], bound(j));
        vr.push(VRange {
            src_start,
            src_end,
            out_start: out,
            at_zero,
            at_end,
        });
        kept.push(KeptPlan {
            speed: 1.0,
            requested: (a, b),
            effective: (
                index.media_secs(main, src_start),
                index.media_secs(main, src_end),
            ),
            out_start: atb.secs(out),
        });
        let range = PacketRange {
            first: i,
            end: j,
            pts_floor: None,
            src_start,
            out_start: out,
            src_end,
        };
        match copied.last_mut() {
            Some(last) if last.end == i && last.shift() == range.shift() => {
                last.end = j;
                last.src_end = src_end;
            }
            _ => copied.push(range),
        }
        out += src_end - src_start;
        prev_end = j;
    }
    if kept.is_empty() {
        return Err(PlanError::NothingKept);
    }

    let mut streams: Vec<StreamPlan> = Vec::new();
    for (k, &p) in audio.iter().enumerate() {
        let ranges = if identity {
            identity_ranges(index, p)
        } else if k == 0 {
            copied.clone()
        } else {
            plan_audio(index, p, atb, &vr)
        };
        streams.push(StreamPlan {
            stream: index.streams[p].index,
            kind: StreamKind::Audio,
            selector: selector_of(&index.packets[p]),
            ranges,
        });
    }
    // The cover, whole.
    for (p, s) in index.streams.iter().enumerate() {
        if s.attached_pic && !index.packets[p].is_empty() {
            streams.push(StreamPlan {
                stream: s.index,
                kind: StreamKind::Video,
                selector: Selector::Ordinal,
                ranges: identity_ranges(index, p),
            });
        }
    }
    streams.sort_by_key(|s| s.stream);

    let duration = if identity {
        index.duration_secs
    } else {
        atb.secs(out)
    };
    let chapters = if options.chapters {
        chapters_for(index, &kept)
    } else {
        Vec::new()
    };
    let copied_bytes: u64 = streams
        .iter()
        .filter_map(|s| {
            let pos = index.streams.iter().position(|x| x.index == s.stream)?;
            Some(
                s.ranges
                    .iter()
                    .map(|r| range_bytes(&index.packets[pos], r))
                    .sum::<u64>(),
            )
        })
        .sum();
    Ok(ExportPlan {
        precision: Precision::Fast,
        kept,
        streams,
        audio_streams: audio.iter().map(|&p| index.streams[p].index).collect(),
        chapters,
        duration,
        estimated_bytes: (copied_bytes as f64 * 1.01 + OVERHEAD_BYTES) as u64,
        identity,
        audio_only: true,
        ..ExportPlan::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Chapter, Packet, StreamInfo};
    use crate::time::TimeBase;

    const TB: TimeBase = TimeBase { num: 1, den: 44100 };
    /// One AAC frame.
    const P: i64 = 1024;

    /// `secs` of AAC at 44.1 kHz, with a cover when `cover`.
    fn song(secs: f64, cover: bool) -> MediaIndex {
        let a = StreamInfo {
            index: 0,
            kind: Some(StreamKind::Audio),
            codec: "aac".into(),
            time_base: Some(TB),
            ..StreamInfo::default()
        };
        let n = (secs * 44100.0 / P as f64).round() as usize;
        let packets: Vec<Packet> = (0..n)
            .map(|i| Packet {
                pts: i as i64 * P,
                dts: i as i64 * P,
                duration: P,
                pos: 4096 + i as i64 * 400,
                size: 400,
                key: true,
            })
            .collect();
        let mut streams = vec![a];
        let mut all = vec![packets];
        if cover {
            streams.push(StreamInfo {
                index: 1,
                kind: Some(StreamKind::Video),
                codec: "mjpeg".into(),
                time_base: Some(TimeBase { num: 1, den: 90000 }),
                attached_pic: true,
                ..StreamInfo::default()
            });
            all.push(vec![Packet {
                pts: 0,
                dts: 0,
                duration: 0,
                pos: 100,
                size: 50_000,
                key: true,
            }]);
        }
        MediaIndex {
            format_name: "mov,mp4,m4a,3gp,3g2,mj2".into(),
            duration_secs: n as f64 * P as f64 / 44100.0,
            streams,
            packets: all,
            ..MediaIndex::default()
        }
    }

    fn opts() -> PlanOptions {
        PlanOptions::default()
    }

    #[test]
    fn a_song_is_sound_only_and_a_video_is_not() {
        assert!(is_audio_only(&song(10.0, true)));
        assert!(!is_audio_only(&crate::plan::fixtures::index(300, "h264")));
    }

    #[test]
    fn trimming_both_ends_copies_the_packets_between() {
        let ix = song(60.0, false);
        let p = super::super::plan(&ix, &[(10.0, 20.0)], &opts()).unwrap();
        assert!(p.audio_only && !p.identity);
        assert_eq!(p.precision, Precision::Fast);
        assert_eq!(p.streams.len(), 1);
        let r = p.streams[0].ranges[0];
        // The nearest packet starts: 10 s is packet 430.66, 20 s is 861.33.
        assert_eq!((r.first, r.end), (431, 861));
        assert_eq!(r.out_start, 0);
        assert_eq!(r.shift(), 431 * P);
        assert!((p.duration - (861 - 431) as f64 * P as f64 / 44100.0).abs() < 1e-9);
        // Within half a packet of what was asked.
        let k = p.kept[0];
        assert!((k.effective.0 - 10.0).abs() <= 512.0 / 44100.0);
        assert!((k.effective.1 - 20.0).abs() <= 512.0 / 44100.0);
        assert_eq!(p.streams[0].selector, Selector::Pos);
        assert_eq!(p.seek_to, None);
    }

    #[test]
    fn a_trimmed_start_keeps_the_end_whole() {
        let ix = song(30.0, false);
        let p = super::super::plan(&ix, &[(5.0, 30.0)], &opts()).unwrap();
        let r = p.streams[0].ranges[0];
        assert_eq!(r.end, ix.packets[0].len());
        // A trimmed end keeps packet 0 and the file's own timestamps.
        let p = super::super::plan(&ix, &[(0.0, 12.0)], &opts()).unwrap();
        let r = p.streams[0].ranges[0];
        assert_eq!((r.first, r.shift()), (0, 0));
    }

    #[test]
    fn parts_land_one_after_the_other() {
        let ix = song(60.0, false);
        let p =
            super::super::plan(&ix, &[(0.0, 10.0), (20.0, 30.0), (40.0, 60.0)], &opts()).unwrap();
        let rs = &p.streams[0].ranges;
        assert_eq!(rs.len(), 3);
        for w in rs.windows(2) {
            assert_eq!(
                w[1].out_start,
                w[0].out_start + (w[0].src_end - w[0].src_start)
            );
        }
        assert_eq!(rs[2].end, ix.packets[0].len());
        assert_eq!(p.kept.len(), 3);
        assert!((p.duration - 40.0).abs() < 0.05);
    }

    #[test]
    fn the_whole_song_is_the_identity_and_the_cover_is_copied() {
        let ix = song(20.0, true);
        let p = super::super::plan(&ix, &[(0.0, 20.0)], &opts()).unwrap();
        assert!(p.identity);
        let p = super::super::plan(&ix, &[(2.0, 8.0)], &opts()).unwrap();
        let cover = p
            .streams
            .iter()
            .find(|s| s.kind == StreamKind::Video)
            .expect("the cover");
        assert_eq!(cover.stream, 1);
        assert_eq!((cover.ranges[0].first, cover.ranges[0].end), (0, 1));
        assert_eq!(cover.ranges[0].shift(), 0);
        assert_eq!(p.audio_streams, vec![0]);
        assert!(p.estimated_bytes > 50_000);
    }

    #[test]
    fn chapters_follow_the_kept_parts() {
        let mut ix = song(60.0, false);
        ix.chapters = vec![
            Chapter {
                start: 0.0,
                end: 30.0,
                title: "One".into(),
            },
            Chapter {
                start: 30.0,
                end: 60.0,
                title: "Two".into(),
            },
        ];
        let p = super::super::plan(&ix, &[(20.0, 40.0)], &opts()).unwrap();
        assert_eq!(p.chapters.len(), 2);
        assert!(p.chapters[0].start.abs() < 0.05);
        assert!((p.chapters[1].start - 10.0).abs() < 0.05);
    }

    #[test]
    fn nothing_kept_is_an_error() {
        let ix = song(10.0, false);
        assert_eq!(
            super::super::plan(&ix, &[], &opts()),
            Err(PlanError::NothingKept)
        );
    }
}
