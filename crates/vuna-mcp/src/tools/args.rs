//! The arguments of each tool: what the model sends, and the schema it reads.

use crate::{SearchOptions, SearchSort, SongScope, WatchState};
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

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct PlayPageOpenArgs {
    #[schemars(
        description = "Absolute path of a video, a photo or a song to open on the play page of \
        the browse tab in front (a page of its history: navigate_back returns to the page it was \
        opened from). A video or a photo goes through the files of its folder; a song through \
        the songs of its folder."
    )]
    pub(super) path: String,
    #[schemars(
        description = "Where a video or a song starts, from the beginning: `12:34`, `1:02:03`, \
        `90s`. Omit to resume where the user left off."
    )]
    pub(super) start: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct TagPageArgs {
    #[schemars(description = "The tag, with or without `#`, e.g. `travel`.")]
    pub(super) tag: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct RenameFileArgs {
    #[schemars(description = "Absolute path of the video, photo or song to rename.")]
    pub(super) path: String,
    #[schemars(
        description = "The new name without the extension, e.g. `Summit at dawn`: the file keeps \
        its extension and its folder. No `/` or `:`."
    )]
    pub(super) name: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct EditSongTagsArgs {
    #[schemars(description = "Absolute path of the song (an audio file) whose tags to change.")]
    pub(super) path: String,
    #[schemars(description = "The title. Omit to keep it, \"\" to take it away.")]
    pub(super) title: Option<String>,
    #[schemars(description = "The artist. Omit to keep it, \"\" to take it away.")]
    pub(super) artist: Option<String>,
    #[schemars(description = "The album. Omit to keep it, \"\" to take it away.")]
    pub(super) album: Option<String>,
    #[schemars(description = "The album artist. Omit to keep it, \"\" to take it away.")]
    pub(super) album_artist: Option<String>,
    #[schemars(
        description = "The track number, a whole number from 1 (`\"3\"` or `3`). Omit to keep \
        it, \"\" to take it away."
    )]
    pub(super) track: Option<serde_json::Value>,
    #[schemars(description = "The year, e.g. `1999`. Omit to keep it, \"\" to take it away.")]
    pub(super) year: Option<serde_json::Value>,
    #[schemars(description = "The genre. Omit to keep it, \"\" to take it away.")]
    pub(super) genre: Option<String>,
    #[schemars(
        description = "Absolute path of a JPEG or PNG picture that becomes the song's front \
        cover. Omit to keep the cover."
    )]
    pub(super) cover: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct TagsPageArgs {
    #[schemars(
        description = "Narrow the list to the tags whose name holds this text (case and width \
        do not matter). Omit to keep the page's filter; pass \"\" to clear it."
    )]
    pub(super) filter: Option<String>,
    #[schemars(
        description = "The order: `used` (most files first, the default), `name`, or `recent` \
        (the tag put on a file most recently first). Omit to keep the page's order."
    )]
    pub(super) sort: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct NavArgs {
    #[schemars(description = "Go forward instead of back (the Forward button).")]
    pub(super) forward: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct ViewArgs {
    #[schemars(
        description = "`picture_in_picture` (Ctrl+Shift+P: on a play page the video goes into \
        the mini player, as with the I key; a video in full screen or in a tab of its own turns \
        the window small, or back), `fullscreen` (F), `photo_fit` (the whole photo) or \
        `photo_fill` (the photo fills the viewer), `theater` (T: the player on the play page in \
        front takes the page's width, its column beside the description under it, or back; \
        kept in the settings), `tab` (the video on the play page moves into a tab of its own, \
        from where it is, as Enter) or `page` (the video of the tab in front goes back to the \
        play page, from where it is, and the tab closes; not while the editor is open)."
    )]
    pub(super) action: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct MiniArgs {
    #[schemars(description = "Close the mini player instead of toggling it.")]
    pub(super) close: Option<bool>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct EditOpenArgs {
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
    #[schemars(
        description = "Absolute path of a song, podcast or audiobook to trim (a `path` from         search_music). It opens in a tab of its own with the editor, and the music pauses. Omit         to edit the video in front, or, while a page is in front, the song the music player has."
    )]
    pub(super) path: Option<String>,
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
        description = "Absolute path of a local video or audio file, for example a `path` \
        returned by search_library or search_music."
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

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct MusicSearchArgs {
    #[schemars(
        description = "Words to look for in the title, artist, album and file name, e.g. \
        `beatles` or `abbey road`. Omit it, or leave it empty, to list the songs from the start \
        (by artist, album and track)."
    )]
    pub(super) query: Option<String>,
    #[schemars(description = song_scope_description())]
    pub(super) scope: Option<String>,
    #[schemars(description = "Maximum number of results, 1 to 100. Default 20.")]
    pub(super) limit: Option<u32>,
}

