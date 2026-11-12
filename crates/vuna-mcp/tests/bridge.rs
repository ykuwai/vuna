//! The stdio bridge (`vuna mcp`), end to end: rmcp's client talks to the bridge over in-memory
//! pipes, the bridge talks to a real HTTP server with a mock `Host`. Whatever the bridge answers
//! must match what the HTTP server answers directly.

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::{RoleClient, RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vuna_core::{
    AppStatus, Bookmark, MediaInfo, PlayerCommand, PlayerState, SeekTarget, TabId, TabStatus,
};
use vuna_mcp::{BridgeConfig, Host, SearchHit, SearchOptions, ServerConfig, ServerHandle};

const TOKEN: &str = "bridge-test-token-42";
const BROKEN_TAB: TabId = 99;

type Client = RunningService<RoleClient, ClientConfig>;

#[derive(Default)]
struct MockHost {
    applied: Mutex<Vec<(Option<TabId>, PlayerCommand)>>,
}

impl MockHost {
    fn take(&self) -> Vec<(Option<TabId>, PlayerCommand)> {
        std::mem::take(&mut *self.applied.lock().unwrap())
    }
}

impl Host for MockHost {
    fn status(&self) -> AppStatus {
        AppStatus {
            browse_tabs: Vec::new(),
            windows: Vec::new(),
            tabs: vec![TabStatus {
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
                        id: None,
                        width: None,
                        height: None,
                    }),
                    position: 754.25,
                    ..PlayerState::default()
                },
            }],
        }
    }

    fn apply(&self, tab: Option<TabId>, cmd: PlayerCommand) -> Result<(), String> {
        if tab == Some(BROKEN_TAB) {
            return Err(format!("no tab {BROKEN_TAB}"));
        }
        self.applied.lock().unwrap().push((tab, cmd));
        Ok(())
    }

    fn bookmarks(&self, _tab: Option<TabId>) -> Result<Vec<Bookmark>, String> {
        Ok(Vec::new())
    }

    fn add_bookmark(
        &self,
        _tab: Option<TabId>,
        _time: Option<f64>,
        _title: Option<String>,
    ) -> Result<Bookmark, String> {
        Err("read-only mock".into())
    }

    fn search(
        &self,
        _query: &str,
        _limit: usize,
        _options: &SearchOptions,
    ) -> Result<Vec<SearchHit>, String> {
        Ok(Vec::new())
    }
}

fn spawn_server(host: Arc<MockHost>, port: u16) -> ServerHandle {
    vuna_mcp::spawn(
        host,
        ServerConfig {
            port,
            token: TOKEN.into(),
        },
    )
    .expect("server starts")
}

/// A port nobody listens on (very likely).
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

async fn direct(port: u16) -> Client {
    let transport = StreamableHttpClientTransport::from_config(
        StreamableHttpClientTransportConfig::with_uri(format!("http://127.0.0.1:{port}/mcp"))
            .auth_header(TOKEN),
    );
    ClientConfig::default()
        .serve(transport)
        .await
        .expect("direct client connects")
}

/// A client talking to a bridge (on in-memory pipes) that forwards to `port`.
async fn bridged(config: BridgeConfig) -> Client {
    let (client_io, bridge_io) = tokio::io::duplex(64 * 1024);
    let (reader, writer) = tokio::io::split(bridge_io);
    tokio::spawn(async move {
        if let Err(e) = vuna_mcp::serve_bridge(config, reader, writer).await {
            eprintln!("bridge: {e}");
        }
    });
    ClientConfig::default()
        .serve(client_io)
        .await
        .expect("client connects to the bridge")
}

fn config(port: u16) -> BridgeConfig {
    BridgeConfig {
        port,
        token: TOKEN.into(),
        launch_app: None,
    }
}

/// A tool call's outcome as JSON: the result, or the JSON-RPC error.
async fn call(client: &Client, tool: &'static str, args: Value) -> Value {
    let mut params = CallToolRequestParams::new(tool);
    if let Value::Object(args) = args {
        params = params.with_arguments(args);
    }
    let outcome = tokio::time::timeout(Duration::from_secs(20), client.call_tool(params))
        .await
        .unwrap_or_else(|_| panic!("{tool} timed out"));
    match outcome {
        Ok(result) => json!({ "result": result }),
        Err(ServiceError::McpError(e)) => json!({ "error": e }),
        Err(e) => panic!("{tool}: transport failure {e}"),
    }
}

