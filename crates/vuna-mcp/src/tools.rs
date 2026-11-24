//! The MCP tools. Each tool validates its arguments, turns them into `Host` calls and answers with
//! a short JSON text. Failures (bad arguments, errors from the app) become tool errors
//! (`isError: true`) so the model can read the message and try again.

mod args;
mod json;

use crate::Host;
use args::{
    AddBookmarkArgs, AudioArgs, EditCutArgs, EditExportArgs, EditKeepArgs, EditMaskArgs,
    EditOpenArgs, EditSongTagsArgs, EditSoundArgs, EditSoundFixArgs, EditSpeedArgs, EditSplitArgs,
    EditTransitionArgs, ExportSubtitlesArgs, FileArgs, MakeSubtitlesArgs, MiniArgs,
    MusicSearchArgs, MuteArgs, NavArgs, OpenArgs, PlayPageOpenArgs, RenameFileArgs, SearchArgs,
    SeekArgs, SetMemoArgs, SpeedArgs, SubtitleArgs, TabArgs, TagPageArgs, TaggedFilesArgs,
    TagsArgs, TagsPageArgs, ViewArgs, VolumeArgs,
};
use json::{
    bookmark_json, browse_tab_json, chapter_json, file_tags_json, hit_json, play_item_json,
    song_json, tab_json, tag_json, tagged_json,
};
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use vuna_core::memo::{MIN_MEMO_CHAPTERS, choose_chapters, memo_chapters, memo_timestamps};
use vuna_core::{AppStatus, PlayerCommand, SeekTarget, TabId, TabStatus, TrackSelection};

pub(crate) const INSTRUCTIONS: &str = "vuna is a local video player on the user's computer. \
These tools control it: play/pause, seek, speed, volume, subtitles and audio tracks, chapters, \
bookmarks, opening files, the user's memos and tags of files and the chapters their memos \
give (get_memo, set_memo, list_file_tags, add_tags, remove_tags, list_tags, list_tagged_files, \
list_chapters; open_tag_page and open_tags_page show them), searching the user's video library and their music, podcasts and \
audiobooks (search_music; a song plays in vuna's music player, listed by get_status with kind \
`audio` and `host` `music`), the play page (a video, photo or song opened as the next page of a \
browse tab: play_page_open, navigate_back, mini_player_toggle, view_toggle), and the video editor \
(`edit_*`: cut and keep parts, fix the sound, hide parts of the picture, export a new file; \
start with edit_open and edit_status), and subtitles made from what is said in a video \
(make_subtitles, on this computer; export_subtitles writes a track as .srt, .vtt or .txt), and the tags of a song written into its file \
(edit_song_tags). Each window can hold several \
tabs (one video per tab); every tool acts on the active tab unless you pass `tab` (tab ids come \
from get_status). Call get_status first to see what is open. Times accept `12:34`, `1:02:03`, \
`90` or `90s` (seconds), `+30s` / `-10` (relative to the current position) and `50%` (of the \
duration). Files cannot be deleted or moved through this server; the video editor never changes \
the video file, an export writes a new one next to it. Only edit_song_tags changes a file: the \
tags of a song.";

/// The speed range the player really plays at. `Player::apply` clamps `SetSpeed` to the same
/// bounds (vuna-player, `PlayerCommand::SetSpeed`); keep them in step, or a request the schema
/// accepts is silently changed.
const SPEED_MIN: f64 = 0.1;
const SPEED_MAX: f64 = 4.0;

/// Maximum and default number of `search_library` results.
const SEARCH_LIMIT_MAX: usize = 100;
const SEARCH_LIMIT_DEFAULT: usize = 20;

/// The MCP server handler. Cheap to clone; one is created per HTTP request (stateless mode).
#[derive(Clone)]
pub(crate) struct VunaServer {
    host: Arc<dyn Host>,
    tool_router: ToolRouter<Self>,
}

impl VunaServer {
    pub(crate) fn new(host: Arc<dyn Host>, tool_router: ToolRouter<Self>) -> Self {
        Self { host, tool_router }
    }

    pub(crate) fn router() -> ToolRouter<Self> {
        Self::tool_router()
    }

    /// Runs `f` on tokio's blocking pool: `Host` methods may block (e.g. waiting for the UI
    /// thread), and must not stall the server's runtime while they do.
    async fn host_call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn Host) -> T + Send + 'static,
    ) -> Result<T, String> {
        self.host.allowed()?;
        let host = Arc::clone(&self.host);
        tokio::task::spawn_blocking(move || f(&*host))
            .await
            .map_err(|e| {
                tracing::error!("MCP host call failed: {e}");
                "vuna failed to handle the request".to_owned()
            })
    }

    /// Applies `cmds` in order, stopping at the first error.
    async fn apply(&self, tab: Option<TabId>, cmds: Vec<PlayerCommand>) -> Result<Value, String> {
        // Debug text, not serde: `PlayerCommand` is internally tagged, which serde cannot
        // serialize for variants like `SetMute(bool)`.
        let applied: Vec<String> = cmds.iter().map(|cmd| format!("{cmd:?}")).collect();
        self.host_call(move |host| cmds.into_iter().try_for_each(|cmd| host.apply(tab, cmd)))
            .await??;
        let mut out = json!({ "ok": true, "applied": applied });
        if let Some(tab) = tab {
            out["tab"] = tab.into();
        }
        Ok(out)
    }

    /// Applies one command to `tab` and answers the tool call.
    async fn command(&self, tab: Option<TabId>, cmd: PlayerCommand) -> CallToolResult {
        respond(self.apply(tab, vec![cmd]).await)
    }

    /// One step of the video editor.
    async fn edit(&self, tab: Option<TabId>, op: &'static str, args: Value) -> CallToolResult {
        reply(async { self.host_call(move |host| host.edit(tab, op, args)).await? }).await
    }

    async fn status(&self) -> Result<AppStatus, String> {
        self.host_call(Host::status).await
    }
}

