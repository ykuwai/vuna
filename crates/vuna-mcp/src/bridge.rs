//! `vuna mcp`: a standard stdio MCP server that forwards to the running app.
//!
//! MCP clients start `vuna mcp` as a child process and talk JSON-RPC over its stdin/stdout. The
//! bridge answers `initialize` itself and forwards `tools/list` and `tools/call` to the app's
//! Streamable HTTP endpoint on 127.0.0.1 (with the bearer token, which the user never sees).
//! Results and errors pass through untouched, so the bridge cannot drift from the in-app server.
//!
//! The app may not be running, or may restart between calls: the connection to it is made
//! lazily, per call, and remade when it breaks. `tools/list` works without the app (the tool
//! definitions come from the same code the app serves); a tool call starts the app if it can.
//!
//! stdout carries the protocol, so everything else goes to stderr (`tracing`, set up by the
//! caller to write there).

use crate::{Error, tools};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientCapabilities, ClientConfig,
    ContentBlock, Implementation, ListToolsResult, PaginatedRequestParams, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleClient, RoleServer, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ErrorData as McpError, ServerHandler, ServiceError, ServiceExt};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

/// How long a tool call waits for a just-started app to open its port.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the port is probed while waiting.
const LAUNCH_POLL: Duration = Duration::from_millis(100);
/// Handshake with the app's HTTP endpoint (it does not involve the UI thread).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// `tools/list` only tries a quick connect; otherwise it answers from the built-in list.
const LIST_CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// On exit, how long the runtime waits for its tasks (the stdin reader among them).
const RUNTIME_SHUTDOWN: Duration = Duration::from_millis(500);

/// The tool error when the app is down and starting it did not help.
pub(crate) const NOT_RUNNING: &str = "vuna isn't running and could not be started";

/// Starts the app (for example by spawning the vuna executable). Must return promptly.
pub type LaunchApp = Box<dyn Fn() -> std::io::Result<()> + Send + Sync>;

/// Settings for [`run_stdio_bridge`].
pub struct BridgeConfig {
    /// The app's MCP port (127.0.0.1).
    pub port: u16,
    /// The app's MCP token, sent as `Authorization: Bearer <token>`.
    pub token: String,
    /// Called when a tool call finds the app not running. Should start vuna detached, without
    /// arguments and with stdin/stdout/stderr set to null: a child that inherits the bridge's
    /// stdout would write into the protocol stream. `None` = report that vuna is not running.
    pub launch_app: Option<LaunchApp>,
}

impl std::fmt::Debug for BridgeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the token.
        f.debug_struct("BridgeConfig")
            .field("port", &self.port)
            .field("launch_app", &self.launch_app.is_some())
            .finish_non_exhaustive()
    }
}

/// Serves MCP on this process's stdin/stdout until the client disconnects. Blocking; runs its
/// own tokio runtime. This is what `vuna mcp` runs.
pub fn run_stdio_bridge(config: BridgeConfig) -> Result<(), Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name("vuna-mcp-bridge")
        .build()
        .map_err(|e| Error::Other(format!("cannot start the MCP runtime: {e}")))?;
    let result = runtime.block_on(serve_bridge(
        config,
        tokio::io::stdin(),
        tokio::io::stdout(),
    ));
    // tokio's stdin reader is a blocking task that only ends at EOF; don't wait for it.
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
    result
}

/// [`run_stdio_bridge`] on any byte streams, inside an existing tokio runtime (with time and IO
/// enabled). Returns when the client disconnects.
pub async fn serve_bridge<R, W>(config: BridgeConfig, reader: R, writer: W) -> Result<(), Error>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    run_bridge_on(Bridge::new(config, LAUNCH_TIMEOUT)?, reader, writer).await
}

pub(crate) async fn run_bridge_on<R, W>(bridge: Bridge, reader: R, writer: W) -> Result<(), Error>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let service = bridge
        .serve((reader, writer))
        .await
        .map_err(|e| Error::Other(format!("MCP handshake on stdio failed: {e}")))?;
    let reason = service
        .waiting()
        .await
        .map_err(|e| Error::Other(format!("MCP bridge stopped: {e}")))?;
    tracing::debug!("MCP bridge finished: {reason:?}");
    Ok(())
}

type Client = RunningService<RoleClient, ClientConfig>;

