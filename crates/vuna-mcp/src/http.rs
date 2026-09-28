//! The HTTP side: a Streamable HTTP endpoint at `/mcp` on 127.0.0.1, behind a guard that checks
//! the `Host` and `Origin` headers (DNS-rebinding protection) and the bearer token.

use crate::tools::VunaServer;
use crate::{Error, Host, ServerConfig};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio_util::sync::CancellationToken;

pub(crate) const PATH: &str = "/mcp";

/// How long in-flight requests get to finish after shutdown is requested.
const GRACEFUL_SHUTDOWN: Duration = Duration::from_secs(2);
/// After that, how long the runtime waits for its tasks (including `Host` calls) before it
/// detaches them.
const RUNTIME_SHUTDOWN: Duration = Duration::from_millis(500);

pub(crate) struct Running {
    pub port: u16,
    pub shutdown: CancellationToken,
    pub thread: JoinHandle<()>,
}

pub(crate) fn start(host: Arc<dyn Host>, config: ServerConfig) -> Result<Running, Error> {
    if config.token.trim().is_empty() {
        return Err(Error::Other("the MCP token must not be empty".into()));
    }
    // Bind here, synchronously, so that "port in use" is reported to the caller and the server is
    // accepting connections by the time `spawn` returns.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            Error::PortInUse(config.port)
        } else {
            Error::Other(format!("cannot listen on 127.0.0.1:{}: {e}", config.port))
        }
    })?;
    let port = listener
        .local_addr()
        .map_err(|e| Error::Other(e.to_string()))?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|e| Error::Other(e.to_string()))?;

    let shutdown = CancellationToken::new();
    let guard = Arc::new(Guard {
        port,
        token: config.token,
    });
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    let thread = std::thread::Builder::new()
        .name("vuna-mcp".into())
        .spawn({
            let shutdown = shutdown.clone();
            move || run(listener, host, guard, shutdown, ready_tx)
        })
        .map_err(|e| Error::Other(format!("cannot start the MCP server thread: {e}")))?;

    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Running {
            port,
            shutdown,
            thread,
        }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(Error::Other(e))
        }
        Err(_) => {
            let _ = thread.join();
            Err(Error::Other(
                "the MCP server thread stopped unexpectedly".into(),
            ))
        }
    }
}

/// The server thread: its own tokio runtime, serving until `shutdown` is cancelled.
fn run(
    listener: TcpListener,
    host: Arc<dyn Host>,
    guard: Arc<Guard>,
    shutdown: CancellationToken,
    ready: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name("vuna-mcp")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready.send(Err(format!("cannot start the MCP runtime: {e}")));
            return;
        }
    };
    runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => l,
            Err(e) => {
                let _ = ready.send(Err(format!("cannot listen: {e}")));
                return;
            }
        };
        let port = guard.port;
        let app = app(host, guard, shutdown.child_token());
        let server =
            axum::serve(listener, app).with_graceful_shutdown(shutdown.clone().cancelled_owned());
        let mut server = tokio::spawn(async move { server.await });
        let _ = ready.send(Ok(()));
        tracing::info!("MCP server listening on http://127.0.0.1:{port}{PATH}");

        tokio::select! {
            result = &mut server => {
                // Only happens if serving fails outright.
                tracing::error!("MCP server stopped: {result:?}");
                return;
            }
            () = shutdown.cancelled() => {}
        }
        if tokio::time::timeout(GRACEFUL_SHUTDOWN, &mut server)
            .await
            .is_err()
        {
            tracing::warn!("MCP server: requests still running after shutdown; dropping them");
            server.abort();
        }
    });
    // Blocking `Host` calls that are still running are detached rather than waited for, so that
    // dropping the handle cannot hang on a call that waits for the (dropping) UI thread.
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
}

fn app(host: Arc<dyn Host>, guard: Arc<Guard>, cancel: CancellationToken) -> axum::Router {
    let port = guard.port;
    let config = StreamableHttpServerConfig::default()
        // Stateless: every POST is answered on its own, as plain JSON. No sessions to keep and
        // no long-lived SSE streams that would hold up shutdown.
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_cancellation_token(cancel)
        // Second line of defense behind `Guard`, which already checked these.
        .with_allowed_hosts([format!("127.0.0.1:{port}"), format!("localhost:{port}")])
        .with_allowed_origins(LOCAL_ORIGINS.iter().map(|o| format!("{o}:*")))
        .enforce_origin_validation();
    let router = VunaServer::router();
    let service: StreamableHttpService<VunaServer, NeverSessionManager> =
        StreamableHttpService::new(
            move || Ok(VunaServer::new(Arc::clone(&host), router.clone())),
            Arc::new(NeverSessionManager::default()),
            config,
        );
    axum::Router::new()
        .route_service(PATH, service)
        .layer(middleware::from_fn_with_state(guard, check))
}

const LOCAL_ORIGINS: [&str; 6] = [
    "http://localhost",
    "https://localhost",
    "http://127.0.0.1",
    "https://127.0.0.1",
    "http://[::1]",
    "https://[::1]",
];