async fn tools(client: &Client) -> Value {
    serde_json::to_value(client.list_all_tools().await.expect("tools/list")).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_is_a_transparent_proxy() {
    let host = Arc::new(MockHost::default());
    let handle = spawn_server(host.clone(), 0);
    let port = handle.port();
    let direct = direct(port).await;
    let bridge = bridged(config(port)).await;

    let info = bridge.peer_info().expect("server info");
    let direct_info = direct.peer_info().unwrap();
    assert_eq!(info.server_info, direct_info.server_info);
    assert_eq!(info.instructions, direct_info.instructions);
    assert_eq!(info.capabilities.tools, direct_info.capabilities.tools);

    assert_eq!(tools(&bridge).await, tools(&direct).await);

    let cases = [
        ("get_status", json!({})),
        ("seek", json!({ "time": "1:00" })),
        ("seek", json!({ "time": "soon" })),
        ("pause", json!({ "tab": BROKEN_TAB })),
        ("set_volume", json!({ "volume": 150 })),
        ("play", Value::Null),
        ("add_bookmark", json!({})),
        ("no_such_tool", json!({})),
        ("seek", json!({ "wrong": 1 })),
    ];
    for (tool, args) in cases {
        let via_bridge = call(&bridge, tool, args.clone()).await;
        let via_http = call(&direct, tool, args.clone()).await;
        assert_eq!(via_bridge, via_http, "{tool} {args}");
    }
    // Each successful command reached the app once per client.
    let seek = PlayerCommand::Seek(SeekTarget::Absolute(60.0));
    assert_eq!(
        host.take(),
        [
            (None, seek.clone()),
            (None, seek),
            (None, PlayerCommand::Play),
            (None, PlayerCommand::Play),
        ]
    );
    // Sanity: the outcomes are what the direct server says they are.
    let status = call(&bridge, "get_status", json!({})).await;
    assert!(status.to_string().contains("12:34"), "{status}");
    let failed = call(&bridge, "pause", json!({ "tab": BROKEN_TAB })).await;
    assert_eq!(failed["result"]["isError"], true, "{failed}");

    bridge.cancel().await.unwrap();
    direct.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_list_works_while_the_app_is_down() {
    let port = free_port();
    let launches = Arc::new(AtomicUsize::new(0));
    let counter = launches.clone();
    let bridge = bridged(BridgeConfig {
        launch_app: Some(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::other("not in this test"))
        })),
        ..config(port)
    })
    .await;
    let offline = tools(&bridge).await;
    assert_eq!(
        launches.load(Ordering::SeqCst),
        0,
        "listing never starts vuna"
    );

    // The built-in list is exactly what the app serves.
    let handle = spawn_server(Arc::new(MockHost::default()), 0);
    let direct = direct(handle.port()).await;
    assert_eq!(offline, tools(&direct).await);
    assert!(offline.as_array().is_some_and(|t| t.len() > 10));

    bridge.cancel().await.unwrap();
    direct.cancel().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_call_starts_the_app() {
    let port = free_port();
    let host = Arc::new(MockHost::default());
    let server: Arc<Mutex<Option<ServerHandle>>> = Arc::default();
    let launches = Arc::new(AtomicUsize::new(0));
    let launch_app = {
        let (host, server, launches) = (host.clone(), server.clone(), launches.clone());
        move || {
            launches.fetch_add(1, Ordering::SeqCst);
            // Like the real app: the port opens a little after the launcher returns.
            let (host, server) = (host.clone(), server.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                *server.lock().unwrap() = Some(spawn_server(host, port));
            });
            Ok(())
        }
    };
    let bridge = bridged(BridgeConfig {
        launch_app: Some(Box::new(launch_app)),
        ..config(port)
    })
    .await;

    let result = call(&bridge, "play", json!({})).await;
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(launches.load(Ordering::SeqCst), 1);
    assert_eq!(host.take(), [(None, PlayerCommand::Play)]);

    // Running now: no second launch.
    call(&bridge, "pause", json!({})).await;
    assert_eq!(launches.load(Ordering::SeqCst), 1);
    assert_eq!(host.take(), [(None, PlayerCommand::Pause)]);

    bridge.cancel().await.unwrap();
    drop(server.lock().unwrap().take());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_app_may_restart_between_calls() {
    let host = Arc::new(MockHost::default());
    let handle = spawn_server(host.clone(), 0);
    let port = handle.port();
    let bridge = bridged(config(port)).await;

    call(&bridge, "play", json!({})).await;
    assert_eq!(host.take(), [(None, PlayerCommand::Play)]);

    // The app quits: the call reports it (no launcher here) ...
    drop(handle);
    let down = call(&bridge, "pause", json!({})).await;
    assert_eq!(down["result"]["isError"], true, "{down}");
    assert!(down.to_string().contains("vuna isn't running"), "{down}");

    // ... and comes back on the same port: the next call reconnects.
    let host = Arc::new(MockHost::default());
    let handle = spawn_server(host.clone(), port);
    let up = call(&bridge, "pause", json!({})).await;
    assert_eq!(up["result"]["isError"], false, "{up}");
    assert_eq!(host.take(), [(None, PlayerCommand::Pause)]);

    // Restarting under a live connection is fine too.
    drop(handle);
    let host = Arc::new(MockHost::default());
    let _handle = spawn_server(host.clone(), port);
    let again = call(&bridge, "play", json!({})).await;
    assert_eq!(again["result"]["isError"], false, "{again}");
    assert_eq!(host.take(), [(None, PlayerCommand::Play)]);

    bridge.cancel().await.unwrap();
}