#[tool_router]
impl VunaServer {
    #[tool(
        description = "What vuna is showing: for every open video tab, the video (title, path), \
        position and duration (seconds and `12:34` text), paused, speed, volume, mute, the \
        subtitle and audio tracks (available and selected) and the chapters. A video playing over \
        a page (on the play page of a browse tab, or in the mini player) is listed too, with \
        `host` `overlay`; while it plays it is the one in front, and commands that name no tab \
        go to it. A tab that shows photos \
        has kind `photo` and gives the `path`, the `index` and `count` in its folder and the `zoom` \
        in percent. While a slideshow is on, `slideshow` says it is `running` (always true: it has no \
        pause, it is on or off), its `interval_secs`, `shuffle`, `loop`, and the `index` and `count` it is at. \
        Songs, podcasts and audiobooks play in the music player, not in a tab: it is listed while \
        a song is loaded, with kind `audio`, `host` `music`, the same fields as a video, the \
        `artist` and `album` its tags name when they do, `spoken` (a podcast or an audiobook, \
        which resumes where it stopped) and `queue_source` (the list it goes through: its name, \
        the place in it and the count). While a page is in front (no video tab), it is `active` \
        and commands that name no tab go to it; pass its `tab` to reach it otherwise. \
        `browse_tabs` lists the \
        tabs that show a page instead of a video (kind `browse`, `page` `home`, `library`, \
        `history`, `favorites`, `duplicates`, `mixes`, `video_edits`, `music`, `folder`, \
        `playlist` or `search`, and the location: the folder path, the playlist id, a mix's key, \
        the search text, or on the music page the album's title or the artist's name, else empty; \
        a photo on the page has its fields in `overlay_photo`, `play_page` gives the item of the \
        play page in front of the tab (`kind` `video`, `photo` or `audio`, `path`, `playing`), \
        and `selected` counts the cards picked on it, without saying which). vuna can have \
        several windows: every tab names its `window`, and `windows` lists them (`active` is the \
        window used last, whose tab in front gets the commands that name no tab; `mini_player` \
        is the item playing small in its corner, as `play_page`). Tab ids are unique across windows. Pass \
        `tab` to get just that video tab.",
        annotations(read_only_hint = true)
    )]
    async fn get_status(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        reply(async {
            let status = self.status().await?;
            let tabs: Vec<&TabStatus> = match args.tab {
                Some(id) => vec![find_tab(&status, Some(id))?],
                None => status.tabs.iter().collect(),
            };
            let mut out = json!({ "tabs": tabs.iter().map(|t| tab_json(t)).collect::<Vec<_>>() });
            if args.tab.is_none() {
                out["browse_tabs"] = status.browse_tabs.iter().map(browse_tab_json).collect();
                out["windows"] = status
                    .windows
                    .iter()
                    .map(|w| {
                        let mut out = json!({ "window": w.window, "active": w.active });
                        if let Some(mini) = &w.mini_player {
                            out["mini_player"] = play_item_json(mini);
                        }
                        out
                    })
                    .collect();
            }
            if tabs.is_empty() {
                out["note"] = "No video is open.".into();
            }
            Ok(out)
        })
        .await
    }

    #[tool(
        description = "Resume playback.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn play(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.command(args.tab, PlayerCommand::Play).await
    }

    #[tool(
        description = "Pause playback.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn pause(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.command(args.tab, PlayerCommand::Pause).await
    }

    #[tool(
        description = "Pause if playing, play if paused.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn toggle_pause(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.command(args.tab, PlayerCommand::TogglePause).await
    }

    #[tool(
        description = "Jump to a time: `12:34`, `1:02:03`, `90s`, relative `+30s` / `-10`, or \
        `50%` of the duration. Does not change play/pause.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn seek(&self, Parameters(args): Parameters<SeekArgs>) -> CallToolResult {
        reply(async {
            let target: SeekTarget = args.time.parse().map_err(|e| format!("{e}"))?;
            self.apply(args.tab, vec![PlayerCommand::Seek(target)])
                .await
        })
        .await
    }

    #[tool(
        description = "Jump to the start of the next chapter (bookmarks count as chapters).",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn next_chapter(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.command(args.tab, PlayerCommand::Seek(SeekTarget::Chapter(1)))
            .await
    }

    #[tool(
        description = "Go back a chapter (bookmarks count as chapters). Like YouTube, this \
        restarts the current chapter unless playback is within its first few seconds.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn previous_chapter(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.command(args.tab, PlayerCommand::Seek(SeekTarget::Chapter(-1)))
            .await
    }

    #[tool(
        description = "Set the playback speed (1.0 = normal, 2.0 = double speed). The player's menu offers up to 3.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_speed(&self, Parameters(args): Parameters<SpeedArgs>) -> CallToolResult {
        reply(async {
            if !(SPEED_MIN..=SPEED_MAX).contains(&args.speed) {
                return Err(format!(
                    "speed must be between {SPEED_MIN} and {SPEED_MAX} (1.0 = normal), got {}",
                    args.speed
                ));
            }
            self.apply(args.tab, vec![PlayerCommand::SetSpeed(args.speed)])
                .await
        })
        .await
    }

    #[tool(
        description = "Set the volume in percent (0-100). Does not change mute.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_volume(&self, Parameters(args): Parameters<VolumeArgs>) -> CallToolResult {
        reply(async {
            if !(0.0..=100.0).contains(&args.volume) {
                return Err(format!(
                    "volume must be between 0 and 100, got {}",
                    args.volume
                ));
            }
            self.apply(args.tab, vec![PlayerCommand::SetVolume(args.volume)])
                .await
        })
        .await
    }

    #[tool(
        description = "Mute or unmute the sound.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_mute(&self, Parameters(args): Parameters<MuteArgs>) -> CallToolResult {
        self.command(args.tab, PlayerCommand::SetMute(args.muted))
            .await
    }

    #[tool(
        description = "Show or hide subtitles, optionally choosing the track by language or \
        track id. Available tracks are listed by get_status.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_subtitles(&self, Parameters(args): Parameters<SubtitleArgs>) -> CallToolResult {
        reply(async {
            let selection = selection(args.language, args.track_id, "subtitle")?;
            let cmds = match (args.enabled, selection) {
                (false, Some(_)) => {
                    return Err("language and track_id only apply when enabled is true; \
                                    to hide subtitles pass just enabled=false"
                        .to_owned());
                }
                (false, None) => vec![PlayerCommand::SetSubtitleVisible(false)],
                (true, None) => vec![PlayerCommand::SetSubtitleVisible(true)],
                (true, Some(sel)) => vec![
                    PlayerCommand::SetSubtitle(sel),
                    PlayerCommand::SetSubtitleVisible(true),
                ],
            };
            self.apply(args.tab, cmds).await
        })
        .await
    }

    #[tool(
        description = "Switch the audio track by language or track id (for example English \
        audio: language `en`). Available tracks are listed by get_status.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_audio_track(&self, Parameters(args): Parameters<AudioArgs>) -> CallToolResult {
        reply(async {
            let sel = selection(args.language, args.track_id, "audio")?
                .ok_or("give either language or track_id")?;
            self.apply(args.tab, vec![PlayerCommand::SetAudio(sel)])
                .await
        })
        .await
    }

    #[tool(
        description = "Open a local video or audio file in vuna. A video replaces the video in the \
        tab; a song, a podcast or an audiobook plays in the music player (the songs of its folder \
        follow it), on its play page. To open a video or a photo on the play page of a browse \
        tab instead of a tab of its own, use play_page_open. By default playback resumes where the user left off (a \
        song starts at the beginning; a podcast or an audiobook resumes); pass `start` to choose \
        the time.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn open(&self, Parameters(args): Parameters<OpenArgs>) -> CallToolResult {
        reply(async {
            if args.path.trim().is_empty() {
                return Err("path must not be empty".to_owned());
            }
            let start = match args.start.as_deref() {
                None => None,
                Some(s) => match s.parse::<SeekTarget>().map_err(|e| format!("{e}"))? {
                    SeekTarget::Absolute(t) => Some(t),
                    _ => {
                        return Err(format!(
                            "start must be a time from the beginning such as 12:34, \
                                 1:02:03 or 90s, got {s:?}"
                        ));
                    }
                },
            };
            let cmd = PlayerCommand::Open {
                path: args.path.into(),
                start,
            };
            self.apply(args.tab, vec![cmd]).await
        })
        .await
    }

    #[tool(
        description = "Open a video, a photo or a song on the play page: the next page of the \
        browse tab in front of the window used last, as a click on its card does (the player \
        with the title, the info, the chapters or the lyrics, and what plays next). Back \
        (navigate_back) returns to the page it was opened from and pauses it; Forward comes \
        back to it.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn play_page_open(
        &self,
        Parameters(args): Parameters<PlayPageOpenArgs>,
    ) -> CallToolResult {
        reply(async {
            if args.path.trim().is_empty() {
                return Err("path must not be empty".to_owned());
            }
            let start = match args.start.as_deref() {
                None => None,
                Some(s) => match s.parse::<SeekTarget>().map_err(|e| format!("{e}"))? {
                    SeekTarget::Absolute(t) => Some(t),
                    _ => {
                        return Err(format!(
                            "start must be a time from the beginning, got {s:?}"
                        ));
                    }
                },
            };
            let body = json!({ "path": args.path, "start": start });
            self.host_call(move |host| host.play_page("open", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "Back on the browse tab in front of the window used last, as the Back \
        button: from a play page to the page it was opened from (what played there pauses), or \
        to the page before. Pass `forward: true` for the Forward button (a play page come back \
        to plays on where it was).",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn navigate_back(&self, Parameters(args): Parameters<NavArgs>) -> CallToolResult {
        let op = if args.forward.unwrap_or(false) {
            "forward"
        } else {
            "back"
        };
        reply(async {
            self.host_call(move |host| host.play_page(op, json!({})))
                .await?
        })
        .await
    }

    #[tool(
        description = "Open the tag page of a tag, the next page of the browse tab in front of \
        the window used last: its files of every kind (videos, photos, songs) as cards, its \
        counts per kind, Play all and Shuffle, and the tags it shares files with. get_status \
        then lists the tab with `page` `tag` and the tag as its `location`. An error when no file \
        has the tag.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn open_tag_page(&self, Parameters(args): Parameters<TagPageArgs>) -> CallToolResult {
        reply(async {
            let body = json!({ "tag": args.tag });
            self.host_call(move |host| host.play_page("tag", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "Change the tags of a song (an audio file) in the file itself: title, \
        artist, album, album artist, track number, year, genre, and the front cover from a JPEG \
        or PNG file. Omitted fields stay as they are; \"\" takes a field away. The file is \
        replaced whole (written beside it, then renamed), the rest of its tags (lyrics, other \
        fields) and its sound stay, and what the user attached to the song (favorite, \
        playlists, memo, tags, position) goes with it. The Music page, search and the play page \
        show the new names at once. Answers with the tags as the file now says them.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_song_tags(
        &self,
        Parameters(args): Parameters<EditSongTagsArgs>,
    ) -> CallToolResult {
        reply(async {
            if args.path.trim().is_empty() {
                return Err("path must not be empty".to_owned());
            }
            let mut body = json!({ "path": args.path });
            for (key, value) in [
                ("title", args.title.map(Value::from)),
                ("artist", args.artist.map(Value::from)),
                ("album", args.album.map(Value::from)),
                ("album_artist", args.album_artist.map(Value::from)),
                ("track", args.track),
                ("year", args.year),
                ("genre", args.genre.map(Value::from)),
                ("cover", args.cover.map(Value::from)),
            ] {
                if let Some(value) = value {
                    body[key] = value;
                }
            }
            self.host_call(move |host| host.play_page("edit_song_tags", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "Open the Tags page (the sidebar's Tags), the next page of the browse tab \
        in front of the window used last: every tag the user's files have, with how many videos, \
        photos and songs have each, where the user opens, renames or deletes a tag. Optional \
        `filter` and `sort` (`used`, `name`, `recent`). Answers with how many tags there are \
        and the names shown, in order. get_status then lists the tab with `page` `tags`. \
        list_tags reads the same tags without showing anything.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn open_tags_page(&self, Parameters(args): Parameters<TagsPageArgs>) -> CallToolResult {
        reply(async {
            let body = json!({ "filter": args.filter, "sort": args.sort });
            self.host_call(move |host| host.play_page("tags", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "Rename a video, photo or song file in its folder, as the pencil at the end \
        of the play page's title does: `name` is the new name without the extension (the file \
        keeps its extension). What plays it goes on where it was, and what the user attached to \
        it (position, favorite, memo, tags, playlists) goes with it. A file is never replaced: \
        an error for a taken name, an empty one, a leading `.`, `/` or `:`, or a locked file. \
        `path` must be absolute. Answers with the new path.",
        annotations(
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn rename_file(&self, Parameters(args): Parameters<RenameFileArgs>) -> CallToolResult {
        reply(async {
            if args.path.trim().is_empty() {
                return Err("path must not be empty".to_owned());
            }
            let body = json!({ "path": args.path, "name": args.name });
            self.host_call(move |host| host.play_page("rename", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "The I key: the play page in front goes into the mini player in the \
        bottom-right corner, where it keeps playing while the user browses (the tab goes back \
        to the page it was opened from); with the mini player up, its play page comes back. \
        Pass `close: true` to close the mini player instead (what it plays stops).",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn mini_player_toggle(&self, Parameters(args): Parameters<MiniArgs>) -> CallToolResult {
        let op = if args.close.unwrap_or(false) {
            "close_mini"
        } else {
            "mini"
        };
        reply(async {
            self.host_call(move |host| host.play_page(op, json!({})))
                .await?
        })
        .await
    }

    #[tool(
        description = "How the window shows what is in front, as its keys do: picture in \
        picture, full screen, or the photo viewer's fit and fill. Acts on the window used last \
        and answers whether it is now picture in picture and full screen (the window manager \
        may take a moment to follow), and what the mini player holds.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn view_toggle(&self, Parameters(args): Parameters<ViewArgs>) -> CallToolResult {
        reply(async {
            let op = match args.action.as_str() {
                "picture_in_picture" => "pip",
                "fullscreen" => "fullscreen",
                "photo_fit" => "photo_fit",
                "photo_fill" => "photo_fill",
                "theater" => "theater",
                "tab" => "to_tab",
                "page" => "to_page",
                other => {
                    return Err(format!(
                        "action must be picture_in_picture, fullscreen, photo_fit, photo_fill, \
                         theater, tab or page, got {other:?}"
                    ));
                }
            };
            self.host_call(move |host| host.play_page(op, json!({})))
                .await?
        })
        .await
    }

    #[tool(
        description = "List the bookmarks of the video in the tab, sorted by time.",
        annotations(read_only_hint = true)
    )]
    async fn list_bookmarks(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        reply(async {
            let tab = args.tab;
            let mut marks = self.host_call(move |host| host.bookmarks(tab)).await??;
            marks.sort_by(|a, b| a.time.total_cmp(&b.time));
            Ok(json!({
                "bookmarks": marks.iter().map(bookmark_json).collect::<Vec<_>>()
            }))
        })
        .await
    }

    #[tool(
        description = "Add a bookmark to the video in the tab, at the current position or at \
        `time`. Bookmarks show on the seek bar and count as chapters.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn add_bookmark(&self, Parameters(args): Parameters<AddBookmarkArgs>) -> CallToolResult {
        reply(async {
            let tab = args.tab;
            let time = match args.time.as_deref() {
                None => None,
                Some(s) => {
                    let target: SeekTarget = s.parse().map_err(|e| format!("{e}"))?;
                    Some(self.resolve_time(tab, target).await?)
                }
            };
            let title = args
                .title
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty());
            let mark = self
                .host_call(move |host| host.add_bookmark(tab, time, title))
                .await??;
            Ok(json!({ "ok": true, "bookmark": bookmark_json(&mark) }))
        })
        .await
    }

    #[tool(
        description = "Search the user's video library by file name, folder name and bookmark \
        notes. Returns paths that can be passed to `open`. Optionally narrow by length, folder, \
        watch state and favorites, and choose the order (all filters must hold). `not_interested: true` marks a video \
        the user set aside in vuna (\"Not interested\"): still theirs to open, but prefer others \
        when suggesting what to watch.",
        annotations(read_only_hint = true)
    )]
    async fn search_library(&self, Parameters(args): Parameters<SearchArgs>) -> CallToolResult {
        reply(async {
            let query = args.query.trim().to_owned();
            if query.is_empty() {
                return Err("query must not be empty".to_owned());
            }
            let limit = args
                .limit
                .map_or(SEARCH_LIMIT_DEFAULT, |l| l as usize)
                .clamp(1, SEARCH_LIMIT_MAX);
            let options = args.options()?;
            let hits = self
                .host_call(move |host| host.search(&query, limit, &options))
                .await??;
            // The host was asked for at most `limit` hits; cap here too, so a host that
            // ignores it cannot flood the answer.
            let results: Vec<Value> = hits.iter().take(limit).map(hit_json).collect();
            Ok(json!({ "count": results.len(), "results": results }))
        })
        .await
    }

    #[tool(
        description = "Search the user's music, podcasts and audiobooks: the audio files in the \
        folders they added to vuna's sidebar, as vuna's Music page lists them. Matches the title, \
        artist, album and file name; without a query it lists the songs by artist, album and \
        track. Each result gives the `path` to pass to `open`, the `title`, the `artist` and \
        `album` the tags name, `spoken` (a podcast or an audiobook) and the `duration`. A file \
        is found once vuna has read its tags, a little after it starts or a folder is added.",
        annotations(read_only_hint = true)
    )]
    async fn search_music(&self, Parameters(args): Parameters<MusicSearchArgs>) -> CallToolResult {
        reply(async {
            let scope = args.scope()?;
            let query = args.query.as_deref().unwrap_or("").trim().to_owned();
            let limit = args
                .limit
                .map_or(SEARCH_LIMIT_DEFAULT, |l| l as usize)
                .clamp(1, SEARCH_LIMIT_MAX);
            let hits = self
                .host_call(move |host| host.search_songs(&query, scope, limit))
                .await??;
            let results: Vec<Value> = hits.iter().take(limit).map(song_json).collect();
            Ok(json!({ "count": results.len(), "results": results }))
        })
        .await
    }

    // ---- the play page: memo, tags and chapters ----

    #[tool(
        description = "The user's memo of a file (the text under the player on vuna's play \
        page), or null when it has none. Lines that start with a time (`0:00 Intro`) are links \
        there, and two or more of them are the file's chapters (see list_chapters).",
        annotations(read_only_hint = true)
    )]
    async fn get_memo(&self, Parameters(args): Parameters<FileArgs>) -> CallToolResult {
        reply(async {
            let path = self.file_path(args.path, args.tab).await?;
            let p = path.clone();
            let memo = self.host_call(move |host| host.memo(&p)).await??;
            let stamps = memo.as_deref().map(memo_timestamps).unwrap_or_default();
            Ok(json!({
                "path": path.display().to_string(),
                "memo": memo,
                "timestamp_lines": stamps.len(),
            }))
        })
        .await
    }

    #[tool(
        description = "Write the user's memo of a file, replacing it (an empty text deletes \
        it). Lines that start with a time such as `0:00 Intro` or `1:02:03 - Part 2` become \
        links that seek, and two or more of them replace the file's own chapters on the play \
        page. The file itself is never changed: the memo is kept in vuna's library.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_memo(&self, Parameters(args): Parameters<SetMemoArgs>) -> CallToolResult {
        reply(async {
            let path = self.file_path(args.path, args.tab).await?;
            let p = path.clone();
            let text = args.text;
            // What the play page gets from it (before the file's length is taken into account).
            let chapters = Some(memo_chapters(&text, None).len())
                .filter(|n| *n >= MIN_MEMO_CHAPTERS)
                .unwrap_or(0);
            let cleared = text.trim().is_empty();
            self.host_call(move |host| host.set_memo(&p, &text))
                .await??;
            Ok(json!({
                "ok": true,
                "path": path.display().to_string(),
                "cleared": cleared,
                "chapters_from_memo": chapters,
            }))
        })
        .await
    }

    #[tool(
        description = "The tags of a file (vuna's own labels such as `travel`; shown as \
        `#travel`), each with how many files have it.",
        annotations(read_only_hint = true)
    )]
    async fn list_file_tags(&self, Parameters(args): Parameters<FileArgs>) -> CallToolResult {
        reply(async {
            let path = self.file_path(args.path, args.tab).await?;
            let p = path.clone();
            let tags = self.host_call(move |host| host.file_tags(&p)).await??;
            Ok(file_tags_json(&path, &tags))
        })
        .await
    }

    #[tool(
        description = "Add tags to a file. A new name makes a new tag; an existing one (in any \
        case or width) is reused. Returns the file's tags. Only vuna's library changes, never the \
        file.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn add_tags(&self, Parameters(args): Parameters<TagsArgs>) -> CallToolResult {
        reply(async {
            let names = tag_names(args.tags)?;
            let path = self.file_path(args.path, args.tab).await?;
            let p = path.clone();
            let tags = self
                .host_call(move |host| host.add_tags(&p, &names))
                .await??;
            Ok(file_tags_json(&path, &tags))
        })
        .await
    }

    #[tool(
        description = "Take tags off a file (names it does not have are ignored). A tag that no \
        file has any more is deleted. Returns the file's tags.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn remove_tags(&self, Parameters(args): Parameters<TagsArgs>) -> CallToolResult {
        reply(async {
            let names = tag_names(args.tags)?;
            let path = self.file_path(args.path, args.tab).await?;
            let p = path.clone();
            let tags = self
                .host_call(move |host| host.remove_tags(&p, &names))
                .await??;
            Ok(file_tags_json(&path, &tags))
        })
        .await
    }

    #[tool(
        description = "Every tag the user's files have, most used first, with how many files \
        have each.",
        annotations(read_only_hint = true)
    )]
    async fn list_tags(&self) -> CallToolResult {
        reply(async {
            let tags = self.host_call(|host| host.all_tags()).await??;
            Ok(json!({
                "count": tags.len(),
                "tags": tags.iter().map(tag_json).collect::<Vec<_>>(),
            }))
        })
        .await
    }

    #[tool(
        description = "The files with a tag, most recently tagged first: videos, photos and \
        audio, each with its `kind`, `path` (to pass to `open`), `title` and `duration`.",
        annotations(read_only_hint = true)
    )]
    async fn list_tagged_files(
        &self,
        Parameters(args): Parameters<TaggedFilesArgs>,
    ) -> CallToolResult {
        reply(async {
            let name = args.tag.trim().to_owned();
            if name.trim_start_matches(['#', '＃']).trim().is_empty() {
                return Err("tag must not be empty".to_owned());
            }
            let limit = args
                .limit
                .map_or(SEARCH_LIMIT_DEFAULT, |l| l as usize)
                .clamp(1, SEARCH_LIMIT_MAX);
            let files = self
                .host_call(move |host| host.tagged_files(&name, limit))
                .await??;
            let results: Vec<Value> = files.iter().take(limit).map(tagged_json).collect();
            Ok(json!({ "count": results.len(), "results": results }))
        })
        .await
    }

    #[tool(
        description = "The chapters vuna's play page shows for a file, and where they come from \
        (`source`): `memo` when the user's memo has two or more lines starting with a time (they \
        win), else `embedded` (the chapters stored in the file). The embedded chapters are only \
        known for a file open in a tab (`embedded_known`); for another file only the memo's are \
        listed.",
        annotations(read_only_hint = true)
    )]
    async fn list_chapters(&self, Parameters(args): Parameters<FileArgs>) -> CallToolResult {
        reply(async {
            let status = self.status().await?;
            let path = file_path_in(&status, args.path, args.tab)?;
            // The tab named (or in front) when it shows the file, else any tab that does.
            let open = find_tab(&status, args.tab)
                .ok()
                .filter(|t| t.state.media.as_ref().is_some_and(|m| m.path == path))
                .or_else(|| {
                    status
                        .tabs
                        .iter()
                        .find(|t| t.state.media.as_ref().is_some_and(|m| m.path == path))
                });
            let p = path.clone();
            let memo = self.host_call(move |host| host.memo(&p)).await??;
            let (embedded, duration) = match open {
                Some(t) => (
                    t.state.chapters.clone(),
                    t.state.media.as_ref().and_then(|m| m.duration),
                ),
                None => (Vec::new(), None),
            };
            let choice = choose_chapters(memo.as_deref(), &embedded, duration);
            Ok(json!({
                "path": path.display().to_string(),
                "source": choice.source.as_str(),
                "count": choice.chapters.len(),
                "chapters": choice.chapters.iter().map(chapter_json).collect::<Vec<_>>(),
                "embedded_known": open.is_some(),
            }))
        })
        .await
    }

    // ---- the video editor ----

    #[tool(
        description = "The video editor of the video in front: whether it is open and ready, the \
        duration, the parts that are kept (`kept_ranges`, seconds), whether there are changes, \
        what can be undone, the sound (the original's volume and fixes, each clip with its id), \
        the masks, and the export (idle, running, done with the new file's path, or failed). \
        Read this before and after other edit_* tools. Nothing here changes the video file.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn edit_status(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.edit(args.tab, "status", json!({})).await
    }

    #[tool(
        description = "Open the video editor on the video in front (like the E key), or trim a \
        song, podcast or audiobook (`path`, or the music player's song while a page is in \
        front): only cutting applies to sound, and the export copies it in its own format with \
        its tags. The editor reads the file first; call edit_status until `ready` is true before \
        editing. Does nothing when it is open already.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_open(&self, Parameters(args): Parameters<EditOpenArgs>) -> CallToolResult {
        self.edit(args.tab, "open", json!({ "path": args.path }))
            .await
    }

    #[tool(
        description = "Cut parts out of the result: every range is removed (the rest stays). \
        Seconds from the start of the video. Can be undone with edit_undo.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_cut(&self, Parameters(args): Parameters<EditCutArgs>) -> CallToolResult {
        if args.ranges.is_empty() {
            return respond(Err("give at least one range".into()));
        }
        let ranges: Vec<Value> = args
            .ranges
            .iter()
            .map(|r| json!({ "start": r.start, "end": r.end }))
            .collect();
        self.edit(args.tab, "cut", json!({ "ranges": ranges }))
            .await
    }

    #[tool(
        description = "Keep only one part of the video: everything outside start..end is removed \
        from the result. Seconds from the start. Can be undone with edit_undo.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_keep_only(&self, Parameters(args): Parameters<EditKeepArgs>) -> CallToolResult {
        self.edit(
            args.tab,
            "keep_only",
            json!({ "start": args.start, "end": args.end }),
        )
        .await
    }

    #[tool(
        description = "Split the video into two parts at a time (both stay kept). Useful before \
        cutting by part.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_split(&self, Parameters(args): Parameters<EditSplitArgs>) -> CallToolResult {
        self.edit(args.tab, "split", json!({ "time": args.time }))
            .await
    }

    #[tool(
        description = "Play a part of the video faster or slower in the result (sped-up screen \
        work, slow motion): `start`, `end` and `factor` (2 is twice as fast; 1 puts it back). \
        The sound keeps its pitch. The result gets shorter (`result_duration` in edit_status). \
        Parts do not overlap: a new one replaces what it covers. The export is made again in \
        full. Can be undone with edit_undo.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_speed(&self, Parameters(args): Parameters<EditSpeedArgs>) -> CallToolResult {
        self.edit(
            args.tab,
            "speed",
            json!({ "start": args.start, "end": args.end, "factor": args.factor }),
        )
        .await
    }

    #[tool(
        description = "Set the transition made where kept parts meet (after cuts): a dissolve, a \
        wipe, a slide... one effect and length for every join, `none` for plain cuts. Seen in \
        the exported file, not in the player. Needs two or more kept parts to do anything.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_transition(
        &self,
        Parameters(args): Parameters<EditTransitionArgs>,
    ) -> CallToolResult {
        self.edit(
            args.tab,
            "transition",
            json!({ "kind": args.kind, "seconds": args.seconds }),
        )
        .await
    }

    #[tool(
        description = "Undo the last change of the editor (a cut, a sound change, a mask). \
        Several calls go back several steps.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_undo(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.edit(args.tab, "undo", json!({})).await
    }

    #[tool(
        description = "Redo what edit_undo took back.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_redo(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        self.edit(args.tab, "redo", json!({})).await
    }

    #[tool(
        description = "Change the volume, mute or fades (in and out) of the video's own sound (`original`) or of \
        a recorded or dropped sound clip, in the result. Give any of volume_db, muted, fade_in, fade_out.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_set_sound(&self, Parameters(args): Parameters<EditSoundArgs>) -> CallToolResult {
        if args.volume_db.is_none()
            && args.muted.is_none()
            && args.fade_in.is_none()
            && args.fade_out.is_none()
        {
            return respond(Err("give volume_db, muted, fade_in or fade_out".into()));
        }
        self.edit(
            args.tab,
            "set_sound",
            json!({
                "target": args.target,
                "volume_db": args.volume_db,
                "muted": args.muted,
                "fade_in": args.fade_in,
                "fade_out": args.fade_out,
            }),
        )
        .await
    }

    #[tool(
        description = "Fix the sound of the video (`original`) or a clip: `compressor` evens out \
        loud and soft parts (use a preset: gentle, voice, lecture, strong, peaks_only); `noise` \
        takes out steady hiss (white noise), its level measured automatically unless given; \
        `plosives` turns down the low thump of breath on the microphone where vuna finds it; \
        `clipping` repairs flattened peaks where vuna finds them. Plosives, clipping and the \
        noise level need the sound read first, which takes a moment: they are found by themselves \
        and show in edit_status (`sound.original.fixes`, with the places) shortly after. \
        `off` turns fixes off. For speech, a good start is `{\"compressor\": {\"preset\": \"voice\"}}`, \
        adding `noise` when a hiss is heard and `plosives` for a close microphone.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn edit_sound_fix(
        &self,
        Parameters(args): Parameters<EditSoundFixArgs>,
    ) -> CallToolResult {
        let body = json!({
            "target": args.target,
            "compressor": args.compressor.as_ref().map(|c| json!({
                "preset": c.preset, "threshold_db": c.threshold_db, "ratio": c.ratio,
                "attack_ms": c.attack_ms, "release_ms": c.release_ms,
                "makeup_db": c.makeup_db, "limiter": c.limiter,
            })),
            "noise": args.noise.as_ref().map(|n| json!({
                "amount_db": n.amount_db, "floor_db": n.floor_db, "follow": n.follow,
            })),
            "plosives": args.plosives.as_ref().map(|p| json!({
                "sensitivity": p.sensitivity, "cutoff_hz": p.cutoff_hz, "depth_db": p.depth_db,
            })),
            "clipping": args.clipping,
            "off": args.off,
        });
        self.edit(args.tab, "sound_fix", body).await
    }

    #[tool(
        description = "Hide a part of the picture for a stretch of time with a mosaic or a blur \
        (a face, a number plate, a password). The rectangle is given as fractions of the \
        picture (x, y from the top left; width, height), and stays put for the whole stretch.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_add_mask(&self, Parameters(args): Parameters<EditMaskArgs>) -> CallToolResult {
        self.edit(
            args.tab,
            "add_mask",
            json!({
                "start": args.start, "end": args.end,
                "x": args.x, "y": args.y, "width": args.width, "height": args.height,
                "kind": args.kind,
            }),
        )
        .await
    }

    #[tool(
        description = "Export the edited video as a new file next to the original (the original \
        is never changed, moved or trashed by this). Returns at once; the export runs for a \
        while: poll edit_status until `export.state` is `done` (then `export.path` is the new \
        file) or `failed`. Needs ffmpeg and at least one change.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn edit_export(&self, Parameters(args): Parameters<EditExportArgs>) -> CallToolResult {
        self.edit(
            args.tab,
            "export",
            json!({ "name": args.name, "quality": args.quality, "max_height": args.max_height }),
        )
        .await
    }

    // ---- subtitles from speech ----

    #[tool(
        description = "Make subtitles from what is said in the video in front (or `tab`), on \
        this computer: nothing is sent anywhere. Returns at once; the work runs in the \
        background: poll subtitles_status until `running` is null and `last` names this video \
        (`last.path` is the new .srt, or `last.error`). The .srt is saved next to the video (or \
        in vuna's cache when its folder cannot be written) and loaded into the video. A Whisper \
        model is downloaded from Hugging Face only with `download: true`.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn make_subtitles(
        &self,
        Parameters(args): Parameters<MakeSubtitlesArgs>,
    ) -> CallToolResult {
        let tab = args.tab;
        let body = json!({
            "engine": args.engine,
            "model": args.model,
            "language": args.language,
            "download": args.download,
        });
        reply(async {
            self.host_call(move |host| host.subtitles(tab, "make", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "Stop making subtitles (what make_subtitles started). No file is written.",
        annotations(destructive_hint = false, open_world_hint = false)
    )]
    async fn cancel_subtitles(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        let tab = args.tab;
        reply(async {
            self.host_call(move |host| host.subtitles(tab, "cancel", json!({})))
                .await?
        })
        .await
    }

    #[tool(
        description = "Export the subtitles of a video to a file: SubRip (`srt`), WebVTT (`vtt`) \
        or the text alone without times (`txt`). Text subtitles only (subtitles drawn as \
        pictures cannot be exported); a track inside the video is read with ffmpeg. Returns \
        the file written (`path`), its `format`, the number of `cues` and the `source`. Refuses \
        to replace a file unless `overwrite` is true, and never writes over the video or the \
        subtitle file it reads. `dest` must be a full path ending in .srt, .vtt or .txt.",
        annotations(destructive_hint = true, open_world_hint = false)
    )]
    async fn export_subtitles(
        &self,
        Parameters(args): Parameters<ExportSubtitlesArgs>,
    ) -> CallToolResult {
        let tab = args.tab;
        let body = json!({
            "path": args.path,
            "format": args.format,
            "dest": args.dest,
            "overwrite": args.overwrite,
        });
        reply(async {
            self.host_call(move |host| host.subtitles(tab, "export", body))
                .await?
        })
        .await
    }

    #[tool(
        description = "Making subtitles from speech: the engines available, the engine, model \
        and language chosen, the Whisper models (ids, sizes, which are downloaded), the run going \
        on (`running`: video, stage, percent) and how the last one ended (`last`).",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn subtitles_status(&self, Parameters(args): Parameters<TabArgs>) -> CallToolResult {
        let tab = args.tab;
        reply(async {
            self.host_call(move |host| host.subtitles(tab, "status", json!({})))
                .await?
        })
        .await
    }
}

