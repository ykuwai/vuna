//! End-to-end tests: a real server on an ephemeral port, driven by rmcp's own client and by raw
//! HTTP requests.

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientConfig};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{
    AppStatus, Bookmark, Chapter, MediaId, MediaInfo, PlayerCommand, PlayerState, SeekTarget,
    TabId, TabStatus, Track, TrackKind, TrackSelection,
};
use vuna_mcp::{
    Error, FileKind, Host, SearchHit, SearchOptions, SearchSort, ServerConfig, ServerHandle,
    SongHit, SongScope, TagInfo, TaggedHit, WatchState,
};

const TOKEN: &str = "test-token-0123456789";

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Apply(Option<TabId>, PlayerCommand),
    Bookmarks(Option<TabId>),
    AddBookmark(Option<TabId>, Option<f64>, Option<String>),
    Search(String, usize, SearchOptions),
    SearchSongs(String, SongScope, usize),
}

#[derive(Default)]
struct MockHost {
    calls: Mutex<Vec<Call>>,
    slow_call_started: AtomicBool,
    /// The user turned AI control off.
    refused: AtomicBool,
    /// Memos by path, and tags (names) by path.
    memos: Mutex<std::collections::HashMap<PathBuf, String>>,
    tags: Mutex<std::collections::HashMap<PathBuf, Vec<String>>>,
}

impl MockHost {
    fn tag_infos(&self, path: &Path) -> Vec<TagInfo> {
        let tags = self.tags.lock().unwrap();
        tags.get(path)
            .into_iter()
            .flatten()
            .map(|name| TagInfo {
                name: name.clone(),
                count: tags.values().filter(|t| t.contains(name)).count(),
            })
            .collect()
    }
}

/// Tab that makes `apply` fail, to test error reporting.
const BROKEN_TAB: TabId = 99;
/// Tab whose `apply` blocks for a long time, to test shutdown.
const SLOW_TAB: TabId = 7;

impl MockHost {
    fn take_calls(&self) -> Vec<Call> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    fn record(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }
}

fn track(id: i64, kind: TrackKind, lang: &str, selected: bool) -> Track {
    Track {
        id,
        kind,
        title: Some(format!("{lang} track")),
        language: Some(lang.into()),
        codec: None,
        external: false,
        selected,
        file: None,
        ff_index: None,
    }
}

impl Host for MockHost {
    fn allowed(&self) -> Result<(), String> {
        if self.refused.load(Ordering::SeqCst) {
            Err("AI control is turned off".into())
        } else {
            Ok(())
        }
    }

    fn status(&self) -> AppStatus {
        AppStatus {
            browse_tabs: vec![vuna_core::BrowseTabStatus {
                tab: 9,
                window: 1,
                active: false,
                kind: vuna_core::BrowseKind::Folder,
                location: "/videos".into(),
                overlay_photo: None,
                selected: 0,
                play_page: None,
            }],
            tabs: vec![
                TabStatus {
                    tab: 1,
                    window: 1,
                    active: true,
                    photo: None,
                    audio: None,
                    list: None,
                    host: vuna_core::TabHost::Strip,
                    state: PlayerState {
                        media: Some(MediaInfo {
                            path: PathBuf::from("/videos/trip.mkv"),
                            title: "Trip".into(),
                            duration: Some(3723.0),
                            id: Some(MediaId::v1(1234, 0xabc)),
                            width: Some(1920),
                            height: Some(1080),
                        }),
                        position: 754.25,
                        paused: false,
                        speed: 1.0,
                        volume: 80.0,
                        muted: false,
                        subtitle_visible: true,
                        tracks: vec![
                            track(1, TrackKind::Video, "und", true),
                            track(1, TrackKind::Audio, "ja", true),
                            track(2, TrackKind::Audio, "en", false),
                            track(1, TrackKind::Subtitle, "en", true),
                            track(2, TrackKind::Subtitle, "ja", false),
                        ],
                        chapters: vec![
                            Chapter {
                                time: 0.0,
                                title: Some("Intro".into()),
                            },
                            Chapter {
                                time: 600.0,
                                title: None,
                            },
                        ],
                        eof: false,
                        fps: 0.0,
                    },
                },
                TabStatus {
                    tab: 2,
                    window: 2,
                    active: false,
                    photo: None,
                    audio: None,
                    list: None,
                    host: vuna_core::TabHost::Strip,
                    state: PlayerState::default(),
                },
            ],
            windows: vec![
                vuna_core::WindowStatus {
                    window: 1,
                    active: true,
                    mini_player: None,
                },
                vuna_core::WindowStatus {
                    window: 2,
                    active: false,
                    mini_player: None,
                },
            ],
        }
    }

