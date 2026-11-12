//! Plans with masks and overlays: only the stretches of video they touch are made again.
//!
//! Overlays (videos placed over the picture, [`PlanOptions::overlays`]) follow the same rules
//! as masks: their time ranges (up to the end of the video; what lies after it is the tail's)
//! are the windows to make again, and they are drawn after the masks.
//!
//! The rules, on top of the plan without masks (each has a unit test in `tests.rs`):
//! - **Exact.** Nothing changes but `masks`: the backend draws them on the whole video.
//! - **Fast and smart** need what smart mode needs (H.264, progressive, ...; otherwise
//!   [`PlanError::SmartUnavailable`], and the caller may plan an exact export instead). The plan
//!   is made as without masks, never as the plain copy of an untouched file, and its video
//!   becomes smart mode pieces: a fast plan's copied ranges are the pieces to begin with. Every
//!   copied piece that a mask's time range overlaps is split. The re-encoded stretch starts at the
//!   keyframe at or before where the mask starts (the copy before it ends at the clean boundary
//!   there) and ends at the first keyframe at or after where the mask ends (the copy after it
//!   starts there, dropping open GOP leading pictures as fast mode does); with no such keyframe
//!   inside the piece, the stretch runs to the piece's end. Masks that overlap or touch the same
//!   GOPs give one stretch. Neighbouring re-encoded pieces (a smart cut's head next to a mask) are
//!   joined. The kept ranges, the output timeline, audio, subtitles and chapters are those of the
//!   plan without masks, so the sound stays in step exactly as it would.
//! - The size estimate counts the re-encoded seconds at the source's bit rate.

use super::{
    ExportPlan, PacketRange, PlanError, PlanOptions, Precision, Video, VideoPiece, check_smart,
    estimate_bytes, into_pieces, plan_impl,
};
use crate::index::MediaIndex;
use crate::mask::{MASK_SLACK, Mask};
use crate::overlay::OverlayClip;

/// [`super::plan`] with masks drawn on the picture (and the tail after the end of the video
/// when the sound runs on, `tail.rs`).
pub fn plan_with_masks(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
    masks: &[Mask],
) -> Result<ExportPlan, PlanError> {
    // A song, a podcast: cut by its sound, copied as it is.
    if super::is_audio_only(index) {
        return super::audio_only::plan(index, keep, options);
    }
    // A blended join is made again in full, whatever precision was asked.
    let forced;
    let kept = super::normalize(keep, index.duration_secs);
    let sped = kept.iter().any(|r| {
        options
            .speeds
            .iter()
            .any(|s| s.end > r.0 && s.start < r.1 && (s.factor - 1.0).abs() > 1e-9)
    });
    let options = if options.precision != Precision::Exact
        && (sped || (options.transition.is_some() && kept.len() > 1))
    {
        forced = PlanOptions {
            precision: Precision::Exact,
            ..options.clone()
        };
        &forced
    } else {
        options
    };
    let p = masks_only(index, keep, options, masks)?;
    super::tail::extend(index, keep, options, p)
}

fn masks_only(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
    masks: &[Mask],
) -> Result<ExportPlan, PlanError> {
    let masks: Vec<Mask> = masks.iter().filter(|m| m.is_valid()).cloned().collect();
    let overlays: Vec<OverlayClip> = options
        .overlays
        .iter()
        .filter(|o| o.is_drawable())
        .cloned()
        .collect();
    if masks.is_empty() && overlays.is_empty() {
        return plan_impl(index, keep, options, true);
    }
    let v = index.main_video().ok_or(PlanError::NoVideo)?;
    if options.precision != Precision::Exact {
        check_smart(index, v)?;
    }
    let mut p = plan_impl(index, keep, options, false)?;
    p.masks = masks;
    p.overlays = overlays;
    if p.precision == Precision::Exact {
        return Ok(p);
    }
    let vtb = index.streams[v].time_base.ok_or(PlanError::NoVideo)?;
    let vid = Video::new(&index.packets[v], vtb);
    if vid.keys.is_empty() {
        return Err(PlanError::NoKeyframe);
    }
    into_pieces(&mut p)?;
    let windows = windows(&p.masks, &p.overlays, index.duration_secs);
    let media = |t: i64| index.media_secs(v, t);
    let ticks = |s: f64| index.source_ticks(v, s);
    let mut out: Vec<VideoPiece> = Vec::new();
    for piece in std::mem::take(&mut p.video_pieces) {
        match piece {
            VideoPiece::Copy(r) => split_copy(&vid, r, &windows, &media, &ticks, vtb, &mut out),
            enc => out.push(enc),
        }
    }
    p.video_pieces = join_encodes(out);
    p.estimated_bytes = estimate_bytes(index, v, &p);
    Ok(p)
}