#[test]
fn a_wrong_token_is_reported_without_launching() {
    let handle = spawn_server(Arc::new(MockHost::default()), 0);
    let launches = Arc::new(AtomicUsize::new(0));
    let counter = launches.clone();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let bridge = bridged(BridgeConfig {
            port: handle.port(),
            token: "not-the-token".into(),
            launch_app: Some(Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        })
        .await;
        let result = call(&bridge, "play", json!({})).await;
        assert_eq!(result["result"]["isError"], true, "{result}");
        assert!(
            result.to_string().contains("cannot connect to vuna"),
            "{result}"
        );
        bridge.cancel().await.unwrap();
    });
    assert_eq!(launches.load(Ordering::SeqCst), 0);
}

#[test]
fn claude_add_command() {
    assert_eq!(
        vuna_mcp::claude_add_command(Path::new("/opt/vuna/bin/vuna")),
        r#"claude mcp add vuna -- "/opt/vuna/bin/vuna" mcp"#
    );
    assert_eq!(
        vuna_mcp::claude_add_command(Path::new(r"C:\Program Files\vuna\vuna.exe")),
        r#"claude mcp add vuna -- "C:\Program Files\vuna\vuna.exe" mcp"#
    );
    assert_eq!(
        vuna_mcp::claude_add_command(Path::new("/Applications/vuna.app/Contents/MacOS/vuna")),
        r#"claude mcp add vuna -- "/Applications/vuna.app/Contents/MacOS/vuna" mcp"#
    );
}

#[test]
fn mcp_json() {
    let windows = r"C:\Program Files\vuna\vuna.exe";
    let text = vuna_mcp::mcp_json(Path::new(windows));
    // Backslashes are escaped in the JSON text ...
    assert!(
        text.contains(r#""command": "C:\\Program Files\\vuna\\vuna.exe""#),
        "{text}"
    );
    // ... and read back as the original path.
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        parsed,
        json!({ "mcpServers": { "vuna": { "command": windows, "args": ["mcp"] } } })
    );
    // Pretty-printed, for pasting into a config file.
    assert!(text.contains('\n'), "{text}");

    let unix: Value =
        serde_json::from_str(&vuna_mcp::mcp_json(Path::new("/usr/bin/vuna"))).unwrap();
    assert_eq!(unix["mcpServers"]["vuna"]["command"], "/usr/bin/vuna");
}