fn song_scope_description() -> String {
    format!(
        "What to look in: {}. Default `music`.",
        one_of(SongScope::ALL.map(|s| {
            let note = match s {
                SongScope::Music => " (songs)",
                SongScope::Spoken => " (podcasts and audiobooks)",
                SongScope::All => " (both)",
            };
            format!("`{}`{note}", s.as_str())
        }))
    )
}

impl MusicSearchArgs {
    /// The scope asked for, checked.
    pub(super) fn scope(&self) -> Result<SongScope, String> {
        Ok(
            checked("scope", &self.scope, SongScope::ALL.map(SongScope::as_str))?
                .unwrap_or_default(),
        )
    }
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

// ---- the video editor ----

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditRange {
    #[schemars(description = "Start of the range, seconds from the start of the video.")]
    pub(super) start: f64,
    #[schemars(description = "End of the range, seconds from the start of the video.")]
    pub(super) end: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditCutArgs {
    #[schemars(
        description = "The ranges to cut out of the video, in seconds. Each is removed from the \
        result (the video file itself is not changed until `edit_export`)."
    )]
    pub(super) ranges: Vec<EditRange>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditKeepArgs {
    #[schemars(description = "Start of the part to keep, seconds from the start of the video.")]
    pub(super) start: f64,
    #[schemars(description = "End of the part to keep, seconds from the start of the video.")]
    pub(super) end: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditSplitArgs {
    #[schemars(description = "Where to split the video into two parts, seconds from its start.")]
    pub(super) time: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditTransitionArgs {
    #[schemars(
        description = "The effect at every join of kept parts: `none`, `fade` (cross dissolve), \
        `fade_black`, `fade_white`, `wipe_left`, `wipe_right`, `slide_left`, `slide_right`, \
        `circle`, `vertical_open`, `zoom_in`, `pixelize` or `radial`."
    )]
    pub(super) kind: String,
    #[schemars(
        description = "How long it lasts, seconds (0.1 to 5; 0.6 when never set). Each join makes the \
        result this much shorter; a part shorter than twice this gets a shorter effect."
    )]
    pub(super) seconds: Option<f64>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditSoundArgs {
    #[schemars(
        description = "Whose sound: `original` (the video's own sound) or the id of a clip \
        (recorded or dropped sound; ids are in `edit_status`)."
    )]
    pub(super) target: String,
    #[schemars(
        description = "Volume change in dB: 0 is the sound as it is, -6 half as loud, +6 twice. From -60 (silent) to +24."
    )]
    pub(super) volume_db: Option<f64>,
    #[schemars(description = "true to mute it, false to turn it on again.")]
    pub(super) muted: Option<bool>,
    #[schemars(
        description = "Fade in, seconds (0 to 60; 0 takes it away): the sound rises from silence. \
        For `original` it is at the start of the result, wherever the cuts put it; for a clip, at \
        the start of the clip."
    )]
    pub(super) fade_in: Option<f64>,
    #[schemars(
        description = "Fade out, seconds (0 to 60): the sound falls to silence at the end of the result (`original`) or of the clip."
    )]
    pub(super) fade_out: Option<f64>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct CompressorArgs {
    #[schemars(
        description = "A ready-made setting: `gentle` (light, safe for any speech), `voice` (the \
        usual choice for a voice), `lecture` (a steady level for phones and cars), `strong` \
        (very even: two speakers of different loudness, a noisy room) or `peaks_only` (only keeps \
        peaks from going over). The numbers below, when given, change it."
    )]
    pub(super) preset: Option<String>,
    #[schemars(description = "Above this level (dBFS, -50 to -3) the sound is turned down.")]
    pub(super) threshold_db: Option<f64>,
    #[schemars(
        description = "How much (1 to 20): 3 means 3 dB over the threshold comes out 1 dB over."
    )]
    pub(super) ratio: Option<f64>,
    #[schemars(description = "How fast it reacts to a loud part, milliseconds (1 to 200).")]
    pub(super) attack_ms: Option<f64>,
    #[schemars(description = "How fast it lets go, milliseconds (20 to 1000).")]
    pub(super) release_ms: Option<f64>,
    #[schemars(description = "Level added back after, dB (0 to 24).")]
    pub(super) makeup_db: Option<f64>,
    #[schemars(description = "Keep peaks under -1 dBFS after the compressor.")]
    pub(super) limiter: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct NoiseArgs {
    #[schemars(description = "How much quieter the noise is made, dB (3 to 40). Default 12.")]
    pub(super) amount_db: Option<f64>,
    #[schemars(
        description = "How loud the noise is, dBFS (-80 to -20). Omit to let vuna measure it on \
        the quietest steady stretch of the sound."
    )]
    pub(super) floor_db: Option<f64>,
    #[schemars(description = "Follow noise that changes (a fan that starts, a window opened).")]
    pub(super) follow: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct PlosiveArgs {
    #[schemars(
        description = "How sure the search is before it marks one, 0 to 1 (default 0.5). Higher finds fainter ones."
    )]
    pub(super) sensitivity: Option<f64>,
    #[schemars(
        description = "The low sound below this is turned down inside a plosive, Hz (60 to 300, default 150)."
    )]
    pub(super) cutoff_hz: Option<f64>,
    #[schemars(description = "By how much, dB (6 to 40, default 24).")]
    pub(super) depth_db: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditSoundFixArgs {
    #[schemars(
        description = "Whose sound: `original` (the video's own) or a clip id from `edit_status`."
    )]
    pub(super) target: String,
    #[schemars(
        description = "Turn the compressor on (or change it): evens out loud and soft parts."
    )]
    pub(super) compressor: Option<CompressorArgs>,
    #[schemars(
        description = "Turn noise reduction on (or change it): takes out steady hiss (white noise)."
    )]
    pub(super) noise: Option<NoiseArgs>,
    #[schemars(
        description = "Turn plosive repair on (or change it): turns down the low thump of \
        breath on the microphone where it is found automatically."
    )]
    pub(super) plosives: Option<PlosiveArgs>,
    #[schemars(
        description = "true to repair clipped (flattened) peaks where they are found automatically."
    )]
    pub(super) clipping: Option<bool>,
    #[schemars(
        description = "Fixes to turn off: any of `compressor`, `noise`, `plosives`, `clipping`."
    )]
    pub(super) off: Option<Vec<String>>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditMaskArgs {
    #[schemars(description = "When the mask starts, seconds from the start of the video.")]
    pub(super) start: f64,
    #[schemars(description = "When the mask ends, seconds from the start of the video.")]
    pub(super) end: f64,
    #[schemars(
        description = "Left edge of the covered part, as a fraction of the picture's width (0 to 1)."
    )]
    pub(super) x: f64,
    #[schemars(description = "Top edge, as a fraction of the picture's height (0 to 1).")]
    pub(super) y: f64,
    #[schemars(description = "Width, as a fraction of the picture's width (0 to 1).")]
    pub(super) width: f64,
    #[schemars(description = "Height, as a fraction of the picture's height (0 to 1).")]
    pub(super) height: f64,
    #[schemars(description = "`mosaic` (default) or `blur`: hides what is in the rectangle.")]
    pub(super) kind: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditSpeedArgs {
    #[schemars(description = "Start of the part, seconds from the start of the video.")]
    pub(super) start: f64,
    #[schemars(description = "End of the part, seconds from the start of the video.")]
    pub(super) end: f64,
    #[schemars(
        description = "How fast it is played: 2 is twice as fast, 4 four times (0.25 to 8; 0.5 is \
        slow motion), 1 puts the part back to normal. The sound keeps its pitch."
    )]
    pub(super) factor: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct EditExportArgs {
    #[schemars(
        description = "The picture's quality: `as_is` (the default: copied when it can be, \
        fast), `high` (made again, close to the original), `standard` (about half the size) or \
        `small`. Anything but `as_is` makes the whole video again, which takes longer."
    )]
    pub(super) quality: Option<String>,
    #[schemars(
        description = "Scale the picture down to this height in pixels (1080, 720, 480...) when \
        it is taller; omit to keep its size. Makes the whole video again."
    )]
    pub(super) max_height: Option<u32>,
    #[schemars(
        description = "The name of the new file without its extension. Omit for the usual name \
        (the original's with `_cut` added). Nothing is ever overwritten: a taken name gets a number."
    )]
    pub(super) name: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