    fn apply(&self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String> {
        match tab {
            Some(BROKEN_TAB) => return Err(format!("no tab {BROKEN_TAB}")),
            Some(SLOW_TAB) => {
                self.slow_call_started.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_secs(10));
            }
            _ => {}
        }
        self.record(Call::Apply(tab, cmd));
        Ok(())
    }

    fn bookmarks(&self, tab: Option<TabId>) -> Result<Vec<Bookmark>, String> {
        self.record(Call::Bookmarks(tab));
        Ok(vec![
            bookmark(2, 120.0, Some("later")),
            bookmark(1, 30.0, None),
        ])
    }

    fn add_bookmark(
        &self,
        tab: Option<TabId>,
        time: Option<f64>,
        title: Option<String>,
    ) -> Result<Bookmark, String> {
        self.record(Call::AddBookmark(tab, time, title.clone()));
        Ok(Bookmark {
            title,
            ..bookmark(3, time.unwrap_or(754.25), None)
        })
    }

    fn edit(
        &self,
        tab: Option<TabId>,
        op: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if op == "refuse" {
            return Err("no".into());
        }
        Ok(json!({ "op": op, "tab": tab, "args": args }))
    }

    fn search(
        &self,
        query: &str,
        limit: usize,
        options: &SearchOptions,
    ) -> Result<Vec<SearchHit>, String> {
        self.record(Call::Search(query.into(), limit, options.clone()));
        Ok(vec![SearchHit {
            path: PathBuf::from("/videos/travel/2023/kyoto.mp4"),
            title: "kyoto".into(),
            media: None,
            duration: Some(95.5),
            not_interested: true,
        }])
    }

    fn search_songs(
        &self,
        query: &str,
        scope: SongScope,
        limit: usize,
    ) -> Result<Vec<SongHit>, String> {
        self.record(Call::SearchSongs(query.into(), scope, limit));
        Ok(vec![SongHit {
            path: PathBuf::from("/music/Band/First/01 Song.mp3"),
            title: "Song".into(),
            artist: Some("Band".into()),
            album: None,
            spoken: false,
            duration: Some(201.0),
        }])
    }

    fn memo(&self, path: &Path) -> Result<Option<String>, String> {
        Ok(self.memos.lock().unwrap().get(path).cloned())
    }

    fn set_memo(&self, path: &Path, text: &str) -> Result<(), String> {
        let mut memos = self.memos.lock().unwrap();
        if text.trim().is_empty() {
            memos.remove(path);
        } else {
            memos.insert(path.to_path_buf(), text.to_owned());
        }
        Ok(())
    }

    fn file_tags(&self, path: &Path) -> Result<Vec<TagInfo>, String> {
        Ok(self.tag_infos(path))
    }

    fn add_tags(&self, path: &Path, names: &[String]) -> Result<Vec<TagInfo>, String> {
        {
            let mut tags = self.tags.lock().unwrap();
            let list = tags.entry(path.to_path_buf()).or_default();
            for name in names {
                let name = name.trim_start_matches('#').to_owned();
                if !list.contains(&name) {
                    list.push(name);
                }
            }
        }
        Ok(self.tag_infos(path))
    }

    fn remove_tags(&self, path: &Path, names: &[String]) -> Result<Vec<TagInfo>, String> {
        if let Some(list) = self.tags.lock().unwrap().get_mut(path) {
            list.retain(|t| !names.iter().any(|n| n.trim_start_matches('#') == t));
        }
        Ok(self.tag_infos(path))
    }