impl VunaServer {
    /// The file a memo or tag tool is about: `path`, else the file of the tab.
    async fn file_path(&self, path: Option<String>, tab: Option<TabId>) -> Result<PathBuf, String> {
        if let Some(path) = checked_path(path)? {
            return Ok(path);
        }
        let status = self.status().await?;
        file_path_in(&status, None, tab)
    }

    /// Resolves a bookmark time. Relative and percent times need the tab's position/duration.
    async fn resolve_time(&self, tab: Option<TabId>, target: SeekTarget) -> Result<f64, String> {
        if let SeekTarget::Absolute(t) = target {
            return Ok(t);
        }
        let status = self.status().await?;
        let state = &find_tab(&status, tab)?.state;
        let duration = state.media.as_ref().and_then(|m| m.duration);
        match (target, duration) {
            (SeekTarget::Percent(_), None) => {
                Err("the duration is not known yet; give an absolute time such as 12:34".into())
            }
            (_, Some(d)) => Ok(target.resolve(state.position, d, &[])),
            (_, None) => Ok(target.resolve(state.position, f64::INFINITY, &[])),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for VunaServer {
    fn get_info(&self) -> ServerConfig {
        server_info()
    }
}

/// What `initialize` answers: name, version, capabilities and instructions. Shared by the HTTP
/// server and the stdio bridge, which answers it without asking the app.
pub(crate) fn server_info() -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        .with_server_info(Implementation::new("vuna", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
}

/// The tool definitions, straight from the router (no `Host` needed). The stdio bridge lists
/// these while the app is not running. Built once: they never change.
pub(crate) fn tool_list() -> &'static [rmcp::model::Tool] {
    static TOOLS: OnceLock<Vec<rmcp::model::Tool>> = OnceLock::new();
    TOOLS.get_or_init(|| VunaServer::router().list_all())
}

/// Awaits a tool's body and turns its outcome into the tool's answer.
async fn reply(body: impl Future<Output = Result<Value, String>>) -> CallToolResult {
    respond(body.await)
}

fn respond(result: Result<Value, String>) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
        Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
    }
}

fn selection(
    language: Option<String>,
    track_id: Option<i64>,
    kind: &str,
) -> Result<Option<TrackSelection>, String> {
    let language = language
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty());
    match (language, track_id) {
        (Some(_), Some(_)) => Err(format!(
            "give either language or track_id for the {kind} track, not both"
        )),
        (Some(lang), None) => Ok(Some(TrackSelection::Language(lang))),
        (None, Some(id)) => Ok(Some(TrackSelection::Id(id))),
        (None, None) => Ok(None),
    }
}

