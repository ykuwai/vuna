//! The volume and mute the person left, kept between runs. Every new player (a tab, the photo
//! overlay's video) starts there, so a quiet video stays quiet in the next tab and after a
//! restart. It follows the controls the person uses (the keys, the slider, the mute button, the
//! menus and the assistant's commands), not what a tab restores for itself (waking, moving to
//! another window) and not the per-tab mute on a tab's own menu.

use std::sync::Mutex;
use vuna_core::PlayerCommand;

/// Under this a restored volume is raised, so a video does not come up silent because the
/// slider was once dragged to the bottom. Mute is its own switch.
pub const FLOOR: f64 = 10.0;
pub const CAP: f64 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Audio {
    /// Percent, as mpv has it.
    pub volume: f64,
    pub muted: bool,
}

impl Default for Audio {
    fn default() -> Self {
        Audio {
            volume: CAP,
            muted: false,
        }
    }
}

impl Audio {
    /// What a settings file or a stale snapshot said, made usable: not a number that is not one,
    /// not under the floor, not over the cap.
    pub fn sane(volume: Option<f64>, muted: bool) -> Self {
        let volume = match volume {
            Some(v) if v.is_finite() => v.clamp(FLOOR, CAP),
            _ => CAP,
        };
        Audio { volume, muted }
    }

    /// How a player is told to start.
    pub fn restored(self) -> Self {
        Audio::sane(Some(self.volume), self.muted)
    }

    /// What this (the volume and mute on the control now) is after `cmd`, if the command is about
    /// the volume or the mute; `None` for any other.
    pub fn after(self, cmd: &PlayerCommand) -> Option<Audio> {
        let clamp = |v: f64| {
            if v.is_finite() {
                v.clamp(0.0, CAP)
            } else {
                CAP
            }
        };
        Some(match cmd {
            PlayerCommand::SetVolume(v) => Audio {
                volume: clamp(*v),
                ..self
            },
            PlayerCommand::AdjustVolume(d) => Audio {
                volume: clamp(self.volume + d),
                muted: false,
            },
            PlayerCommand::SetMute(m) => Audio { muted: *m, ..self },
            PlayerCommand::ToggleMute => Audio {
                muted: !self.muted,
                ..self
            },
            _ => return None,
        })
    }
}

static MEMORY: Mutex<Audio> = Mutex::new(Audio {
    volume: CAP,
    muted: false,
});

fn memory() -> std::sync::MutexGuard<'static, Audio> {
    MEMORY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Loads what the settings held, once at start.
pub fn init(volume: Option<f64>, muted: bool) {
    *memory() = Audio::sane(volume, muted);
}

/// What a new player starts with.
pub fn current() -> Audio {
    memory().restored()
}

/// The raw memory (a volume under the floor stays as the person left it).
pub fn raw() -> Audio {
    *memory()
}

pub fn set(audio: Audio) {
    *memory() = audio;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_saved_is_full_volume_and_not_muted() {
        assert_eq!(Audio::sane(None, false), Audio::default());
    }

    #[test]
    fn a_saved_volume_is_kept_between_the_floor_and_the_cap() {
        assert_eq!(Audio::sane(Some(42.0), true).volume, 42.0);
        assert!(Audio::sane(Some(42.0), true).muted);
        assert_eq!(Audio::sane(Some(0.0), false).volume, FLOOR);
        assert_eq!(Audio::sane(Some(3.0), false).volume, FLOOR);
        assert_eq!(Audio::sane(Some(250.0), false).volume, CAP);
        assert_eq!(Audio::sane(Some(-5.0), false).volume, FLOOR);
    }

    #[test]
    fn a_volume_that_is_not_a_number_is_full() {
        assert_eq!(Audio::sane(Some(f64::NAN), false).volume, CAP);
        assert_eq!(Audio::sane(Some(f64::INFINITY), false).volume, CAP);
    }

    #[test]
    fn a_slider_dragged_to_the_bottom_comes_back_audible() {
        let left = Audio {
            volume: 0.0,
            muted: false,
        };
        assert_eq!(left.restored().volume, FLOOR);
    }

    #[test]
    fn volume_commands_change_the_memory() {
        let now = Audio {
            volume: 60.0,
            muted: true,
        };
        let set = now.after(&PlayerCommand::SetVolume(35.0)).unwrap();
        assert_eq!((set.volume, set.muted), (35.0, true));
        // A relative change moves from what the control shows and unmutes, as mpv's side does.
        let up = now.after(&PlayerCommand::AdjustVolume(5.0)).unwrap();
        assert_eq!((up.volume, up.muted), (65.0, false));
        let top = now.after(&PlayerCommand::AdjustVolume(80.0)).unwrap();
        assert_eq!(top.volume, CAP);
        let bottom = now.after(&PlayerCommand::AdjustVolume(-80.0)).unwrap();
        assert_eq!(bottom.volume, 0.0);
    }

    #[test]
    fn mute_commands_change_only_the_mute() {
        let now = Audio {
            volume: 60.0,
            muted: false,
        };
        let muted = now.after(&PlayerCommand::ToggleMute).unwrap();
        assert_eq!((muted.volume, muted.muted), (60.0, true));
        assert!(!muted.after(&PlayerCommand::ToggleMute).unwrap().muted);
        assert!(now.after(&PlayerCommand::SetMute(true)).unwrap().muted);
        assert!(!muted.after(&PlayerCommand::SetMute(false)).unwrap().muted);
    }

    #[test]
    fn other_commands_leave_it_alone() {
        let now = Audio::default();
        assert_eq!(now.after(&PlayerCommand::Pause), None);
        assert_eq!(now.after(&PlayerCommand::SetSpeed(2.0)), None);
    }
}