    fn all_tags(&self) -> Result<Vec<TagInfo>, String> {
        let tags = self.tags.lock().unwrap();
        let mut names: Vec<&String> = tags.values().flatten().collect();
        names.sort();
        names.dedup();
        Ok(names
            .into_iter()
            .map(|name| TagInfo {
                name: name.clone(),
                count: tags.values().filter(|t| t.contains(name)).count(),
            })
            .collect())
    }

    fn tagged_files(&self, name: &str, limit: usize) -> Result<Vec<TaggedHit>, String> {
        let name = name.trim_start_matches('#');
        let tags = self.tags.lock().unwrap();
        let hits: Vec<TaggedHit> = tags
            .iter()
            .filter(|(_, t)| t.iter().any(|n| n == name))
            .map(|(path, _)| TaggedHit {
                path: path.clone(),
                title: "Trip".into(),
                kind: FileKind::Video,
                duration: Some(3723.0),
            })
            .take(limit)
            .collect();
        if hits.is_empty() {
            return Err(format!("no file has the tag {name:?}"));
        }
        Ok(hits)
    }
}

fn bookmark(id: i64, time: f64, title: Option<&str>) -> Bookmark {
    Bookmark {
        id,
        media: MediaId::v1(1234, 0xabc),
        time,
        title: title.map(Into::into),
        note: None,
        created_at: 0,
        kind: Default::default(),
        favorite: false,
    }
}

fn start() -> (Arc<MockHost>, ServerHandle) {
    let host = Arc::new(MockHost::default());
    let handle = vuna_mcp::spawn(
        host.clone(),
        ServerConfig {
            port: 0,
            token: TOKEN.into(),
        },
    )
    .expect("server starts");
    assert_ne!(handle.port(), 0);
    (host, handle)
}

fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

async fn connect(port: u16) -> RunningService<RoleClient, ClientConfig> {
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(url(port)).auth_header(TOKEN),
    );
    ClientConfig::default()
        .serve(transport)
        .await
        .expect("client connects")
}

