//! A sound that runs on after the end of the video (a take recorded over the end, music longer
//! than the clip): the edit gets a *tail*, extra time after the last frame.
//!
//! The tail is derived, never stored as a segment: it is as long as the latest end of a clip that
//! is heard ([`sound_end`]), or of a video placed over the picture
//! ([`crate::overlay::picture_end`]), runs past the end of the video. What the picture shows meanwhile is
//! the edit's [`TailMode`] (kept in the sidecar): the last frame held, or black. The export makes
//! the tail's picture again (a few frames re-encoded and joined to the copied video, see
//! `plan/tail.rs`); its sound is the mix, which simply runs on.

use crate::audio::AudioTimeline;
use crate::overlay::OverlayClip;
use serde::{Deserialize, Serialize};

/// What the picture shows after the end of the video while the sound runs on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TailMode {
    /// A black picture.
    Black,
    /// The last frame stays on screen (also what a mode this build does not know reads as).
    #[default]
    #[serde(other)]
    Hold,
}

impl TailMode {
    /// `"hold"` or `"black"`, as in the files.
    pub fn as_str(self) -> &'static str {
        match self {
            TailMode::Hold => "hold",
            TailMode::Black => "black",
        }
    }

    /// The mode a stored name stands for (an unknown one is [`TailMode::Hold`]).
    pub fn from_name(name: &str) -> TailMode {
        match name {
            "black" => TailMode::Black,
            _ => TailMode::Hold,
        }
    }
}

/// Where the last clip that is heard ends on the timeline (media seconds), 0 with none. Muted
/// and empty clips, and clips on a track that is not heard (muted, or another one soloed) do
/// not count: they make no sound to run on.
pub fn sound_end(audio: &AudioTimeline) -> f64 {
    (0..audio.clips.len())
        .filter(|&i| audio.clip_heard(i) && !audio.clip_silent(i))
        .map(|i| audio.clips[i].end())
        .filter(|e| e.is_finite())
        .fold(0.0, f64::max)
}

/// How long a clip that is heard or an overlay runs on past `video_end`, or the last picture is
/// asked to be held (`hold` seconds), whichever is longer (0 when nothing does).
pub fn tail_secs(
    audio: &AudioTimeline,
    overlays: &[OverlayClip],
    video_end: f64,
    hold: f64,
) -> f64 {
    let end = sound_end(audio).max(crate::overlay::picture_end(overlays));
    (end - video_end).max(hold.max(0.0)).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioClip, ClipKind};

    #[test]
    fn the_tail_is_what_a_heard_clip_runs_past_the_end() {
        let mut a = AudioTimeline::default();
        assert_eq!(tail_secs(&a, &[], 10.0, 0.0), 0.0);
        a.add(AudioClip::new("a.wav", 3.0, 5.0, ClipKind::Recording));
        assert_eq!(tail_secs(&a, &[], 10.0, 0.0), 0.0);
        let id = a.add(AudioClip::new("b.wav", 4.0, 8.5, ClipKind::Recording));
        assert!((tail_secs(&a, &[], 10.0, 0.0) - 2.5).abs() < 1e-9);
        assert!((sound_end(&a) - 12.5).abs() < 1e-9);
        // A muted clip makes no tail, nor a clip on a muted track or under another's solo.
        a.set_muted(id, true);
        assert_eq!(tail_secs(&a, &[], 10.0, 0.0), 0.0);
        a.set_muted(id, false);
        let track = a.clip(id).unwrap().track;
        a.set_track_muted(track, true);
        assert_eq!(tail_secs(&a, &[], 10.0, 0.0), 0.0);
        a.set_track_muted(track, false);
        a.set_original_solo(true);
        assert_eq!(tail_secs(&a, &[], 10.0, 0.0), 0.0);
    }

    #[test]
    fn a_hold_is_the_least_the_tail_lasts() {
        let mut a = AudioTimeline::default();
        assert_eq!(tail_secs(&a, &[], 10.0, 4.0), 4.0);
        a.add(AudioClip::new("b.wav", 4.0, 8.5, ClipKind::Recording));
        // The sound runs 2.5 s on: the hold is longer, so it counts.
        assert_eq!(tail_secs(&a, &[], 10.0, 4.0), 4.0);
        // The sound is longer than the hold: it counts.
        assert!((tail_secs(&a, &[], 10.0, 1.0) - 2.5).abs() < 1e-9);
        assert_eq!(tail_secs(&a, &[], 10.0, f64::NAN), 2.5);
    }

    #[test]
    fn modes_read_and_write_as_words() {
        assert_eq!(
            serde_json::to_string(&TailMode::Black).unwrap(),
            "\"black\""
        );
        let m: TailMode = serde_json::from_str("\"fade\"").unwrap();
        assert_eq!(m, TailMode::Hold);
        assert_eq!(
            TailMode::from_name(TailMode::Black.as_str()),
            TailMode::Black
        );
        assert_eq!(TailMode::from_name("?"), TailMode::Hold);
    }
}
