//! Plans with a tail: a clip of the sound or a video placed over the picture runs on past the end
//! of the video, so the output gets more picture after its last frame.
//!
//! The rules, on top of the plan without it (each has a unit test in `tail_tests.rs`):
//! - The tail exists when the edit's sound changes something and a heard clip ends, or an
//!   overlay ends ([`crate::overlay::picture_end`]), more than half a frame after where the tail
//!   starts ([`crate::tail::sound_end`]). It starts on the
//!   timeline where the picture of the output ends when the last kept range reaches the end of
//!   the video (its effective end), else at the end of the video: what lies between is removed.
//! - Its length is whole frames of the source's frame duration, rounded up, so the sound is
//!   never cut short; the picture and the sound of the tail are exactly that long.
//! - **Exact**: [`VideoPiece::Tail`] is the plan's only piece; the backend pads the joined picture
//!   (`tpad`, the last frame cloned, or black).
//! - **Fast and smart** need what smart mode needs (H.264 and so on, otherwise
//!   [`PlanError::SmartUnavailable`]; the caller may plan an exact export instead). A fast plan
//!   becomes smart pieces (its copied ranges) and, as an untouched file is never the plain copy
//!   then, an identity plan is made again as a plain cut. The tail piece is re-encoded with the
//!   same encoder settings as smart mode's pieces and joined after them.
//! - The picture of the tail is the last frame of the output as exported (masks drawn on that
//!   frame are held with it); masks are not drawn anywhere else in the tail. Overlays are drawn
//!   over it as on the rest of the timeline: the tail's first frame is at its `start`.
//! - The sound: the mix's timeline runs to the tail's end, the original sound stops at the end of
//!   the source, and the tail's span `[start, start + length)` is one more cut after the kept
//!   ranges. A sound that is not made again otherwise (an overlay alone runs on, the source's
//!   sound unchanged) is made again so that it runs on too, silent after the original. Other
//!   sound tracks (copied as they are) end with the picture of the video.

use super::{
    AudioMix, ExportPlan, MIX_BYTES_PER_SEC, PlanError, PlanOptions, Precision, StreamKind, Video,
    VideoPiece, audio_positions, check_smart, mix_format, plan_impl,
};
use crate::index::MediaIndex;
use crate::tail::{TailMode, sound_end};

/// The tail of a plan: where it starts on the timeline, how many frames, how long.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TailSpan {
    pub start: f64,
    pub frames: usize,
    pub secs: f64,
}

/// The tail after `plan`'s picture for a sound that ends at `sound_end`, or `None` when it would
/// be shorter than half a frame. `video_end` is the end of the source's picture.
pub(super) fn span(
    plan: &ExportPlan,
    video_end: f64,
    sound_end: f64,
    frame: f64,
) -> Option<TailSpan> {
    let last = plan.kept.last()?;
    let start = if last.effective.1 >= video_end - frame / 2.0 {
        last.effective.1
    } else {
        video_end
    };
    let wanted = sound_end - start;
    if !frame.is_finite() || frame <= 0.0 || wanted.is_nan() || wanted < frame / 2.0 {
        return None;
    }
    let frames = ((wanted / frame) - 1e-6).ceil().max(1.0) as usize;
    Some(TailSpan {
        start,
        frames,
        secs: frames as f64 * frame,
    })
}

/// `plan` with the tail its sound asks for (unchanged when there is none).
pub(super) fn extend(
    index: &MediaIndex,
    keep: &[(f64, f64)],
    options: &PlanOptions,
    plan: ExportPlan,
) -> Result<ExportPlan, PlanError> {
    let audio = options.audio.as_ref().filter(|a| a.changes_sound());
    let end = audio
        .map_or(0.0, sound_end)
        .max(crate::overlay::picture_end(&options.overlays));
    if end <= 0.0 {
        return Ok(plan);
    }
    let v = index.main_video().ok_or(PlanError::NoVideo)?;
    let vtb = index.streams[v].time_base.ok_or(PlanError::NoVideo)?;
    let vid = Video::new(&index.packets[v], vtb);
    let video_end = index.media_secs(v, index.presentation_end(v).unwrap_or(vid.end_all));
    let frame = index.frame_duration().unwrap_or(1.0 / 30.0);
    let Some(tail) = span(&plan, video_end, end, frame) else {
        return Ok(plan);
    };
    if options.precision != Precision::Exact {
        check_smart(index, v).map_err(|e| match e {
            PlanError::SmartUnavailable(why) => PlanError::SmartUnavailable(format!(
                "{why} (the picture after the end of the video is made again)"
            )),
            e => e,
        })?;
    }
    // An untouched file is not copied as a whole when something is added after it.
    let mut p = if plan.identity {
        plan_impl(index, keep, options, false)?
    } else {
        plan
    };
    if p.precision == Precision::Fast {
        let pos = p
            .streams
            .iter()
            .position(|s| s.kind == StreamKind::Video)
            .ok_or(PlanError::NoVideo)?;
        let video = p.streams.remove(pos);
        p.video_pieces = video.ranges.into_iter().map(VideoPiece::Copy).collect();
        p.precision = Precision::Smart;
    }
    let at = p.kept.last().map_or(video_end, |k| k.effective.1);
    p.video_pieces.push(VideoPiece::Tail {
        at,
        frames: tail.frames,
        secs: tail.secs,
        out_start: p.duration,
        black: options.tail_mode == TailMode::Black,
        start: tail.start,
    });
    p.duration += tail.secs;
    // The sound runs on as long as the picture: a sound copied as it is is made again.
    if p.audio_mix.is_none()
        && let Some(&pos) = audio_positions(index, options).first()
    {
        let (rate, layout) = mix_format(index, Some(pos));
        let stream = index.streams[pos].index;
        p.streams.retain(|s| s.stream != stream);
        p.audio_mix = Some(AudioMix {
            stream: Some(stream),
            timeline: options.audio.clone().unwrap_or_default(),
            duration: index.duration_secs,
            original_end: None,
            rate,
            layout,
            start_secs: index.start_secs,
            cuts: p.kept.iter().map(|k| k.effective).collect(),
            mono_clips: Vec::new(),
            limit: true,
        });
        // The mix reads the source's sound from its start.
        p.seek_to = None;
    }
    if let Some(m) = p.audio_mix.as_mut() {
        let end = tail.start + tail.secs;
        if end > m.duration {
            m.original_end = Some(m.duration);
            m.duration = end;
        }
        m.cuts.push((tail.start, end));
    }
    p.estimated_bytes = match p.precision {
        Precision::Exact => {
            let source: u64 = index.packets[v].iter().map(|k| u64::from(k.size)).sum();
            let rate = source as f64 / index.duration_secs.max(1e-3);
            p.estimated_bytes + ((rate + MIX_BYTES_PER_SEC) * tail.secs) as u64
        }
        _ => super::masks::estimate(index, v, &p),
    };
    Ok(p)
}

#[cfg(test)]
#[path = "tail_tests.rs"]
mod tests;
