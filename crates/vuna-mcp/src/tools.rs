//! The MCP tools. Each tool validates its arguments, turns them into `Host` calls and answers with
//! a short JSON text. Failures (bad arguments, errors from the app) become tool errors
//! (`isError: true`) so the model can read the message and try again.

use crate::{Host, SEARCH_SORTS, SearchHit, SearchOptions, WATCH_STATES};
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use vuna_core::{
    AppStatus, Bookmark, Chapter, Clock, MediaId, PlayerCommand, SeekTarget, TabId, TabStatus,
    Track, TrackKind, TrackSelection,
};

pub(crate) const INSTRUCTIONS: &str = "vuna is a local video player on the user's computer. \
These tools control it: play/pause, seek, speed, volume, subtitles and audio tracks, chapters, \
bookmarks, opening files and searching the user's video library. Each window can hold several \
tabs (one video per tab); every tool acts on the active tab unless you pass `tab` (tab ids come \
from get_status). Call get_status first to see what is open. Times accept `12:34`, `1:02:03`, \
`90` or `90s` (seconds), `+30s` / `-10` (relative to the current position) and `50%` (of the \
duration). Files cannot be deleted or moved through this server.";

const TAB_DESCRIPTION: &str = "Tab id from get_status. Omit to use the active tab (the visible \
tab of the most recently used window).";

/// The speed range the player really plays at. `Player::apply` clamps `SetSpeed` to the same
/// bounds (vuna-player, `PlayerCommand::SetSpeed`); keep them in step, or a request the schema
/// accepts is silently changed.
const SPEED_MIN: f64 = 0.1;
const SPEED_MAX: f64 = 4.0;

/// Maximum and default number of `search_library` results.
const SEARCH_LIMIT_MAX: usize = 100;
const SEARCH_LIMIT_DEFAULT: usize = 20;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct TabArgs {
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct SeekArgs {
    /// Where to go.
    #[schemars(
        description = "Where to seek: an absolute time `12:34`, `1:02:03` or `90` / `90s` \
        (seconds from the start); a relative time `+30s`, `-10`, `-1:00` (from the current \
        position); or a percentage of the duration such as `50%`."
    )]
    time: String,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct SpeedArgs {
    #[schemars(
        description = "Playback speed multiplier, 1.0 = normal. The player's menu offers 0.25, \
        0.5, 0.75, 1, 1.25, 1.5, 1.75 and 2; any value from 0.1 to 4 is accepted."
    )]
    speed: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct VolumeArgs {
    #[schemars(description = "Volume in percent, from 0 to 100.")]
    volume: f64,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct MuteArgs {
    #[schemars(description = "true to mute the sound, false to unmute.")]
    muted: bool,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct SubtitleArgs {
    #[schemars(
        description = "true to show subtitles, false to hide them. Hiding keeps the selected \
        track, so showing them again restores it."
    )]
    enabled: bool,
    #[schemars(
        description = "Only with enabled=true: pick the first subtitle track in this language \
        (ISO 639 code such as `en`, `eng`, `ja`, `jpn`). Omit both language and track_id to \
        keep the current track."
    )]
    language: Option<String>,
    #[schemars(
        description = "Only with enabled=true: pick this subtitle track id (from get_status \
        `subtitle_tracks`). Do not combine with language."
    )]
    track_id: Option<i64>,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct AudioArgs {
    #[schemars(
        description = "Pick the first audio track in this language (ISO 639 code such as `en`, \
        `eng`, `ja`, `jpn`). Give either language or track_id."
    )]
    language: Option<String>,
    #[schemars(
        description = "Pick this audio track id (from get_status `audio_tracks`). Give either \
        language or track_id."
    )]
    track_id: Option<i64>,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct OpenArgs {
    #[schemars(
        description = "Absolute path of a local video file, for example a `path` returned by \
        search_library."
    )]
    path: String,
    #[schemars(
        description = "Optional start time from the beginning: `12:34`, `1:02:03` or `90s`. \
        Omit to resume where the user left off (if vuna remembers a position) or start at the \
        beginning."
    )]
    start: Option<String>,
    #[schemars(
        description = "Tab to open the video in, replacing what it shows. Omit to use the \
        active tab."
    )]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct AddBookmarkArgs {
    #[schemars(
        description = "Where to put the bookmark: `12:34`, `1:02:03`, `90s`, relative to the \
        current position (`-5s`), or `50%`. Omit to bookmark the current position."
    )]
    time: Option<String>,
    #[schemars(description = "Optional short label shown on the seek bar.")]
    title: Option<String>,
    #[schemars(description = TAB_DESCRIPTION)]
    tab: Option<TabId>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct SearchArgs {
    #[schemars(
        description = "Words to look for in file names, folder names and bookmark notes, e.g. \
        `travel 2023`."
    )]
    query: String,
    #[schemars(description = "Maximum number of results, 1 to 100. Default 20.")]
    limit: Option<u32>,
    #[schemars(
        description = "Only videos at least this long, in seconds. Videos whose length vuna \
        does not know yet (never opened) are left out."
    )]
    min_duration_sec: Option<u32>,
    #[schemars(description = "Only videos at most this long, in seconds.")]
    max_duration_sec: Option<u32>,
    #[schemars(description = "Only videos inside this folder (an absolute path), or below it.")]
    folder: Option<String>,
    #[schemars(
        description = "Only videos in this state: `unwatched`, `in_progress` or `finished`."
    )]
    watch_state: Option<String>,
    #[schemars(description = "true: only the user's favorites.")]
    favorite: Option<bool>,
    #[schemars(
        description = "Order of the results: `relevance` (default, newest opened first), \
        `last_watched`, `modified` (file date), `shortest`, `longest`, `title` or `largest` \
        (file size). Videos with an unknown value come last."
    )]
    sort: Option<String>,
}