pub(crate) struct Bridge {
    port: u16,
    token: String,
    launch_app: Option<Arc<dyn Fn() -> std::io::Result<()> + Send + Sync>>,
    launch_timeout: Duration,
    http: reqwest::Client,
    /// The connection to the app, if one is up. Also serializes connecting and launching, so
    /// that concurrent calls start the app once.
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
}

impl Bridge {
    pub(crate) fn new(config: BridgeConfig, launch_timeout: Duration) -> Result<Self, Error> {
        if config.token.trim().is_empty() {
            return Err(Error::Other("the MCP token must not be empty".into()));
        }
        let http = reqwest::Client::builder()
            // The bearer token must never go to a proxy (clients pass HTTP_PROXY through).
            .no_proxy()
            // As rmcp's default client: no idle pooling (avoids delayed-ACK stalls) and no
            // redirects (which would replay the token elsewhere).
            .pool_max_idle_per_host(0)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::Other(format!("cannot create the HTTP client: {e}")))?;
        Ok(Bridge {
            port: config.port,
            token: config.token,
            launch_app: config.launch_app.map(Arc::from),
            launch_timeout,
            http,
            client: tokio::sync::Mutex::new(None),
        })
    }

    /// A fresh MCP session with the app. Fails fast if nothing listens on the port.
    async fn connect(&self, timeout: Duration) -> Result<Client, String> {
        let transport = StreamableHttpClientTransport::with_client(
            self.http.clone(),
            StreamableHttpClientTransportConfig::with_uri(format!(
                "http://127.0.0.1:{}{}",
                self.port,
                crate::http::PATH
            ))
            .auth_header(self.token.clone()),
        );
        let info = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("vuna-mcp-bridge", env!("CARGO_PKG_VERSION")),
        );
        match tokio::time::timeout(timeout, info.serve(transport)).await {
            Ok(Ok(client)) => Ok(client),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("the app did not answer in time".into()),
        }
    }

    /// Whether something accepts connections on the app's port.
    async fn port_open(&self) -> bool {
        let connect = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        matches!(
            tokio::time::timeout(Duration::from_millis(500), connect).await,
            Ok(Ok(_))
        )
    }

    /// The live connection, or a new one. If the app is not running and `may_launch` is set (and
    /// there is a launcher), starts it, waits for its port and clears `may_launch`. Errors are
    /// tool error messages.
    async fn client(&self, may_launch: &mut bool) -> Result<Arc<Client>, String> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref()
            && !client.is_transport_closed()
        {
            return Ok(Arc::clone(client));
        }
        *slot = None;
        let client = Arc::new(self.connect_or_launch(may_launch).await?);
        *slot = Some(Arc::clone(&client));
        Ok(client)
    }

    async fn connect_or_launch(&self, may_launch: &mut bool) -> Result<Client, String> {
        let port = self.port;
        let first = match self.connect(CONNECT_TIMEOUT).await {
            Ok(client) => return Ok(client),
            Err(e) => e,
        };
        if self.port_open().await {
            // Something is there but the MCP session failed: a wrong token, another program
            // on the port, ... Starting another vuna would not help.
            return Err(format!(
                "cannot connect to vuna on 127.0.0.1:{port}: {first}"
            ));
        }
        tracing::info!("vuna is not answering on 127.0.0.1:{port}: {first}");
        let launcher = match (&self.launch_app, *may_launch) {
            (Some(launcher), true) => Arc::clone(launcher),
            (Some(_), false) => {
                return Err(format!(
                    "{NOT_RUNNING}: it stopped answering on 127.0.0.1:{port}"
                ));
            }
            (None, _) => {
                return Err(format!(
                    "vuna isn't running (nothing answers on 127.0.0.1:{port}); start vuna and \
                     try again"
                ));
            }
        };
        *may_launch = false;
        tracing::info!("starting vuna");
        match tokio::task::spawn_blocking(move || launcher()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("{NOT_RUNNING}: {e}")),
            Err(e) => return Err(format!("{NOT_RUNNING}: the launcher failed: {e}")),
        }
        let deadline = Instant::now() + self.launch_timeout;
        while !self.port_open().await {
            if Instant::now() >= deadline {
                return Err(format!(
                    "{NOT_RUNNING}: nothing answered on 127.0.0.1:{port} within {} s",
                    self.launch_timeout.as_secs_f32()
                ));
            }
            tokio::time::sleep(LAUNCH_POLL).await;
        }
        self.connect(CONNECT_TIMEOUT)
            .await
            .map_err(|e| format!("{NOT_RUNNING}: {e}"))
    }

    /// Drops `client` if it is still the current connection, so the next call reconnects.
    async fn forget(&self, client: &Arc<Client>) {
        let mut slot = self.client.lock().await;
        if slot.as_ref().is_some_and(|c| Arc::ptr_eq(c, client)) {
            *slot = None;
        }
    }

    /// For `tools/list`: the live connection or a quick new one, but never waiting behind a
    /// launch and never starting the app (clients list tools every time they start).
    async fn client_for_listing(&self) -> Option<Arc<Client>> {
        let mut slot = self.client.try_lock().ok()?;
        if let Some(client) = slot.as_ref()
            && !client.is_transport_closed()
        {
            return Some(Arc::clone(client));
        }
        let client = Arc::new(self.connect(LIST_CONNECT_TIMEOUT).await.ok()?);
        *slot = Some(Arc::clone(&client));
        Some(client)
    }
}