struct Guard {
    port: u16,
    token: String,
}

async fn check(State(guard): State<Arc<Guard>>, request: Request, next: Next) -> Response {
    match guard.check(request.headers()) {
        Ok(()) => next.run(request).await,
        Err(rejection) => {
            tracing::warn!("MCP request rejected: {}", rejection.message);
            rejection.into_response()
        }
    }
}

struct Rejection {
    status: StatusCode,
    message: &'static str,
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let mut response = (self.status, self.message).into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer realm=\"vuna\""),
            );
        }
        response
    }
}

impl Guard {
    /// Host and Origin first (403), then the token (401).
    fn check(&self, headers: &HeaderMap) -> Result<(), Rejection> {
        let forbidden = |message| Rejection {
            status: StatusCode::FORBIDDEN,
            message,
        };
        let host = headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .ok_or(forbidden("Forbidden: missing Host header"))?;
        if !self.host_allowed(host) {
            return Err(forbidden("Forbidden: Host header is not allowed"));
        }
        for origin in headers.get_all(header::ORIGIN) {
            if !origin.to_str().is_ok_and(is_local_origin) {
                return Err(forbidden("Forbidden: Origin is not allowed"));
            }
        }

        let unauthorized = |message| Rejection {
            status: StatusCode::UNAUTHORIZED,
            message,
        };
        let value = headers
            .get(header::AUTHORIZATION)
            .ok_or(unauthorized("Unauthorized: missing bearer token"))?;
        let token = value
            .to_str()
            .ok()
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim())
            .ok_or(unauthorized("Unauthorized: expected a bearer token"))?;
        if bool::from(token.as_bytes().ct_eq(self.token.as_bytes())) {
            Ok(())
        } else {
            Err(unauthorized("Unauthorized: wrong token"))
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        let port = self.port;
        host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
    }
}

/// `http(s)://localhost`, `127.0.0.1` or `[::1]`, any port, nothing else.
fn is_local_origin(origin: &str) -> bool {
    let Ok(uri) = origin.trim().parse::<Uri>() else {
        return false;
    };
    let Some(authority) = uri.authority() else {
        return false;
    };
    matches!(uri.scheme_str(), Some("http" | "https"))
        && !authority.as_str().contains('@')
        && matches!(uri.path(), "" | "/")
        && uri.query().is_none()
        && matches!(
            authority.host().to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "[::1]"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard {
            port: 47811,
            token: "secret".into(),
        }
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn status(pairs: &[(&'static str, &str)]) -> Option<StatusCode> {
        guard().check(&headers(pairs)).err().map(|r| r.status)
    }

    #[test]
    fn origins() {
        for ok in [
            "http://localhost",
            "http://localhost:3000",
            "https://127.0.0.1:8443",
            "http://[::1]:5173",
            "HTTP://LOCALHOST:80",
        ] {
            assert!(is_local_origin(ok), "{ok}");
        }
        for bad in [
            "null",
            "http://evil.example",
            "http://localhost.evil.example",
            "http://127.0.0.2",
            "file://localhost",
            "http://user@localhost",
            "",
        ] {
            assert!(!is_local_origin(bad), "{bad}");
        }
    }

    #[test]
    fn guard_rules() {
        let auth = ("authorization", "Bearer secret");
        assert_eq!(status(&[("host", "127.0.0.1:47811"), auth]), None);
        assert_eq!(status(&[("host", "LOCALHOST:47811"), auth]), None);
        assert_eq!(
            status(&[
                ("host", "localhost:47811"),
                ("authorization", "bearer secret")
            ]),
            None
        );
        assert_eq!(
            status(&[
                ("host", "127.0.0.1:47811"),
                ("origin", "http://localhost:3000"),
                auth
            ]),
            None
        );
        let forbidden = Some(StatusCode::FORBIDDEN);
        assert_eq!(status(&[("host", "evil.example:47811"), auth]), forbidden);
        assert_eq!(status(&[("host", "127.0.0.1:1234"), auth]), forbidden);
        assert_eq!(status(&[("host", "127.0.0.1"), auth]), forbidden);
        assert_eq!(status(&[auth]), forbidden);
        assert_eq!(
            status(&[
                ("host", "127.0.0.1:47811"),
                ("origin", "https://evil.example"),
                auth
            ]),
            forbidden
        );
        let unauthorized = Some(StatusCode::UNAUTHORIZED);
        assert_eq!(status(&[("host", "127.0.0.1:47811")]), unauthorized);
        assert_eq!(
            status(&[
                ("host", "127.0.0.1:47811"),
                ("authorization", "Bearer secreT")
            ]),
            unauthorized
        );
        assert_eq!(
            status(&[
                ("host", "127.0.0.1:47811"),
                ("authorization", "Basic secret")
            ]),
            unauthorized
        );
        assert_eq!(
            status(&[
                ("host", "127.0.0.1:47811"),
                ("authorization", "Bearer secret2")
            ]),
            unauthorized
        );
    }
}