async fn call(
    client: &RunningService<RoleClient, ClientConfig>,
    tool: &'static str,
    args: Value,
) -> CallToolResult {
    let mut params = CallToolRequestParams::new(tool);
    if let Value::Object(args) = args {
        params = params.with_arguments(args);
    }
    tokio::time::timeout(Duration::from_secs(10), client.call_tool(params))
        .await
        .unwrap_or_else(|_| panic!("{tool} timed out"))
        .expect("tool call succeeds")
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

fn ok_json(result: &CallToolResult) -> Value {
    assert_ne!(
        result.is_error,
        Some(true),
        "unexpected error: {}",
        text(result)
    );
    serde_json::from_str(&text(result)).expect("result is JSON")
}

fn is_error(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_over_mcp() {
    let (host, handle) = start();
    let client = connect(handle.port()).await;

    let info = client.peer_info().expect("server info");
    assert_eq!(
        info.server_info.as_ref().map(|i| i.name.as_str()),
        Some("vuna")
    );
    let instructions = info.instructions.clone().unwrap_or_default();
    for notation in ["12:34", "1:02:03", "+30s", "-10", "50%"] {
        assert!(
            instructions.contains(notation),
            "instructions mention {notation}"
        );
    }

    let names: BTreeSet<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.into_owned())
        .collect();
    let expected: BTreeSet<String> = [
        "get_status",
        "play",
        "pause",
        "toggle_pause",
        "seek",
        "next_chapter",
        "previous_chapter",
        "set_speed",
        "set_volume",
        "set_mute",
        "set_subtitles",
        "set_audio_track",
        "open",
        "list_bookmarks",
        "add_bookmark",
        "search_library",
        "search_music",
        "edit_status",
        "edit_open",
        "edit_cut",
        "edit_keep_only",
        "edit_split",
        "edit_speed",
        "edit_transition",
        "edit_undo",
        "edit_redo",
        "edit_set_sound",
        "edit_sound_fix",
        "edit_add_mask",
        "edit_export",
        "get_memo",
        "set_memo",
        "list_file_tags",
        "add_tags",
        "remove_tags",
        "list_tags",
        "list_tagged_files",
        "list_chapters",
        "play_page_open",
        "navigate_back",
        "mini_player_toggle",
        "view_toggle",
        "open_tag_page",
        "edit_song_tags",
        "open_tags_page",
        "rename_file",
        "make_subtitles",
        "cancel_subtitles",
        "export_subtitles",
        "subtitles_status",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(names, expected);

    // get_status
    let status = ok_json(&call(&client, "get_status", json!({})).await);
    let tabs = status["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 2);
    let tab = &tabs[0];
    assert_eq!(tab["tab"], 1);
    assert_eq!(tab["active"], true);
    assert_eq!(tab["title"], "Trip");
    assert_eq!(tab["path"], "/videos/trip.mkv");
    assert_eq!(tab["position"], 754.25);
    assert_eq!(tab["position_text"], "12:34");
    assert_eq!(tab["duration_text"], "1:02:03");
    assert_eq!(tab["subtitles"]["visible"], true);
    assert_eq!(tab["subtitles"]["track"]["language"], "en");
    assert_eq!(tab["audio_track"]["language"], "ja");
    assert_eq!(tab["audio_tracks"].as_array().unwrap().len(), 2);
    assert_eq!(tab["subtitle_tracks"][1]["id"], 2);
    assert_eq!(tab["chapters"][1]["time_text"], "10:00");
    assert_eq!(tabs[1]["title"], Value::Null);
    assert_eq!(tab["kind"], "video");
    let browse = status["browse_tabs"].as_array().unwrap();
    assert_eq!(browse.len(), 1);
    assert_eq!(browse[0]["kind"], "browse");
    assert_eq!(browse[0]["page"], "folder");
    assert_eq!(browse[0]["location"], "/videos");
    assert_eq!(browse[0]["window"], 1);
    assert_eq!(tabs[1]["window"], 2);
    let windows = status["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["active"], true);
    let only = ok_json(&call(&client, "get_status", json!({ "tab": 2 })).await);
    assert_eq!(only["tabs"].as_array().unwrap().len(), 1);
    assert!(is_error(
        &call(&client, "get_status", json!({ "tab": 5 })).await
    ));

    // seek
    ok_json(&call(&client, "seek", json!({ "time": "12:34" })).await);
    assert_eq!(
        host.take_calls(),
        [Call::Apply(
            None,
            PlayerCommand::Seek(SeekTarget::Absolute(754.0))
        )]
    );
    let bad = call(&client, "seek", json!({ "time": "soon" })).await;
    assert!(is_error(&bad));
    assert!(
        text(&bad).contains("12:34") && text(&bad).contains("50%"),
        "{}",
        text(&bad)
    );
    assert!(host.take_calls().is_empty());

    // A tool whose only parameter is the optional tab, called without arguments at all.
    ok_json(&call(&client, "play", Value::Null).await);
    ok_json(&call(&client, "next_chapter", json!({ "tab": 2 })).await);
    assert_eq!(
        host.take_calls(),
        [
            Call::Apply(None, PlayerCommand::Play),
            Call::Apply(Some(2), PlayerCommand::Seek(SeekTarget::Chapter(1))),
        ]
    );

    // Host errors become tool errors.
    let failed = call(&client, "pause", json!({ "tab": BROKEN_TAB })).await;
    assert!(is_error(&failed));
    assert!(text(&failed).contains("no tab 99"));

    // Subtitles and audio
    ok_json(
        &call(
            &client,
            "set_subtitles",
            json!({ "enabled": true, "language": "en", "tab": 2 }),
        )
        .await,
    );
    ok_json(&call(&client, "set_subtitles", json!({ "enabled": false })).await);
    ok_json(&call(&client, "set_audio_track", json!({ "track_id": 2 })).await);
    assert_eq!(
        host.take_calls(),
        [
            Call::Apply(
                Some(2),
                PlayerCommand::SetSubtitle(TrackSelection::Language("en".into()))
            ),
            Call::Apply(Some(2), PlayerCommand::SetSubtitleVisible(true)),
            Call::Apply(None, PlayerCommand::SetSubtitleVisible(false)),
            Call::Apply(None, PlayerCommand::SetAudio(TrackSelection::Id(2))),
        ]
    );
    for bad in [
        json!({ "enabled": true, "language": "en", "track_id": 1 }),
        json!({ "enabled": false, "language": "en" }),
    ] {
        assert!(is_error(&call(&client, "set_subtitles", bad).await));
    }
    assert!(is_error(&call(&client, "set_audio_track", json!({})).await));
    assert!(is_error(
        &call(&client, "set_volume", json!({ "volume": 150 })).await
    ));
    assert!(host.take_calls().is_empty());

    // open
    ok_json(
        &call(
            &client,
            "open",
            json!({ "path": "/videos/a.mp4", "start": "1:30" }),
        )
        .await,
    );
    assert_eq!(
        host.take_calls(),
        [Call::Apply(
            None,
            PlayerCommand::Open {
                path: "/videos/a.mp4".into(),
                start: Some(90.0)
            }
        )]
    );
    assert!(is_error(
        &call(
            &client,
            "open",
            json!({ "path": "/videos/a.mp4", "start": "+10s" })
        )
        .await
    ));

    // Bookmarks
    let marks = ok_json(&call(&client, "list_bookmarks", json!({})).await);
    assert_eq!(marks["bookmarks"][0]["time_text"], "0:30");
    assert_eq!(marks["bookmarks"][1]["title"], "later");
    let added = ok_json(
        &call(
            &client,
            "add_bookmark",
            json!({ "time": "1:00", "title": "Goal" }),
        )
        .await,
    );
    assert_eq!(added["bookmark"]["title"], "Goal");
    ok_json(&call(&client, "add_bookmark", json!({})).await);
    // Relative to the active tab's position (754.25).
    ok_json(&call(&client, "add_bookmark", json!({ "time": "-4.25s" })).await);
    assert_eq!(
        host.take_calls(),
        [
            Call::Bookmarks(None),
            Call::AddBookmark(None, Some(60.0), Some("Goal".into())),
            Call::AddBookmark(None, None, None),
            Call::AddBookmark(None, Some(750.0), None),
        ]
    );

    // Library search
    let found = ok_json(&call(&client, "search_library", json!({ "query": "travel 2023" })).await);
    assert_eq!(found["count"], 1);
    assert_eq!(found["results"][0]["path"], "/videos/travel/2023/kyoto.mp4");
    assert_eq!(found["results"][0]["duration_text"], "1:35");
    assert_eq!(found["results"][0]["not_interested"], true);
    ok_json(
        &call(
            &client,
            "search_library",
            json!({ "query": "x", "limit": 500 }),
        )
        .await,
    );
    assert!(is_error(
        &call(&client, "search_library", json!({ "query": " " })).await
    ));
    assert_eq!(
        host.take_calls(),
        [
            Call::Search("travel 2023".into(), 20, SearchOptions::default()),
            Call::Search("x".into(), 100, SearchOptions::default())
        ]
    );

    // Filters and an order (D-059) reach the app checked; wrong values are refused.
    ok_json(
        &call(
            &client,
            "search_library",
            json!({
                "query": "clip",
                "min_duration_sec": 600,
                "max_duration_sec": 3600,
                "folder": "/videos/travel",
                "watch_state": "in_progress",
                "favorite": true,
                "sort": "longest"
            }),
        )
        .await,
    );
    for bad in [
        json!({ "query": "clip", "sort": "newest" }),
        json!({ "query": "clip", "watch_state": "seen" }),
        json!({ "query": "clip", "min_duration_sec": 90, "max_duration_sec": 30 }),
        json!({ "query": "clip", "folder": " " }),
    ] {
        assert!(is_error(&call(&client, "search_library", bad).await));
    }
    assert_eq!(
        host.take_calls(),
        [Call::Search(
            "clip".into(),
            20,
            SearchOptions {
                min_duration_sec: Some(600),
                max_duration_sec: Some(3600),
                folder: Some(PathBuf::from("/videos/travel")),
                watch_state: Some(WatchState::InProgress),
                favorite: true,
                sort: Some(SearchSort::Longest),
            }
        )]
    );

    // Music search: a blank query lists, the scope is checked, the limit capped.
    let found = ok_json(&call(&client, "search_music", json!({ "query": " band " })).await);
    assert_eq!(found["count"], 1);
    let song = &found["results"][0];
    assert_eq!(song["path"], "/music/Band/First/01 Song.mp3");
    assert_eq!(song["artist"], "Band");
    assert!(song.get("album").is_none());
    assert_eq!(song["spoken"], false);
    assert_eq!(song["duration_text"], "3:21");
    ok_json(&call(&client, "search_music", json!({})).await);
    ok_json(
        &call(
            &client,
            "search_music",
            json!({ "scope": "spoken", "limit": 500 }),
        )
        .await,
    );
    assert!(is_error(
        &call(&client, "search_music", json!({ "scope": "podcasts" })).await
    ));
    assert_eq!(
        host.take_calls(),
        [
            Call::SearchSongs("band".into(), SongScope::Music, 20),
            Call::SearchSongs(String::new(), SongScope::Music, 20),
            Call::SearchSongs(String::new(), SongScope::Spoken, 100),
        ]
    );

    client.cancel().await.unwrap();
    drop(handle);
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"raw","version":"1"}}}"#;
const CALL_GET_STATUS: &str =
    r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_status"}}"#;
const CALL_BAD_SEEK: &str = r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"seek","arguments":{"time":"soon"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const LIST_TOOLS: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#;

async fn post(port: u16, headers: &[(&str, &str)], body: &'static str) -> (u16, String) {
    let mut request = reqwest::Client::new()
        .post(url(port))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(body);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.send().await.expect("request is answered");
    let status = response.status().as_u16();
    (status, response.text().await.unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread")]
async fn http_security() {
    let (_host, handle) = start();
    let port = handle.port();
    let bearer = format!("Bearer {TOKEN}");
    let auth = ("authorization", bearer.as_str());

    // Positive control: a well-formed request from a local page gets through, and a client
    // that never received a session id (stateless) can keep talking.
    let (status, body) = post(port, &[auth, ("origin", "http://localhost:3000")], INIT).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"vuna\""), "{body}");
    let (status, body) = post(
        port,
        &[auth, ("mcp-protocol-version", "2025-06-18")],
        INITIALIZED,
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let (status, body) = post(
        port,
        &[auth, ("mcp-protocol-version", "2025-06-18")],
        LIST_TOOLS,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("get_status"), "{body}");

    // Tool calls the way a client on an older protocol (like Claude Code) sends them.
    let legacy = [auth, ("mcp-protocol-version", "2025-06-18")];
    let (status, body) = post(port, &legacy, CALL_GET_STATUS).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("tabs") && body.contains("Trip"), "{body}");
    let (status, body) = post(port, &legacy, CALL_BAD_SEEK).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""isError":true"#), "{body}");

    // Missing or wrong token
    assert_eq!(post(port, &[], INIT).await.0, 401);
    assert_eq!(
        post(port, &[("authorization", "Bearer nope")], INIT)
            .await
            .0,
        401
    );
    assert_eq!(post(port, &[("authorization", TOKEN)], INIT).await.0, 401);

    // DNS rebinding: a foreign Host or Origin is refused even with the right token.
    assert_eq!(
        post(port, &[auth, ("host", "evil.example")], INIT).await.0,
        403
    );
    let other_port = format!("127.0.0.1:{}", port.wrapping_add(1));
    assert_eq!(
        post(port, &[auth, ("host", &other_port)], INIT).await.0,
        403
    );
    assert_eq!(
        post(port, &[auth, ("origin", "https://evil.example")], INIT)
            .await
            .0,
        403
    );
    assert_eq!(post(port, &[auth, ("origin", "null")], INIT).await.0, 403);

    // `localhost:<port>` is fine.
    let localhost = format!("localhost:{port}");
    assert_eq!(post(port, &[auth, ("host", &localhost)], INIT).await.0, 200);
}

#[test]
fn port_in_use() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let result = vuna_mcp::spawn(
        Arc::new(MockHost::default()),
        ServerConfig {
            port,
            token: TOKEN.into(),
        },
    );
    assert!(
        matches!(result, Err(Error::PortInUse(p)) if p == port),
        "{result:?}"
    );
}

#[test]
fn empty_token_is_refused() {
    let result = vuna_mcp::spawn(
        Arc::new(MockHost::default()),
        ServerConfig {
            port: 0,
            token: " ".into(),
        },
    );
    assert!(matches!(result, Err(Error::Other(_))), "{result:?}");
}

#[test]
fn drop_frees_the_port() {
    let (_host, handle) = start();
    let port = handle.port();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let client = connect(port).await;
        client.list_all_tools().await.unwrap();
        client.cancel().await.unwrap();
    });
    drop(handle);
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("port is free after drop");
    // And the same port can serve again.
    let again = vuna_mcp::spawn(
        Arc::new(MockHost::default()),
        ServerConfig {
            port,
            token: TOKEN.into(),
        },
    );
    assert!(again.is_ok(), "{again:?}");
}

