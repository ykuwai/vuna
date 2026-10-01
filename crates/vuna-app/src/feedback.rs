//! What full screen shows when the keyboard is used (D-097): one pure gate, used by every place
//! that reveals a bar or shows a cue or a note, so the rule lives in one table.

use serde::{Deserialize, Serialize};

/// Settings → "What full screen shows for keyboard actions".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyFeedback {
    /// Today's behaviour: bars, cues and notes all come up.
    #[default]
    Normal,
    /// The skip cue and short notes still show; the control bar and seek bar do not.
    Quiet,
    /// Nothing at all answers a key (the action still happens).
    None,
}

impl KeyFeedback {
    pub const ALL: [KeyFeedback; 3] = [KeyFeedback::Normal, KeyFeedback::Quiet, KeyFeedback::None];

    /// The number the UI keeps it by (0 Normal, 1 Quiet, 2 None).
    pub fn to_index(self) -> i32 {
        Self::ALL.iter().position(|&l| l == self).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }

    /// The next level, wrapping (the command palette's cycle).
    pub fn next(self) -> Self {
        Self::from_index((self.to_index() + 1) % Self::ALL.len() as i32)
    }
}

/// Where the action that wants to show something came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Input {
    /// A key handled by `keys::handle`.
    Keyboard,
    /// The mouse moved or clicked, or a button was pressed.
    Pointer,
    /// Everything else: the palette, menus, MCP, timers, workers.
    #[default]
    Other,
}

/// What would be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    /// The control bar and the seek bar.
    Bar,
    /// The skip cue at the edge of the video.
    SkipCue,
    /// A short text note over the video or page.
    Note,
    /// The big icon in the middle (play, pause, volume, speed).
    Bezel,
    /// A failure message. Never an answer to a key as such.
    Error,
    /// Something the user asked to see (a command's note from the palette, the settings).
    Requested,
}

/// Whether `kind` may be shown now. Only a keyboard action in full screen is ever held back:
/// Normal holds nothing back, Quiet holds back the bars, None holds back everything but errors
/// and what was asked for.
pub fn feedback_allowed(
    level: KeyFeedback,
    fullscreen: bool,
    input: Input,
    kind: Feedback,
) -> bool {
    if !fullscreen || input != Input::Keyboard {
        return true;
    }
    match (level, kind) {
        (KeyFeedback::Normal, _) => true,
        (_, Feedback::Error | Feedback::Requested) => true,
        (KeyFeedback::Quiet, kind) => kind != Feedback::Bar,
        (KeyFeedback::None, _) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::Feedback::*;
    use super::Input::*;
    use super::KeyFeedback::{self, *};
    use super::*;

    const KINDS: [Feedback; 6] = [Bar, SkipCue, Note, Bezel, Error, Requested];
    const INPUTS: [Input; 3] = [Keyboard, Pointer, Other];

    /// The whole table, written out another way: shown or not for every combination.
    fn expected(level: KeyFeedback, fullscreen: bool, input: Input, kind: Feedback) -> bool {
        let held_back = fullscreen
            && input == Keyboard
            && match level {
                Normal => false,
                Quiet => kind == Bar,
                KeyFeedback::None => !matches!(kind, Error | Requested),
            };
        !held_back
    }

    #[test]
    fn truth_table_is_exhaustive() {
        let mut n = 0;
        for level in KeyFeedback::ALL {
            for fullscreen in [false, true] {
                for input in INPUTS {
                    for kind in KINDS {
                        assert_eq!(
                            feedback_allowed(level, fullscreen, input, kind),
                            expected(level, fullscreen, input, kind),
                            "{level:?} fs={fullscreen} {input:?} {kind:?}"
                        );
                        n += 1;
                    }
                }
            }
        }
        assert_eq!(n, 3 * 2 * 3 * 6);
    }

    #[test]
    fn windowed_and_pointer_are_never_held_back() {
        for level in KeyFeedback::ALL {
            for kind in KINDS {
                for input in INPUTS {
                    assert!(feedback_allowed(level, false, input, kind));
                }
                for input in [Pointer, Other] {
                    assert!(feedback_allowed(level, true, input, kind));
                }
            }
        }
    }

    #[test]
    fn full_screen_keyboard_rows() {
        let row = |level| KINDS.map(|k| feedback_allowed(level, true, Keyboard, k));
        // Bar, SkipCue, Note, Bezel, Error, Requested.
        assert_eq!(row(Normal), [true, true, true, true, true, true]);
        assert_eq!(row(Quiet), [false, true, true, true, true, true]);
        assert_eq!(
            row(KeyFeedback::None),
            [false, false, false, false, true, true]
        );
    }

    #[test]
    fn levels_round_trip_and_cycle() {
        for level in KeyFeedback::ALL {
            assert_eq!(KeyFeedback::from_index(level.to_index()), level);
        }
        assert_eq!(KeyFeedback::from_index(-1), Normal);
        assert_eq!(KeyFeedback::from_index(9), Normal);
        assert_eq!(Normal.next(), Quiet);
        assert_eq!(Quiet.next(), KeyFeedback::None);
        assert_eq!(KeyFeedback::None.next(), Normal);
    }

    #[test]
    fn settings_json_is_backward_compatible() {
        let missing: crate::prefs::Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.key_feedback, Normal);
        let quiet: crate::prefs::Prefs =
            serde_json::from_str(r#"{"key_feedback":"quiet"}"#).unwrap();
        assert_eq!(quiet.key_feedback, Quiet);
        let json = serde_json::to_string(&crate::prefs::Prefs {
            key_feedback: KeyFeedback::None,
            ..Default::default()
        })
        .unwrap();
        assert!(json.contains(r#""key_feedback":"none""#));
    }
}
