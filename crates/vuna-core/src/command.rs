//! Commands sent to the player. Keyboard input, UI clicks and MCP tools all become a `PlayerCommand`.

use crate::seek::SeekTarget;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Playback speeds offered by the `<` / `>` keys and the speed menu (YouTube's steps, and on up to triple speed).
pub const SPEED_STEPS: [f64; 12] = [
    0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0,
];

/// Volume change per `↑` / `↓` press, in percent.
pub const VOLUME_STEP: f64 = 5.0;

/// Serialized adjacently tagged (`{"type": ..., "args": ...}`) so variants that wrap a bare
/// value (`SetSpeed(1.5)`) serialize too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "args", rename_all = "snake_case")]
pub enum PlayerCommand {
    Open {
        path: PathBuf,
        /// Start position in seconds; `None` means "resume if we have a saved position".
        start: Option<f64>,
    },
    Play,
    Pause,
    TogglePause,
    Stop,
    Seek(SeekTarget),
    /// Step one frame forward (`.`) or backward (`,`) while paused.
    FrameStep {
        forward: bool,
    },
    SetSpeed(f64),
    /// Move to the next (`>`) or previous (`<`) entry of [`SPEED_STEPS`].
    StepSpeed {
        faster: bool,
    },
    /// Absolute volume in percent (0–100).
    SetVolume(f64),
    /// Relative volume change in percent.
    AdjustVolume(f64),
    SetMute(bool),
    ToggleMute,
    SetSubtitle(TrackSelection),
    SetSubtitleVisible(bool),
    ToggleSubtitle,
    CycleSubtitle,
    /// Multiply the subtitle scale (`+` / `-`).
    ScaleSubtitle(f64),
    SetAudio(TrackSelection),
    CycleAudio,
    /// The A-B repeat: playback loops between the two ends once both are set. `None` clears
    /// that end.
    SetAbLoop {
        a: Option<f64>,
        b: Option<f64>,
    },
    /// Repeats the video from its start whenever it ends (YouTube's loop). It belongs to the
    /// video: the next file starts without it.
    SetLoop(bool),
    /// Moves the subtitle delay by this many seconds (positive shows subtitles later).
    AdjustSubtitleDelay(f64),
    SetSubtitleDelay(f64),
    /// Moves the audio delay by this many seconds (positive plays the sound later).
    AdjustAudioDelay(f64),
    SetAudioDelay(f64),
    /// Zooms the picture: `zoom` times its size (1 is as it fits the window), moved by `pan_x` and
    /// `pan_y` (fractions of the picture's own size, positive to the right and down).
    SetViewZoom {
        zoom: f64,
        pan_x: f64,
        pan_y: f64,
    },
}

/// Which track to select.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "by", content = "value", rename_all = "snake_case")]
pub enum TrackSelection {
    Off,
    /// mpv track id.
    Id(i64),
    /// First track whose language matches (ISO 639 code such as `ja`, `jpn`, `en`, `eng`).
    Language(String),
}

/// The speed step after `current` in the given direction. Off-grid speeds snap to the nearest step.
pub fn step_speed(current: f64, faster: bool) -> f64 {
    let next = if faster {
        SPEED_STEPS.iter().copied().find(|&s| s > current + 1e-6)
    } else {
        SPEED_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&s| s < current - 1e-6)
    };
    next.unwrap_or(if faster {
        SPEED_STEPS[SPEED_STEPS.len() - 1]
    } else {
        SPEED_STEPS[0]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_steps() {
        assert_eq!(step_speed(1.0, true), 1.25);
        assert_eq!(step_speed(1.0, false), 0.75);
        assert_eq!(step_speed(2.0, true), 2.25);
        assert_eq!(step_speed(3.0, true), 3.0);
        assert_eq!(step_speed(3.0, false), 2.75);
        assert_eq!(step_speed(0.25, false), 0.25);
        assert_eq!(step_speed(1.1, true), 1.25);
        assert_eq!(step_speed(1.1, false), 1.0);
    }

    #[test]
    fn serializes_for_mcp() {
        let cmd = PlayerCommand::SetSubtitle(TrackSelection::Language("ja".into()));
        let json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            json,
            r#"{"type":"set_subtitle","args":{"by":"language","value":"ja"}}"#
        );
        assert_eq!(serde_json::from_str::<PlayerCommand>(&json).unwrap(), cmd);
    }

    #[test]
    fn every_variant_roundtrips() {
        use crate::SeekTarget;
        let all = [
            PlayerCommand::Open {
                path: "/a.mp4".into(),
                start: Some(1.0),
            },
            PlayerCommand::Play,
            PlayerCommand::Pause,
            PlayerCommand::TogglePause,
            PlayerCommand::Stop,
            PlayerCommand::Seek(SeekTarget::Relative(-10.0)),
            PlayerCommand::FrameStep { forward: true },
            PlayerCommand::SetSpeed(1.5),
            PlayerCommand::StepSpeed { faster: false },
            PlayerCommand::SetVolume(40.0),
            PlayerCommand::AdjustVolume(-5.0),
            PlayerCommand::SetMute(true),
            PlayerCommand::ToggleMute,
            PlayerCommand::SetSubtitle(TrackSelection::Off),
            PlayerCommand::SetSubtitleVisible(false),
            PlayerCommand::ToggleSubtitle,
            PlayerCommand::CycleSubtitle,
            PlayerCommand::ScaleSubtitle(1.1),
            PlayerCommand::SetAudio(TrackSelection::Id(2)),
            PlayerCommand::CycleAudio,
            PlayerCommand::SetAbLoop {
                a: Some(1.0),
                b: None,
            },
            PlayerCommand::SetLoop(true),
            PlayerCommand::AdjustSubtitleDelay(0.1),
            PlayerCommand::SetSubtitleDelay(-0.5),
            PlayerCommand::AdjustAudioDelay(-0.1),
            PlayerCommand::SetAudioDelay(0.0),
            PlayerCommand::SetViewZoom {
                zoom: 2.0,
                pan_x: 0.1,
                pan_y: -0.1,
            },
        ];
        for cmd in all {
            let json = serde_json::to_string(&cmd).expect("serialize");
            assert_eq!(
                serde_json::from_str::<PlayerCommand>(&json).unwrap(),
                cmd,
                "{json}"
            );
        }
    }
}