/// A `path` argument: `None` when omitted, an error when it is blank or not absolute.
fn checked_path(path: Option<String>) -> Result<Option<PathBuf>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty; omit it to use the file of the tab".to_owned());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(format!("path must be absolute, got {trimmed:?}"));
    }
    Ok(Some(path))
}

/// `path`, else the file shown in `tab` (the active tab without one).
fn file_path_in(
    status: &AppStatus,
    path: Option<String>,
    tab: Option<TabId>,
) -> Result<PathBuf, String> {
    if let Some(path) = checked_path(path)? {
        return Ok(path);
    }
    find_tab(status, tab)?
        .state
        .media
        .as_ref()
        .map(|m| m.path.clone())
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "the tab shows no file; pass `path`".to_owned())
}

/// The `tags` argument, trimmed, each with something besides `#`.
fn tag_names(tags: Vec<String>) -> Result<Vec<String>, String> {
    let names: Vec<String> = tags.into_iter().map(|t| t.trim().to_owned()).collect();
    if names.is_empty() {
        return Err("give at least one tag".to_owned());
    }
    if let Some(bad) = names
        .iter()
        .find(|n| n.trim_start_matches(['#', '＃']).trim().is_empty())
    {
        return Err(format!("{bad:?} is not a tag name"));
    }
    Ok(names)
}

