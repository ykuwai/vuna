//! A seek must never run a video off its end by accident (D-121). Skimming forward with the
//! arrow keys would otherwise reach the end, let autoplay move on, and leave no way back to the
//! old video's last moments. A seek that would land at or beyond the end stops just before it
//! instead; a deliberate press after a pause (D-130, D-131) goes on to the next video. The pause is
//! one wait counted from the last forward press, so mashing the key starts it over. Pure
//! functions only: the player and the app keep the state.

use crate::seek::SeekTarget;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// How far before the end a seek that would reach it stops, in seconds.
pub const END_MARGIN: f64 = 0.1;

/// Where a held video that ran off its end anyway goes back to, seconds before the end.
pub const RECOVER_MARGIN: f64 = 0.5;

/// Settings, "Stop at the end of a video": how long a held video waits, counted from the last
/// forward press, before a forward key may go on to the next one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndStop {
    /// 2 s.
    #[default]
    Standard,
    /// 4 s.
    Slow,
    /// 1 s.
    Short,
    /// Seeks run into the end like any other position, and autoplay goes on at once.
    Off,
    /// A name this build does not know (a newer vuna wrote it) reads as the default.
    #[serde(other, rename = "unknown")]
    Unknown,
}

/// The wait a forward key must have outlasted, see [`forward_press`]. It is counted from the
/// previous forward press, or from the start of the hold when there was none, so a mashed or
/// held key keeps it going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waits {
    pub wait: Duration,
}

impl EndStop {
    /// The choices in the order Settings lists them: by how long they hold, the shortest first.
    pub const ALL: [EndStop; 4] = [
        EndStop::Off,
        EndStop::Short,
        EndStop::Standard,
        EndStop::Slow,
    ];

    /// What the setting means; an unknown name is the default.
    pub fn resolved(self) -> Self {
        match self {
            EndStop::Unknown => EndStop::Standard,
            other => other,
        }
    }

    /// The number Settings keeps the choice by, see [`EndStop::ALL`].
    pub fn to_index(self) -> i32 {
        let me = self.resolved();
        Self::ALL.iter().position(|&c| c == me).unwrap_or(0) as i32
    }

    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
            .unwrap_or_default()
    }

    /// Whether a seek to the end stops there at all.
    pub fn holds(self) -> bool {
        self.resolved() != EndStop::Off
    }

    /// The waits, or `None` with the setting off.
    pub fn waits(self) -> Option<Waits> {
        let ms = |w| Waits {
            wait: Duration::from_millis(w),
        };
        match self.resolved() {
            EndStop::Standard => Some(ms(2000)),
            EndStop::Slow => Some(ms(4000)),
            EndStop::Short => Some(ms(1000)),
            _ => None,
        }
    }
}

/// Where a seek goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Landing {
    /// Somewhere inside the video.
    Seek(f64),
    /// At or beyond the end: stop here, paused, and wait.
    End(f64),
    /// Nowhere that can be told (the length is unknown): leave the position alone.
    Nowhere,
}

/// Resolves `target` like [`SeekTarget::resolve`], but a landing at or beyond the end (within
/// [`END_MARGIN`]) is reported as [`Landing::End`] with the last moment to stop at. With an
/// unknown `duration` (0, negative or not finite) nothing is clamped at the top. With `stop`
/// false (setting off) the end is an ordinary position, as before D-130.
pub fn land(
    target: SeekTarget,
    position: f64,
    duration: f64,
    chapter_starts: &[f64],
    stop: bool,
) -> Landing {
    let known = duration.is_finite() && duration > 0.0;
    if !known {
        if matches!(target, SeekTarget::Percent(_)) {
            return Landing::Nowhere;
        }
        let raw = target.resolve(position, f64::MAX, chapter_starts);
        return if raw >= f64::MAX || raw.is_nan() {
            Landing::Nowhere
        } else {
            Landing::Seek(raw)
        };
    }
    let resolved = target.resolve(position, duration, chapter_starts);
    let last = (duration - END_MARGIN).max(0.0);
    if stop && resolved >= last {
        Landing::End(last)
    } else {
        Landing::Seek(resolved)
    }
}

/// What a forward-seek key does while the video is held at its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Nothing moves; the wait starts over.
    Hold,
    /// On to the next video.
    Next,
}

/// Which message the held video shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    /// A press now would only hold.
    Wait,
    /// A press now goes on.
    Ready,
}

/// The longest quiet time between two presses of a key that is held down: the delay before the
/// system starts repeating it (a second at most on the usual settings). A press after a longer
/// gap is a new one even when no release was seen, which a window does not always get (an input
/// method can swallow key releases, or focus can move while the key is down).
pub const REPEAT_GAP: Duration = Duration::from_millis(1500);

/// Whether a forward press comes from a key that is still down: it came from the keyboard and
/// either carries the repeat flag or no key has gone up since the press before (`ups` is the
/// window's count of releases, `mark` the count when that press was taken) and that press was
/// less than [`REPEAT_GAP`] ago (`since_prev`). Clicks on the skip buttons are never held.
pub fn key_still_down(
    keyboard: bool,
    repeat: bool,
    ups: i32,
    mark: i32,
    since_prev: Duration,
) -> bool {
    keyboard && (repeat || (ups == mark && since_prev < REPEAT_GAP))
}

/// `since_press` is the time since the last forward press (since the hold began when there was
/// none). `held` is true when the key has not gone up since the press before (a key-repeat event,
/// or a platform that does not flag repeats). Only a press the key was let go for moves on, and
/// only once the whole wait has passed since the press before: every press that does not go on
/// starts the wait over, so mashing or holding the key never goes on however long it lasts.
pub fn forward_press(waits: Waits, since_press: Duration, held: bool) -> Press {
    if !held && since_press >= waits.wait {
        Press::Next
    } else {
        Press::Hold
    }
}

/// The message for a held video, with the same wait a press is judged by.
pub fn hint(waits: Waits, since_press: Duration) -> Hint {
    match forward_press(waits, since_press, false) {
        Press::Next => Hint::Ready,
        Press::Hold => Hint::Wait,
    }
}

/// The meter beside the hold hint: it starts full and runs down to nothing over the wait, and
/// every press that only holds fills it again. `total_ms` is the whole wait and `offset_ms` how
/// much of it has already run when the meter is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    pub total_ms: i32,
    pub offset_ms: i32,
}

/// The meter for a held video: none with the setting off (`waits` is `None`) or when there is no
/// next video to wait for. It runs for exactly `waits.wait` since the last press, and is empty
/// after that, which is when a press goes on.
pub fn ring(waits: Option<Waits>, since_press: Duration, has_next: bool) -> Option<Ring> {
    let waits = waits.filter(|_| has_next)?;
    let ms = |d: Duration| i32::try_from(d.as_millis()).unwrap_or(i32::MAX);
    Some(Ring {
        total_ms: ms(waits.wait),
        offset_ms: ms(since_press).min(ms(waits.wait)),
    })
}

#[cfg(test)]
mod tests;
