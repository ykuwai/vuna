//! What vuna remembers about a video, keyed by its [`MediaId`]: resume position and bookmarks.
//! Stored by `vuna-library`, shown by the app, exposed over MCP.

use crate::media::MediaId;
use serde::{Deserialize, Serialize};

/// Where a bookmark came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookmarkKind {
    /// Added by the user (`b`, right-click, MCP).
    #[default]
    User,
    /// Found by automatic scene detection ("create chapters").
    Scene,
}

/// A chapter the library stores: one the user added, moved or named, or one found by scene
/// detection. (Named "bookmark" for historical reasons; a *favorite scene* is a
/// [`FavoriteScene`], a different thing.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    /// Database id.
    pub id: i64,
    pub media: MediaId,
    /// Seconds from the start.
    pub time: f64,
    pub title: Option<String>,
    pub note: Option<String>,
    /// Unix time in seconds.
    pub created_at: i64,
    #[serde(default)]
    pub kind: BookmarkKind,
    /// Always false. Chapters used to be starred in the chapter list; stars became the separate
    /// list of [`FavoriteScene`]s and the old ones were moved there.
    #[serde(default)]
    pub favorite: bool,
}

/// A scene the user likes: a moment in a video that is marked on the seek bar and listed apart
/// from the chapters. It never splits the seek bar and chapter jumps skip it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FavoriteScene {
    /// Database id.
    pub id: i64,
    pub media: MediaId,
    /// Seconds from the start.
    pub time: f64,
    pub title: Option<String>,
    pub note: Option<String>,
    /// Unix time in seconds.
    pub created_at: i64,
}

/// Where the user left off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackRecord {
    pub media: MediaId,
    /// Seconds.
    pub position: f64,
    /// Seconds, if known when the position was saved.
    pub duration: Option<f64>,
    /// Unix time in seconds.
    pub updated_at: i64,
    pub play_count: u32,
}

/// Below this fraction of its length a video counts as not started (D-013's lower bound).
pub const STARTED_FRACTION: f64 = 0.03;
/// Past this fraction of its length a video counts as watched to the end: the upper end of the
/// range where "continue watching" offers to resume (D-013).
pub const FINISHED_FRACTION: f64 = 0.95;

/// Resume only in the middle of a video that is long enough to be worth it (D-013):
/// at least 60 s long, and the saved position between 3% and 95% of the duration.
pub fn resume_position(record: &PlaybackRecord) -> Option<f64> {
    const MIN_DURATION: f64 = 60.0;
    let duration = record.duration?;
    let fraction = record.position / duration;
    (duration >= MIN_DURATION && (STARTED_FRACTION..=FINISHED_FRACTION).contains(&fraction))
        .then_some(record.position)
}

/// Settings, Playback, "When a video has a saved position": what opening it does. (A build
/// before the cue moved to the corner also knew "ask"; that name now reads as the default, as
/// any unknown one does.)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResumeMode {
    /// Starts at the saved position (the default).
    #[default]
    Continue,
    /// Starts from the beginning.
    Beginning,
    /// A name this build does not know (a newer vuna wrote it) reads as the default.
    #[serde(other, rename = "unknown")]
    Unknown,
}

/// The note shown at the corner when a video with a saved position opened, and what it offers
/// instead. The number is the saved position, seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResumeCue {
    /// It started at the position: "Continued from 12:34", with "Start over".
    Continued(f64),
    /// It started from the beginning: "Playing from the beginning", with "Continue from 12:34".
    Beginning(f64),
}

/// Where a video opened without an explicit start begins, and what the corner says about it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResumePlan {
    /// Seconds; `None` starts from the beginning.
    pub start: Option<f64>,
    /// Set whenever the video has a saved position, whichever way it starts.
    pub cue: Option<ResumeCue>,
}

impl ResumeMode {
    /// The choices in the order Settings lists them.
    pub const ALL: [ResumeMode; 2] = [ResumeMode::Continue, ResumeMode::Beginning];

    /// What the setting means; an unknown name is the default.
    pub fn resolved(self) -> Self {
        match self {
            ResumeMode::Unknown => ResumeMode::Continue,
            other => other,
        }
    }

    /// The number Settings keeps the choice by, see [`ResumeMode::ALL`].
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