#[test]
fn drop_does_not_wait_for_a_stuck_host() {
    let (host, handle) = start();
    let port = handle.port();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    // A request whose Host call takes 10 s is in flight when the handle is dropped.
    let pending = runtime.spawn(async move {
        let bearer = format!("Bearer {TOKEN}");
        let init = post(port, &[("authorization", bearer.as_str())], INIT).await;
        assert_eq!(init.0, 200);
        let body = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"pause","arguments":{"tab":7}}}"#;
        post(
            port,
            &[
                ("authorization", bearer.as_str()),
                ("mcp-protocol-version", "2025-06-18"),
            ],
            body,
        )
        .await
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !host.slow_call_started.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "the slow Host call never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    drop(handle);
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "drop took {elapsed:?}");
    drop(pending);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_while_turned_off() {
    let (host, handle) = start();
    let client = connect(handle.port()).await;
    host.refused.store(true, Ordering::SeqCst);
    for (tool, args) in [
        ("get_status", json!({})),
        ("seek", json!({ "time": "1:00" })),
        ("search_library", json!({ "query": "kyoto" })),
        ("search_music", json!({})),
    ] {
        let result = call(&client, tool, args).await;
        assert!(is_error(&result), "{tool} must be refused");
        assert!(
            text(&result).contains("turned off"),
            "{tool}: {}",
            text(&result)
        );
    }
    assert!(host.take_calls().is_empty(), "nothing reached the app");
    host.refused.store(false, Ordering::SeqCst);
    ok_json(&call(&client, "get_status", json!({})).await);
    let _ = client.cancel().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_edit_tools_reach_the_host_with_their_arguments() {
    let (_host, handle) = start();
    let client = connect(handle.port()).await;

    let out = ok_json(&call(&client, "edit_status", json!({})).await);
    assert_eq!(out["op"], "status");
    let out = ok_json(
        &call(
            &client,
            "edit_cut",
            json!({ "ranges": [{ "start": 1.5, "end": 4.0 }], "tab": 3 }),
        )
        .await,
    );
    assert_eq!(out["op"], "cut");
    assert_eq!(out["tab"], 3);
    assert_eq!(out["args"]["ranges"][0]["end"], 4.0);
    let out = ok_json(
        &call(
            &client,
            "edit_sound_fix",
            json!({ "target": "original", "compressor": { "preset": "voice" }, "off": ["noise"] }),
        )
        .await,
    );
    assert_eq!(out["args"]["compressor"]["preset"], "voice");
    assert_eq!(out["args"]["off"][0], "noise");
    assert_eq!(out["args"]["noise"], serde_json::Value::Null);

    // Arguments that make no sense are refused before the host is asked.
    let none = call(&client, "edit_cut", json!({ "ranges": [] })).await;
    assert_eq!(none.is_error, Some(true));
    let nothing = call(&client, "edit_set_sound", json!({ "target": "original" })).await;
    assert_eq!(nothing.is_error, Some(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn memo_tags_and_chapters_over_mcp() {
    let (_host, handle) = start();
    let client = connect(handle.port()).await;

    // Without a path the file of the active tab is used.
    let out = ok_json(&call(&client, "get_memo", json!({})).await);
    assert_eq!(out["path"], "/videos/trip.mkv");
    assert_eq!(out["memo"], Value::Null);

    // The embedded chapters while the memo has fewer than two timestamp lines.
    let out = ok_json(&call(&client, "list_chapters", json!({})).await);
    assert_eq!(out["source"], "embedded");
    assert_eq!(out["count"], 2);
    assert_eq!(out["chapters"][0]["title"], "Intro");
    assert_eq!(out["embedded_known"], true);

    let memo = "Notes\n0:00 Start\n- 12:34 - Middle\n2:00:00 past the end";
    let out = ok_json(&call(&client, "set_memo", json!({ "text": memo })).await);
    assert_eq!(out["chapters_from_memo"], 3);
    let out = ok_json(&call(&client, "get_memo", json!({ "tab": 1 })).await);
    assert_eq!(out["memo"], memo);
    assert_eq!(out["timestamp_lines"], 3);
    // The file is 1:02:03 long: the line past its end is no chapter.
    let out = ok_json(&call(&client, "list_chapters", json!({})).await);
    assert_eq!(out["source"], "memo");
    assert_eq!(out["count"], 2);
    assert_eq!(out["chapters"][1]["time"], 754.0);
    assert_eq!(out["chapters"][1]["time_text"], "12:34");
    assert_eq!(out["chapters"][1]["title"], "Middle");

    // A file that is not open: only the memo is known. Its path is absolute on the platform the
    // tests run on.
    let other = if cfg!(windows) {
        r"C:\videos\other.mp4"
    } else {
        "/videos/other.mp4"
    };
    let out = ok_json(&call(&client, "list_chapters", json!({ "path": other })).await);
    assert_eq!(
        (&out["source"], &out["count"], &out["embedded_known"]),
        (&json!("embedded"), &json!(0), &json!(false))
    );

    // Tags.
    let out = ok_json(&call(&client, "add_tags", json!({ "tags": ["#travel", "kyoto"] })).await);
    assert_eq!(out["tags"][0]["name"], "travel");
    assert_eq!(out["tags"][1]["name"], "kyoto");
    ok_json(
        &call(
            &client,
            "add_tags",
            json!({ "path": other, "tags": ["travel"] }),
        )
        .await,
    );
    let out = ok_json(&call(&client, "list_tags", json!({})).await);
    assert_eq!(out["count"], 2);
    let out = ok_json(&call(&client, "list_file_tags", json!({ "path": other })).await);
    assert_eq!(out["tags"][0]["count"], 2);
    let out = ok_json(&call(&client, "remove_tags", json!({ "tags": ["kyoto"] })).await);
    assert_eq!(out["tags"].as_array().unwrap().len(), 1);
    let out = ok_json(&call(&client, "list_tagged_files", json!({ "tag": "#travel" })).await);
    assert_eq!(out["count"], 2);
    assert_eq!(out["results"][0]["kind"], "video");
    assert_eq!(out["results"][0]["duration_text"], "1:02:03");

    // Refused before the host is asked.
    for (tool, args) in [
        ("add_tags", json!({ "tags": [] })),
        ("add_tags", json!({ "tags": ["#"] })),
        ("get_memo", json!({ "path": "relative/file.mp4" })),
        ("get_memo", json!({ "path": " " })),
        ("list_tagged_files", json!({ "tag": "＃" })),
        ("get_memo", json!({ "tab": 2 })),
    ] {
        let result = call(&client, tool, args.clone()).await;
        assert_eq!(result.is_error, Some(true), "{tool} {args}");
    }
    // An unknown tag is the host's error.
    let none = call(&client, "list_tagged_files", json!({ "tag": "nothing" })).await;
    assert_eq!(none.is_error, Some(true));
    // Clearing.
    let out = ok_json(&call(&client, "set_memo", json!({ "text": "" })).await);
    assert_eq!(out["cleared"], true);
    let out = ok_json(&call(&client, "get_memo", json!({})).await);
    assert_eq!(out["memo"], Value::Null);
}