/// The time ranges to make again: the masks' and the overlays' (within the video), sorted and
/// merged.
fn windows(masks: &[Mask], overlays: &[OverlayClip], video_end: f64) -> Vec<(f64, f64)> {
    let spans = masks
        .iter()
        .map(|m| (m.start, m.end))
        .chain(
            overlays
                .iter()
                .map(|o| (o.at.max(0.0), o.end().min(video_end))),
        )
        .filter(|(a, b)| b > a)
        .collect();
    crate::span::merge(spans, 0.0)
}

/// Splits one copied range around the mask windows it overlaps.
fn split_copy(
    vid: &Video<'_>,
    r: PacketRange,
    windows: &[(f64, f64)],
    media: &dyn Fn(i64) -> f64,
    ticks: &dyn Fn(f64) -> i64,
    vtb: crate::time::TimeBase,
    out: &mut Vec<VideoPiece>,
) {
    let (a, b) = (media(r.src_start), media(r.src_end));
    let mut cur_first = r.first;
    let mut cur_src = r.src_start;
    let mut cur_floor = r.pts_floor;
    let mut out_pos = r.out_start;
    let mut ended = false;
    for &(ms, me) in windows.iter().filter(|w| w.0 < b && w.1 > a) {
        if ended {
            break;
        }
        // Already re-encoded past this window's end (it shares GOPs with the one before).
        if ticks(me) <= cur_src {
            continue;
        }
        let tms = ticks(ms);
        // Where the re-encoded stretch starts: the keyframe at or before the mask's start, or
        // an earlier one when a frame the copy before it would hold is one the mask covers (a
        // frame closer than half a frame after the keyframe, variable frame rates): masked
        // frames are never copied, there is no slack for them.
        let mut enc_from = cur_src;
        if tms > cur_src + vid.hf {
            let p = vid.keys.partition_point(|k| k.0 <= tms + vid.ms);
            for i in (0..p).rev().take(4) {
                let (kpts, idx) = vid.keys[i];
                if !(kpts > cur_src && idx > cur_first && kpts < r.src_end) {
                    break;
                }
                // The clean end at the keyframe (it may hold a frame up to half a frame after
                // it), else right before the keyframe's own packet when that is clean.
                let fits = |e: usize| {
                    e > cur_first
                        && e <= r.end
                        && vid.pend(e) > cur_src
                        && vid.pts[cur_first..e]
                            .iter()
                            .all(|&t| media(t) < ms - MASK_SLACK)
                };
                let Some(e) = vid
                    .end_packet_within(cur_first, kpts)
                    .filter(|&e| fits(e))
                    .or_else(|| {
                        (vid.clean.binary_search(&idx).is_ok() && fits(idx)).then_some(idx)
                    })
                else {
                    continue;
                };
                let ce = vid.pend(e);
                out.push(VideoPiece::Copy(PacketRange {
                    first: cur_first,
                    end: e,
                    pts_floor: cur_floor,
                    src_start: cur_src,
                    out_start: out_pos,
                    src_end: ce,
                }));
                out_pos += ce - cur_src;
                enc_from = ce;
                break;
            }
        }
        // Where it ends: the first keyframe at or after the mask's end, inside this piece.
        // A keyframe the mask still covers (before `me - MASK_SLACK`) is not where copying may
        // start again.
        let q = vid.keys.partition_point(|k| media(k.0) < me - MASK_SLACK);
        let kb = vid.keys[q..]
            .iter()
            .copied()
            .find(|&(pts, idx)| pts > enc_from && idx > cur_first && idx < r.end);
        match kb {
            Some((kpts, kidx)) if kpts < r.src_end - vid.hf => {
                out.push(VideoPiece::Encode {
                    start: media(enc_from),
                    end: media(kpts),
                    out_start: vtb.secs(out_pos),
                });
                out_pos += kpts - enc_from;
                cur_first = kidx;
                cur_src = kpts;
                cur_floor = Some(kpts);
            }
            _ => {
                out.push(VideoPiece::Encode {
                    start: media(enc_from),
                    end: b,
                    out_start: vtb.secs(out_pos),
                });
                ended = true;
            }
        }
    }
    if !ended {
        out.push(VideoPiece::Copy(PacketRange {
            first: cur_first,
            end: r.end,
            pts_floor: cur_floor,
            src_start: cur_src,
            out_start: out_pos,
            src_end: r.src_end,
        }));
    }
}

/// Re-encoded pieces that follow each other become one.
fn join_encodes(pieces: Vec<VideoPiece>) -> Vec<VideoPiece> {
    let mut out: Vec<VideoPiece> = Vec::with_capacity(pieces.len());
    for p in pieces {
        if let VideoPiece::Encode { start, end, .. } = p
            && let Some(VideoPiece::Encode { end: last_end, .. }) = out.last_mut()
            && (start - *last_end).abs() < 1e-6
        {
            *last_end = end;
            continue;
        }
        out.push(p);
    }
    out
}

#[cfg(test)]
#[path = "masks_tests.rs"]
mod tests;