    /// The one place that decides where a video with no explicit start begins: the saved
    /// position when [`resume_position`] allows it and the setting does not say otherwise.
    pub fn plan(self, record: Option<&PlaybackRecord>) -> ResumePlan {
        let Some(at) = record.and_then(resume_position) else {
            return ResumePlan {
                start: None,
                cue: None,
            };
        };
        match self.resolved() {
            ResumeMode::Beginning => ResumePlan {
                start: None,
                cue: Some(ResumeCue::Beginning(at)),
            },
            _ => ResumePlan {
                start: Some(at),
                cue: Some(ResumeCue::Continued(at)),
            },
        }
    }
}

/// What a file of audio is, for where it starts (D-083).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRole {
    /// A song: played again, it starts over.
    Music,
    /// A podcast, an audiobook, a talk: it goes on where it stopped.
    Spoken,
}

/// Spoken audio stopped within this many seconds of its start begins from the start.
pub const SPOKEN_RESUME_MIN: f64 = 5.0;
/// Spoken audio stopped within this many seconds of its end was heard to the end: it starts
/// over.
pub const SPOKEN_FINISHED_WITHIN: f64 = 15.0;

/// How far a podcast episode or an audiobook was heard, by the rule it is resumed by: the
/// Music page's Continue and "Played" say what an open will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpokenProgress {
    /// Never opened, or stopped in its first [`SPOKEN_RESUME_MIN`] seconds: plays from the start.
    NotStarted,
    /// Goes on where it stopped.
    InProgress,
    /// Heard to within [`SPOKEN_FINISHED_WITHIN`] seconds of its end: plays from the start.
    Finished,
}

/// See [`SpokenProgress`]. `position` is where it was left (0 when never opened), `duration`
/// its length when known.
pub fn spoken_progress(position: f64, duration: Option<f64>) -> SpokenProgress {
    if !position.is_finite() || position <= 0.0 {
        return SpokenProgress::NotStarted;
    }
    if duration.is_some_and(|d| d > 0.0 && position >= d - SPOKEN_FINISHED_WITHIN) {
        return SpokenProgress::Finished;
    }
    if position >= SPOKEN_RESUME_MIN {
        SpokenProgress::InProgress
    } else {
        SpokenProgress::NotStarted
    }
}