pub(super) const FILE_PATH_DESCRIPTION: &str = "Absolute path of a local video, photo or audio \
file (a `path` from search_library, search_music, list_tagged_files or get_status). Omit to use \
the file of the tab (`tab`, else the active one).";

/// A file named by its path, or the file of a tab.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct FileArgs {
    #[schemars(description = FILE_PATH_DESCRIPTION)]
    pub(super) path: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SetMemoArgs {
    #[schemars(
        description = "The whole memo (it replaces the old one). Lines that start with a time \
        such as `0:00 Intro` or `1:02:03 - Part 2` become links, and two or more of them become \
        the file's chapters. An empty text deletes the memo."
    )]
    pub(super) text: String,
    #[schemars(description = FILE_PATH_DESCRIPTION)]
    pub(super) path: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct TagsArgs {
    #[schemars(
        description = "Tag names, with or without `#`, e.g. [\"travel\", \"#京都\"]. Case and \
        full-width letters do not matter: `Travel` and `ｔｒａｖｅｌ` are the tag `travel`."
    )]
    pub(super) tags: Vec<String>,
    #[schemars(description = FILE_PATH_DESCRIPTION)]
    pub(super) path: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct TaggedFilesArgs {
    #[schemars(description = "The tag, with or without `#`, e.g. `travel`.")]
    pub(super) tag: String,
    #[schemars(description = "Maximum number of results, 1 to 100. Default 20.")]
    pub(super) limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct MakeSubtitlesArgs {
    #[schemars(
        description = "`apple` (macOS's own on-device recognition, nothing to download) or \
        `whisper` (whisper.cpp with a downloaded model). Omit to use the one chosen in vuna's \
        settings. The choice is remembered."
    )]
    pub(super) engine: Option<String>,
    #[schemars(
        description = "The Whisper model id (see subtitles_status `models`), such as \
        `small-q5_1`, `large-v3-turbo-q5_0` or `kotoba-v2.0-q5_0` (Japanese only). Remembered."
    )]
    pub(super) model: Option<String>,
    #[schemars(description = "`ja`, `en` or `auto`. Remembered.")]
    pub(super) language: Option<String>,
    #[schemars(
        description = "Allow downloading the Whisper model from Hugging Face first when it is \
        not on this computer yet (it can be large). Default false: the call is refused instead."
    )]
    pub(super) download: Option<bool>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ExportSubtitlesArgs {
    #[schemars(
        description = "The video whose subtitles to export. Omit for the video in front (or \
        `tab`). An open video exports the subtitle track it shows (else the one vuna made, else \
        its first); a video that is not open exports the subtitles vuna made for it, else a \
        subtitle file beside it named after it, else its first subtitle stream."
    )]
    pub(super) path: Option<String>,
    #[schemars(
        description = "`srt` (SubRip, the default), `vtt` (WebVTT) or `txt` (the text alone, \
        without times)."
    )]
    pub(super) format: Option<String>,
    #[schemars(
        description = "Where to write the file: a full path ending in .srt, .vtt or .txt (the \
        format follows the extension). Default: next to the video, named after it with \
        the format's extension (`movie.srt`). A `.srt` beside the video with its name is loaded \
        by players as one more subtitle track."
    )]
    pub(super) dest: Option<String>,
    #[schemars(description = "Replace the file at `dest` if it is there. Default false.")]
    pub(super) overwrite: Option<bool>,
    #[schemars(description = TAB_DESCRIPTION)]
    pub(super) tab: Option<TabId>,
}