/// Transport failures are worth one reconnect (for tools that may be retried, see
/// [`may_retry`]); anything else is the call's real outcome.
fn is_transport_error(e: &ServiceError) -> bool {
    matches!(
        e,
        ServiceError::TransportSend(_) | ServiceError::TransportClosed
    )
}

/// Whether a call of `tool` may be sent again after a transport error.
///
/// A transport error does not tell whether the app received the call: the connection may have
/// broken after the tool ran. Sending it again is only safe when running it twice has the same
/// effect as once, which the tool's annotations state: read-only tools (`get_status`,
/// `list_bookmarks`, `search_library`) and idempotent ones that set a state (`play`, `pause`,
/// `set_speed`, `set_volume`, ...). Everything else is sent once: tools that create things
/// (`add_bookmark`), `open` (reloads the video and starts a new viewing session) and relative
/// or toggling ones (`toggle_pause`, relative `seek`, chapter steps). New tools follow their
/// annotations, so a tool must only claim `idempotent_hint` if repeating it is harmless.
/// Unknown tools are never retried.
fn may_retry(tool: &str) -> bool {
    tools::tool_list()
        .into_iter()
        .find(|t| t.name == tool)
        .and_then(|t| t.annotations)
        .is_some_and(|a| a.read_only_hint == Some(true) || a.idempotent_hint == Some(true))
}

fn tool_error(message: String) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(message)]).into()
}

impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        tools::server_info()
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        if let Some(client) = self.client_for_listing().await {
            match client.list_tools(request).await {
                Ok(list) => return Ok(list),
                Err(ServiceError::McpError(e)) => return Err(e),
                Err(e) => {
                    tracing::info!("listing tools through vuna failed: {e}");
                    self.forget(&client).await;
                }
            }
        }
        Ok(ListToolsResult::with_all_items(tools::tool_list()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::tool_list().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        // Start the app at most once per call.
        let mut may_launch = true;
        let mut last_error = None;
        for _attempt in 0..2 {
            let client = match self.client(&mut may_launch).await {
                Ok(client) => client,
                Err(message) => return Ok(tool_error(message)),
            };
            match client.call_tool_once(request.clone()).await {
                Ok(response) => return Ok(response),
                Err(ServiceError::McpError(e)) => return Err(e),
                Err(e) if is_transport_error(&e) => {
                    // Typically: the app quit or restarted since the last call.
                    self.forget(&client).await;
                    if !may_retry(&request.name) {
                        tracing::info!("tool call to vuna failed, not retrying: {e}");
                        return Ok(tool_error(format!(
                            "lost the connection to vuna: {e}. The call may or may not have \
                             taken effect; check (for example with get_status or \
                             list_bookmarks) before trying again"
                        )));
                    }
                    tracing::info!("tool call to vuna failed, reconnecting: {e}");
                    last_error = Some(e);
                }
                Err(e) => return Ok(tool_error(format!("vuna did not answer: {e}"))),
            }
        }
        let detail = last_error.map_or_else(String::new, |e| format!(": {e}"));
        Ok(tool_error(format!("lost the connection to vuna{detail}")))
    }
}

/// The command that registers vuna with Claude Code: `claude mcp add vuna -- "<exe>" mcp`.
pub fn claude_add_command(exe: &Path) -> String {
    let exe = exe.to_string_lossy().replace('"', "\\\"");
    format!("claude mcp add vuna -- \"{exe}\" mcp")
}