/// The one place that decides where audio opened without an explicit start begins, in place of
/// [`ResumeMode::plan`] and the video rule of [`resume_position`]: music always starts at 0
/// and says nothing, and spoken audio always goes on where it stopped (whatever the setting
/// and however long the file), with the corner saying so, unless it was stopped in its first
/// seconds or heard to its end.
pub fn audio_plan(role: AudioRole, record: Option<&PlaybackRecord>) -> ResumePlan {
    let start = match (role, record) {
        (AudioRole::Spoken, Some(r)) => (spoken_progress(r.position, r.duration)
            == SpokenProgress::InProgress)
            .then_some(r.position),
        _ => None,
    };
    ResumePlan {
        start,
        cue: start.map(ResumeCue::Continued),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_starts_over_and_spoken_audio_goes_on() {
        let none = ResumePlan {
            start: None,
            cue: None,
        };
        let at = |p: f64| ResumePlan {
            start: Some(p),
            cue: Some(ResumeCue::Continued(p)),
        };
        // Music: never resumed, wherever it was left.
        assert_eq!(audio_plan(AudioRole::Music, None), none);
        assert_eq!(
            audio_plan(AudioRole::Music, Some(&rec(120.0, Some(240.0)))),
            none
        );
        // Spoken audio: resumed even where the video rule would not (short, early, late).
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(30.0, Some(40.0)))),
            none,
            "within the last seconds it was heard to the end"
        );
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(30.0, Some(3600.0)))),
            at(30.0)
        );
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(3500.0, Some(3600.0)))),
            at(3500.0)
        );
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(20.0, Some(50.0)))),
            at(20.0)
        );
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(90.0, None))),
            at(90.0)
        );
        // Stopped in the first seconds, or at the end: from the start.
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(3.0, Some(3600.0)))),
            none
        );
        assert_eq!(
            audio_plan(AudioRole::Spoken, Some(&rec(3590.0, Some(3600.0)))),
            none
        );
        assert_eq!(audio_plan(AudioRole::Spoken, None), none);
    }

    #[test]
    fn what_the_podcasts_view_says_is_what_an_open_does() {
        use SpokenProgress::*;
        let p = |pos: f64, d: Option<f64>| spoken_progress(pos, d);
        assert_eq!(p(0.0, Some(3600.0)), NotStarted);
        assert_eq!(p(2.0, Some(3600.0)), NotStarted);
        assert_eq!(p(f64::NAN, Some(3600.0)), NotStarted);
        assert_eq!(p(30.0, Some(3600.0)), InProgress);
        assert_eq!(p(90.0, None), InProgress);
        // A long book with a minute left is still going on; the last seconds are the end.
        assert_eq!(p(3540.0, Some(3600.0)), InProgress);
        assert_eq!(p(3590.0, Some(3600.0)), Finished);
        // Heard to the end (the position saved at the end is the length).
        assert_eq!(p(3600.0, Some(3600.0)), Finished);
        assert_eq!(p(290.0, Some(300.0)), Finished);
        for (pos, d) in [
            (2.0, 3600.0),
            (30.0, 3600.0),
            (3590.0, 3600.0),
            (290.0, 300.0),
        ] {
            let resumes = audio_plan(AudioRole::Spoken, Some(&rec(pos, Some(d)))).start;
            assert_eq!(resumes.is_some(), p(pos, Some(d)) == InProgress);
        }
    }

    fn rec(position: f64, duration: Option<f64>) -> PlaybackRecord {
        PlaybackRecord {
            media: MediaId::v1(1, 1),
            position,
            duration,
            updated_at: 0,
            play_count: 1,
        }
    }

    #[test]
    fn resume_rule() {
        assert_eq!(resume_position(&rec(600.0, Some(3600.0))), Some(600.0));
        assert_eq!(resume_position(&rec(30.0, Some(3600.0))), None); // < 3%
        assert_eq!(resume_position(&rec(3500.0, Some(3600.0))), None); // > 95%
        assert_eq!(resume_position(&rec(20.0, Some(40.0))), None); // too short
        assert_eq!(resume_position(&rec(600.0, None)), None);
    }

    #[test]
    fn the_setting_decides_where_an_unforced_open_begins() {
        let saved = rec(600.0, Some(3600.0));
        let cont = ResumePlan {
            start: Some(600.0),
            cue: Some(ResumeCue::Continued(600.0)),
        };
        let beginning = ResumePlan {
            start: None,
            cue: Some(ResumeCue::Beginning(600.0)),
        };
        let none = ResumePlan {
            start: None,
            cue: None,
        };
        assert_eq!(ResumeMode::Continue.plan(Some(&saved)), cont);
        assert_eq!(ResumeMode::Beginning.plan(Some(&saved)), beginning);
        assert_eq!(ResumeMode::Unknown.plan(Some(&saved)), cont);
        // No record, or one the rule does not resume: every mode starts at the beginning
        // and says nothing.
        for mode in [ResumeMode::Continue, ResumeMode::Beginning] {
            assert_eq!(mode.plan(None), none);
            assert_eq!(mode.plan(Some(&rec(30.0, Some(3600.0)))), none);
            assert_eq!(mode.plan(Some(&rec(3500.0, Some(3600.0)))), none);
            assert_eq!(mode.plan(Some(&rec(0.0, Some(3600.0)))), none);
            assert_eq!(mode.plan(Some(&rec(30.0, Some(40.0)))), none);
        }
    }

    #[test]
    fn the_resume_choice_is_kept_by_index_and_name() {
        for (i, m) in ResumeMode::ALL.iter().enumerate() {
            assert_eq!(ResumeMode::from_index(i as i32), *m);
            assert_eq!(m.to_index(), i as i32);
        }
        assert_eq!(ResumeMode::from_index(-1), ResumeMode::Continue);
        assert_eq!(ResumeMode::from_index(9), ResumeMode::Continue);
        assert_eq!(ResumeMode::Unknown.to_index(), 0);
        let parse = |s: &str| serde_json::from_str::<ResumeMode>(s).unwrap();
        assert_eq!(
            parse("\"ask\"").resolved(),
            ResumeMode::Continue,
            "the old name"
        );
        assert_eq!(parse("\"beginning\""), ResumeMode::Beginning);
        assert_eq!(parse("\"someday\"").resolved(), ResumeMode::Continue);
    }
}
