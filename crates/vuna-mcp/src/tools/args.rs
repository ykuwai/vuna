//! The arguments of each tool: what the model sends, and the schema it reads.

use crate::{SearchOptions, SearchSort, WatchState};
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::PathBuf;
use vuna_core::TabId;

pub(super) const TAB_DESCRIPTION: &str = "Tab id from get_status. Omit to use the active tab (the visible \
tab of the most recently used window).";

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct TabArgs {
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SeekArgs {
    /// Where to go.
    #[schemars(
        description = "Where to seek: an absolute time `12:34`, `1:02:03` or `90` / `90s` \
        (seconds from the start); a relative time `+30s`, `-10`, `-1:00` (from the current \
        position); or a percentage of the duration such as `50%`."
    )]
    pub(super) time: String,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SpeedArgs {
    #[schemars(
        description = "Playback speed multiplier, 1.0 = normal. The player's menu offers 0.25, \
        0.5, 0.75, 1, 1.25, 1.5, 1.75 and 2; any value from 0.1 to 4 is accepted."
    )]
    pub(super) speed: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct VolumeArgs {
    #[schemars(description = "Volume in percent, from 0 to 100.")]
    pub(super) volume: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct MuteArgs {
    #[schemars(description = "true to mute the sound, false to unmute.")]
    pub(super) muted: bool,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SubtitleArgs {
    #[schemars(
        description = "true to show subtitles, false to hide them. Hiding keeps the selected \
        track, so showing them again restores it."
    )]
    pub(super) enabled: bool,
    #[schemars(
        description = "Only with enabled=true: pick the first subtitle track in this language \
        (ISO 639 code such as `en`, `eng`, `ja`, `jpn`). Omit both language and track_id to \
        keep the current track."
    )]
    pub(super) language: Option<String>,
    #[schemars(
        description = "Only with enabled=true: pick this subtitle track id (from get_status \
        `subtitle_tracks`). Do not combine with language."
    )]
    pub(super) track_id: Option<i64>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct AudioArgs {
    #[schemars(
        description = "Pick the first audio track in this language (ISO 639 code such as `en`, \
        `eng`, `ja`, `jpn`). Give either language or track_id."
    )]
    pub(super) language: Option<String>,
    #[schemars(
        description = "Pick this audio track id (from get_status `audio_tracks`). Give either \
        language or track_id."
    )]
    pub(super) track_id: Option<i64>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct OpenArgs {
    #[schemars(
        description = "Absolute path of a local video file, for example a `path` returned by \
        search_library."
    )]
    pub(super) path: String,
    #[schemars(
        description = "Optional start time from the beginning: `12:34`, `1:02:03` or `90s`. \
        Omit to resume where the user left off (if vuna remembers a position) or start at the \
        beginning."
    )]
    pub(super) start: Option<String>,
    #[schemars(
        description = "Tab to open the video in, replacing what it shows. Omit to use the \
        active tab."
    )]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct AddBookmarkArgs {
    #[schemars(
        description = "Where to put the bookmark: `12:34`, `1:02:03`, `90s`, relative to the \
        current position (`-5s`), or `50%`. Omit to bookmark the current position."
    )]
    pub(super) time: Option<String>,
    #[schemars(description = "Optional short label shown on the seek bar.")]
    pub(super) title: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SearchArgs {
    #[schemars(
        description = "Words to look for in file names, folder names and bookmark notes, e.g. \
        `travel 2023`."
    )]
    pub(super) query: String,
    #[schemars(description = "Maximum number of results, 1 to 100. Default 20.")]
    pub(super) limit: Option<u32>,
    #[schemars(
        description = "Only videos at least this long, in seconds. Videos whose length vuna \
        does not know yet (never opened) are left out."
    )]
    pub(super) min_duration_sec: Option<u32>,
    #[schemars(description = "Only videos at most this long, in seconds.")]
    pub(super) max_duration_sec: Option<u32>,
    #[schemars(description = "Only videos inside this folder (an absolute path), or below it.")]
    pub(super) folder: Option<String>,
    #[schemars(description = watch_state_description())]
    pub(super) watch_state: Option<String>,
    #[schemars(description = "true: only the user's favorites.")]
    pub(super) favorite: Option<bool>,
    #[schemars(description = sort_description())]
    pub(super) sort: Option<String>,
}

/// "`a`, `b` or `c`".
fn one_of(values: impl IntoIterator<Item = String>) -> String {
    let mut values: Vec<String> = values.into_iter().collect();
    let last = values.pop().unwrap_or_default();
    if values.is_empty() {
        last
    } else {
        format!("{} or {last}", values.join(", "))
    }
}

fn watch_state_description() -> String {
    format!(
        "Only videos in this state: {}.",
        one_of(WatchState::ALL.map(|s| format!("`{}`", s.as_str())))
    )
}

fn sort_description() -> String {
    let named = SearchSort::ALL.map(|s| {
        let note = match s {
            SearchSort::Relevance => " (default, newest opened first)",
            SearchSort::Modified => " (file date)",
            SearchSort::Largest => " (file size)",
            _ => "",
        };
        format!("`{}`{note}", s.as_str())
    });
    format!(
        "Order of the results: {}. Videos with an unknown value come last.",
        one_of(named)
    )
}

/// The value of a text argument as one of the enum's values, or the error the model reads.
fn checked<T: std::str::FromStr>(
    name: &str,
    value: &Option<String>,
    allowed: impl IntoIterator<Item = &'static str>,
) -> Result<Option<T>, String> {
    match value {
        None => Ok(None),
        Some(v) => v.parse().map(Some).map_err(|_| {
            format!(
                "{name} must be one of {}, not `{v}`",
                allowed.into_iter().collect::<Vec<_>>().join(", ")
            )
        }),
    }
}

impl SearchArgs {
    /// The narrowing and ordering asked for, checked.
    pub(super) fn options(&self) -> Result<SearchOptions, String> {
        if let (Some(min), Some(max)) = (self.min_duration_sec, self.max_duration_sec)
            && min > max
        {
            return Err("min_duration_sec must not be greater than max_duration_sec".into());
        }
        let folder = match self.folder.as_deref().map(str::trim) {
            Some("") => return Err("folder must not be empty".into()),
            Some(f) => Some(PathBuf::from(f)),
            None => None,
        };
        Ok(SearchOptions {
            min_duration_sec: self.min_duration_sec,
            max_duration_sec: self.max_duration_sec,
            folder,
            watch_state: checked(
                "watch_state",
                &self.watch_state,
                WatchState::ALL.map(WatchState::as_str),
            )?,
            favorite: self.favorite.unwrap_or(false),
            sort: checked("sort", &self.sort, SearchSort::ALL.map(SearchSort::as_str))?,
        })
    }
}