/// A generic MCP client configuration (`mcp.json`) that runs `<exe> mcp`.
pub fn mcp_json(exe: &Path) -> String {
    let config = serde_json::json!({
        "mcpServers": {
            "vuna": {
                "command": exe.to_string_lossy(),
                "args": ["mcp"],
            }
        }
    });
    serde_json::to_string_pretty(&config).expect("a JSON value always serializes")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A port nobody listens on (very likely).
    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    async fn bridged(bridge: Bridge) -> RunningService<RoleClient, ClientConfig> {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (reader, writer) = tokio::io::split(server_io);
        tokio::spawn(run_bridge_on(bridge, reader, writer));
        ClientConfig::default()
            .serve(client_io)
            .await
            .expect("client connects to the bridge")
    }

    fn text(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect()
    }

    #[tokio::test]
    async fn launch_that_brings_nothing_up_is_reported() {
        let launches = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&launches);
        let config = BridgeConfig {
            port: free_port(),
            token: "t".into(),
            launch_app: Some(Box::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        };
        let client = bridged(Bridge::new(config, Duration::from_millis(300)).unwrap()).await;

        // Listing works offline and does not start the app.
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools, tools::tool_list());
        assert_eq!(launches.load(Ordering::SeqCst), 0);

        let result = client
            .call_tool(CallToolRequestParams::new("play"))
            .await
            .expect("a tool error, not a protocol error");
        assert_eq!(result.is_error, Some(true));
        assert!(text(&result).contains(NOT_RUNNING), "{}", text(&result));
        assert!(text(&result).contains("within"), "{}", text(&result));
        assert_eq!(launches.load(Ordering::SeqCst), 1, "launched once per call");
        client.cancel().await.unwrap();
    }

    #[tokio::test]
    async fn failing_launcher_is_reported() {
        let config = BridgeConfig {
            port: free_port(),
            token: "t".into(),
            launch_app: Some(Box::new(|| Err(std::io::Error::other("no such file")))),
        };
        let client = bridged(Bridge::new(config, LAUNCH_TIMEOUT).unwrap()).await;
        let result = client
            .call_tool(CallToolRequestParams::new("play"))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        let message = text(&result);
        assert!(
            message.contains(NOT_RUNNING) && message.contains("no such file"),
            "{message}"
        );
        client.cancel().await.unwrap();
    }

    #[tokio::test]
    async fn without_launcher_the_call_says_vuna_is_not_running() {
        let config = BridgeConfig {
            port: free_port(),
            token: "t".into(),
            launch_app: None,
        };
        let client = bridged(Bridge::new(config, LAUNCH_TIMEOUT).unwrap()).await;
        let info = client.peer_info().unwrap();
        assert_eq!(
            info.server_info.as_ref().map(|i| i.name.as_str()),
            Some("vuna")
        );
        assert_eq!(info.instructions.as_deref(), Some(tools::INSTRUCTIONS));
        let result = client
            .call_tool(CallToolRequestParams::new("play"))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert!(
            text(&result).contains("vuna isn't running"),
            "{}",
            text(&result)
        );
        client.cancel().await.unwrap();
    }

    #[test]
    fn only_repeatable_tools_are_retried() {
        for tool in [
            "get_status",
            "list_bookmarks",
            "search_library",
            "play",
            "pause",
        ] {
            assert!(may_retry(tool), "{tool} should be retried");
        }
        for tool in [
            "add_bookmark",
            "open",
            "toggle_pause",
            "seek",
            "next_chapter",
            "nope",
        ] {
            assert!(!may_retry(tool), "{tool} must not be retried");
        }
        // Every tool is classified on purpose: its annotations say either way.
        for tool in tools::tool_list() {
            assert!(
                tool.annotations.is_some(),
                "{} has no annotations",
                tool.name
            );
        }
    }

    #[test]
    fn empty_token_is_refused() {
        let config = BridgeConfig {
            port: 1,
            token: " ".into(),
            launch_app: None,
        };
        assert!(Bridge::new(config, LAUNCH_TIMEOUT).is_err());
    }

    #[test]
    fn debug_hides_the_token() {
        let config = BridgeConfig {
            port: 1,
            token: "secret-token".into(),
            launch_app: None,
        };
        assert!(!format!("{config:?}").contains("secret-token"));
    }
}