impl SearchArgs {
    /// The narrowing and ordering asked for, checked.
    fn options(&self) -> Result<SearchOptions, String> {
        if let (Some(min), Some(max)) = (self.min_duration_sec, self.max_duration_sec)
            && min > max
        {
            return Err("min_duration_sec must not be greater than max_duration_sec".into());
        }
        let checked = |name: &str, value: &Option<String>, allowed: &[&str]| match value {
            Some(v) if !allowed.contains(&v.as_str()) => Err(format!(
                "{name} must be one of {}, not `{v}`",
                allowed.join(", ")
            )),
            v => Ok(v.clone()),
        };
        let folder = match self.folder.as_deref().map(str::trim) {
            Some("") => return Err("folder must not be empty".into()),
            Some(f) => Some(PathBuf::from(f)),
            None => None,
        };
        Ok(SearchOptions {
            min_duration_sec: self.min_duration_sec,
            max_duration_sec: self.max_duration_sec,
            folder,
            watch_state: checked("watch_state", &self.watch_state, &WATCH_STATES)?,
            favorite: self.favorite.unwrap_or(false),
            sort: checked("sort", &self.sort, &SEARCH_SORTS)?,
        })
    }
}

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

    async fn status(&self) -> Result<AppStatus, String> {
        self.host_call(Host::status).await
    }
}

#[tool_router]
impl VunaServer {
    #[tool(
        description = "What vuna is showing: for every open video tab, the video (title, path), \
        position and duration (seconds and `12:34` text), paused, speed, volume, mute, the \
        subtitle and audio tracks (available and selected) and the chapters. `browse_tabs` lists the \
        tabs that show a page instead of a video (kind `browse`, `page` `home`, `library`, \
        `history`, `favorites`, `folder`, `playlist` or `search`, and the location). vuna can have several windows: every \
        tab names its `window`, and `windows` lists them (`active` is the window used last, whose \
        tab in front gets the commands that name no tab). Tab ids are unique across windows. Pass \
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
                out["browse_tabs"] = status
                    .browse_tabs
                    .iter()
                    .map(|b| {
                        json!({
                            "tab": b.tab,
                            "window": b.window,
                            "kind": "browse",
                            "active": b.active,
                            "page": b.kind,
                            "location": b.location,
                        })
                    })
                    .collect();
                out["windows"] = status
                    .windows
                    .iter()
                    .map(|w| json!({ "window": w.window, "active": w.active }))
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
        description = "Set the playback speed (1.0 = normal, 2.0 = double speed).",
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
        description = "Open a local video file in vuna, replacing the video in the tab. By \
        default playback resumes where the user left off; pass `start` to choose the time.",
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
}

impl VunaServer {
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

/// Seconds rounded to milliseconds, so the JSON stays short.
fn secs(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

#[derive(Serialize)]
struct TrackJson<'a> {
    id: i64,
    language: Option<&'a str>,
    title: Option<&'a str>,
    selected: bool,
    external: bool,
}

fn track_json(t: &Track) -> TrackJson<'_> {
    TrackJson {
        id: t.id,
        language: t.language.as_deref(),
        title: t.title.as_deref(),
        selected: t.selected,
        external: t.external,
    }
}

fn chapter_json(c: &Chapter) -> Value {
    json!({ "time": secs(c.time), "time_text": Clock(c.time).to_string(), "title": c.title })
}

fn tab_json(tab: &TabStatus) -> Value {
    let s = &tab.state;
    let media = s.media.as_ref();
    let duration = media.and_then(|m| m.duration);
    let tracks = |kind| -> Vec<TrackJson<'_>> { s.tracks_of(kind).map(track_json).collect() };
    json!({
        "tab": tab.tab,
        "window": tab.window,
        "kind": "video",
        "active": tab.active,
        "title": media.map(|m| m.title.as_str()),
        "path": media.map(|m| m.path.display().to_string()),
        "media_id": media.and_then(|m| m.id.as_ref()).map(MediaId::as_str),
        "position": secs(s.position),
        "position_text": Clock(s.position).to_string(),
        "duration": duration.map(secs),
        "duration_text": duration.map(|d| Clock(d).to_string()),
        "paused": s.paused,
        "ended": s.eof,
        "speed": s.speed,
        "volume": s.volume,
        "muted": s.muted,
        "subtitles": {
            "visible": s.subtitle_visible,
            "track": s.selected(TrackKind::Subtitle).map(track_json),
        },
        "audio_track": s.selected(TrackKind::Audio).map(track_json),
        "audio_tracks": tracks(TrackKind::Audio),
        "subtitle_tracks": tracks(TrackKind::Subtitle),
        "chapters": s.chapters.iter().map(chapter_json).collect::<Vec<_>>(),
    })
}

fn bookmark_json(b: &Bookmark) -> Value {
    json!({
        "id": b.id,
        "time": secs(b.time),
        "time_text": Clock(b.time).to_string(),
        "title": b.title,
        "note": b.note,
    })
}

fn hit_json(h: &SearchHit) -> Value {
    json!({
        "path": h.path.display().to_string(),
        "title": h.title,
        "media_id": h.media.as_ref().map(MediaId::as_str),
        "duration": h.duration.map(secs),
        "duration_text": h.duration.map(|d| Clock(d).to_string()),
        "not_interested": h.not_interested,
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