fn find_tab(status: &AppStatus, tab: Option<TabId>) -> Result<&TabStatus, String> {
    let found = match tab {
        Some(id) => status.tabs.iter().find(|t| t.tab == id),
        None => status.active(),
    };
    found.ok_or_else(|| {
        if status.tabs.is_empty() {
            "no video is open".to_owned()
        } else {
            let ids: Vec<String> = status.tabs.iter().map(|t| t.tab.to_string()).collect();
            match tab {
                Some(id) => format!("no tab {id}; open tabs: {}", ids.join(", ")),
                None => format!("no active tab; open tabs: {}", ids.join(", ")),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_rules() {
        assert_eq!(selection(None, None, "audio"), Ok(None));
        assert_eq!(
            selection(Some(" ja ".into()), None, "audio"),
            Ok(Some(TrackSelection::Language("ja".into())))
        );
        assert_eq!(
            selection(None, Some(2), "audio"),
            Ok(Some(TrackSelection::Id(2)))
        );
        assert!(selection(Some("en".into()), Some(2), "audio").is_err());
        assert_eq!(selection(Some("  ".into()), None, "audio"), Ok(None));
    }

    #[test]
    fn set_speed_documents_its_real_range() {
        let tool = VunaServer::router()
            .list_all()
            .into_iter()
            .find(|t| t.name == "set_speed")
            .unwrap();
        let schema = Value::Object((*tool.input_schema).clone()).to_string();
        assert!(
            schema.contains(&format!("from {SPEED_MIN} to {SPEED_MAX} is accepted")),
            "{schema}"
        );
    }

    #[test]
    fn all_tools_are_described() {
        for tool in VunaServer::router().list_all() {
            assert!(
                tool.description.as_deref().is_some_and(|d| d.len() > 10),
                "{} needs a description",
                tool.name
            );
            let props = tool
                .input_schema
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (name, schema) in props {
                assert!(
                    schema.get("description").is_some(),
                    "{}.{name} needs a description",
                    tool.name
                );
            }
        }
    }
}
