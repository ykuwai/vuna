//! The temporary HTTP server that hands one file to a receiver (design `design-cast.md`, chapter
//! 4). A receiver does not receive a stream: it is given a URL and fetches the file itself, with
//! `Range` requests for every seek.
//!
//! What it does and does not do:
//! - One server per send, one send at a time ([`SessionSlot`]). It exists only while the
//!   [`MediaServer`] value lives; dropping it closes the socket and forgets the token.
//! - It binds to one address, the interface that reaches the receiver ([`interface_toward`]),
//!   and refuses an address that is not private ([`check_bindable`]). Never `0.0.0.0`.
//! - The only paths are `/c/<token>/video.<ext>`, `/c/<token>/sub.vtt` and, for a DLNA send,
//!   `/c/<token>/sub.srt`. The token is 192
//!   random bits. The path is looked up in a table of three entries at most, never joined to a directory,
//!   so there is nothing to traverse and no listing. Everything else, with any method, is a
//!   404 without a body that tells anything.
//! - `Access-Control-Allow-Origin: *` is sent only on answers for a valid token (a Cast receiver
//!   needs it for the subtitle track). A wrong token gets no CORS header.
//! - For a DLNA renderer ([`ServeConfig::dlna`]) the video answers also carry
//!   `contentFeatures.dlna.org` and `transferMode.dlna.org` (and `CaptionInfo.sec` for the
//!   subtitle on devices that ask for it). `HEAD` answers carry the same headers, as DLNA
//!   renderers probe with it.
//! - With `allowed_peer` set, connections from any other address are closed at accept.
//! - The log (`VUNA_LOG=vuna_cast=info`) names the peer, the role (`video` or `sub`), the
//!   method, the `Range` and the status, never the token (design 4.10).
//!
//! The server runs on a thread of its own with its own current-thread tokio runtime, as the MCP
//! server does. The Cast connection (`cast`) uses plain threads, so tokio stays inside the two
//! server threads.

use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener as StdTcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf};
use tokio::net::TcpListener;
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;

use crate::subtitle::Subtitle;

/// Bytes per read of the file.
const CHUNK: usize = 256 * 1024;
/// How long running requests get to finish when the server is closed.
const GRACEFUL: Duration = Duration::from_millis(800);
const RUNTIME_SHUTDOWN: Duration = Duration::from_millis(500);
/// Random bytes in a token (192 bits; the design asks for at least 128).
const TOKEN_BYTES: usize = 24;

#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    /// A send is already running (one at a time, D-205).
    #[error("a send is already running")]
    Busy,
    #[error("{0} is not a private address, the server will not listen there")]
    NotPrivate(IpAddr),
    #[error("{0}")]
    File(String),
    #[error("cannot listen on {addr}: {source}")]
    Bind { addr: IpAddr, source: io::Error },
    #[error("{0}")]
    Other(String),
}

/// Allows one send at a time. The app keeps one (or uses [`SessionSlot::global`]); tests make
/// their own so they can run side by side.
#[derive(Clone, Debug, Default)]
pub struct SessionSlot(Arc<AtomicBool>);

impl SessionSlot {
    pub fn new() -> SessionSlot {
        SessionSlot::default()
    }

    /// The slot of the whole process.
    pub fn global() -> SessionSlot {
        static SLOT: OnceLock<SessionSlot> = OnceLock::new();
        SLOT.get_or_init(SessionSlot::new).clone()
    }

    pub fn is_busy(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn acquire(&self) -> Option<SlotGuard> {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then(|| SlotGuard(self.0.clone()))
    }
}

/// Holds the slot; the next send can start when it is dropped.
#[derive(Debug)]
pub(crate) struct SlotGuard(Arc<AtomicBool>);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// What to serve and where.
#[derive(Clone, Debug)]
pub struct ServeConfig {
    /// The address to listen on, from [`interface_toward`] for a real receiver.
    pub bind: IpAddr,
    /// 0 picks a free port.
    pub port: u16,
    pub video: PathBuf,
    /// The `Content-Type` of the video, see [`content_type_for`].
    pub content_type: String,
    /// The WebVTT track, served as `sub.vtt`.
    pub subtitle: Option<Subtitle>,
    /// When set, only this address may connect.
    pub allowed_peer: Option<IpAddr>,
    /// Close the server when the receiver has not fetched anything this long after the start
    /// (design 4.6). Not an idle timeout: a paused receiver stops fetching for minutes.
    pub first_request_timeout: Option<Duration>,
    /// Set for a DLNA renderer: the extra headers and the SubRip copy of the subtitle.
    pub dlna: Option<DlnaServe>,
}

/// What a DLNA renderer wants from the server on top of plain HTTP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DlnaServe {
    /// The value of `contentFeatures.dlna.org` (see [`crate::dlna::profile::content_features`]).
    pub content_features: String,
    /// Send `CaptionInfo.sec` with the URL of the subtitle (Samsung's way).
    pub caption_header: bool,
}

impl DlnaServe {
    /// The usual headers, the same protocolInfo as the DIDL.
    pub fn new(profile_name: Option<&str>) -> DlnaServe {
        DlnaServe {
            content_features: crate::dlna::profile::content_features(profile_name),
            caption_header: false,
        }
    }
}

impl ServeConfig {
    pub fn new(bind: IpAddr, video: PathBuf) -> ServeConfig {
        let content_type = content_type_for(&video).to_string();
        ServeConfig {
            bind,
            port: 0,
            video,
            content_type,
            subtitle: None,
            allowed_peer: None,
            first_request_timeout: Some(Duration::from_secs(30)),
            dlna: None,
        }
    }
}

/// A snapshot of what the server did, for the UI ("sending to ...") and for tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerStats {
    /// Requests that carried a valid token.
    pub requests: u64,
    pub range_requests: u64,
    /// Body bytes written to receivers.
    pub bytes_sent: u64,
    /// Requests refused (wrong token, unknown path, bad method).
    pub not_found: u64,
    /// The receiver has asked for something at least once.
    pub fetched: bool,
    /// The first request did not come in time and the server closed itself.
    pub expired: bool,
}

#[derive(Default)]
struct Counters {
    requests: AtomicU64,
    range_requests: AtomicU64,
    bytes_sent: AtomicU64,
    not_found: AtomicU64,
    fetched: AtomicBool,
    expired: AtomicBool,
}

struct ServerState {
    token: String,
    video: PathBuf,
    video_name: String,
    content_type: String,
    subtitle: Option<Vec<u8>>,
    /// The SubRip copy, only for a DLNA send.
    subtitle_srt: Option<Vec<u8>>,
    dlna: Option<DlnaServe>,
    /// `http://host:port/c/<token>/`, for headers that name a URL.
    base: String,
    counters: Counters,
    last_request: Mutex<Option<Instant>>,
}

/// A running server. Dropping it closes it.
pub struct MediaServer {
    addr: SocketAddr,
    state: Arc<ServerState>,
    shutdown: CancellationToken,
    thread: Option<JoinHandle<()>>,
    _slot: SlotGuard,
}

impl MediaServer {
    /// Checks the address and the file, takes the slot, listens and returns once it accepts.
    pub fn start(slot: &SessionSlot, config: ServeConfig) -> Result<MediaServer, ServeError> {
        check_bindable(config.bind)?;
        let video = std::fs::canonicalize(&config.video)
            .map_err(|e| ServeError::File(format!("{}: {e}", config.video.display())))?;
        if !video.is_file() {
            return Err(ServeError::File(format!(
                "{} is not a file",
                video.display()
            )));
        }
        let guard = slot.acquire().ok_or(ServeError::Busy)?;

        let listener = StdTcpListener::bind((config.bind, config.port)).map_err(|source| {
            ServeError::Bind {
                addr: config.bind,
                source,
            }
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|e| ServeError::Other(e.to_string()))?;
        let addr = listener
            .local_addr()
            .map_err(|e| ServeError::Other(e.to_string()))?;

        let token = new_token()?;
        let base = format!("{}/c/{token}/", url_origin(addr));
        let subtitle_srt = config
            .dlna
            .as_ref()
            .and_then(|_| config.subtitle.as_ref().map(|s| s.srt()));
        let state = Arc::new(ServerState {
            token,
            video_name: video_name(&video),
            video,
            content_type: config.content_type,
            subtitle: config.subtitle.map(|s| s.vtt),
            subtitle_srt,
            dlna: config.dlna,
            base,
            counters: Counters::default(),
            last_request: Mutex::new(None),
        });
        let shutdown = CancellationToken::new();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let thread = std::thread::Builder::new()
            .name("vuna-cast-serve".into())
            .spawn({
                let state = state.clone();
                let shutdown = shutdown.clone();
                let only = config.allowed_peer;
                let first = config.first_request_timeout;
                move || run(listener, state, shutdown, only, first, ready_tx)
            })
            .map_err(|e| ServeError::Other(format!("cannot start the server thread: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(ServeError::Other(e));
            }
            Err(_) => {
                let _ = thread.join();
                return Err(ServeError::Other("the server thread stopped".into()));
            }
        }
        tracing::info!("cast media server listening on {addr}");
        Ok(MediaServer {
            addr,
            state,
            shutdown,
            thread: Some(thread),
            _slot: guard,
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The URL of the video. It holds the secret token: do not log it.
    pub fn video_url(&self) -> String {
        self.url(&self.state.video_name)
    }

    /// The URL of the WebVTT track, when there is one.
    pub fn subtitle_url(&self) -> Option<String> {
        self.state.subtitle.as_ref().map(|_| self.url(SUB_NAME))
    }

    /// The URL of the SubRip copy of the subtitle, for a DLNA send that has one.
    pub fn subtitle_srt_url(&self) -> Option<String> {
        self.state.subtitle_srt.as_ref().map(|_| self.url(SRT_NAME))
    }

    fn url(&self, name: &str) -> String {
        format!("{}{name}", self.state.base)
    }

    pub fn stats(&self) -> ServerStats {
        let c = &self.state.counters;
        ServerStats {
            requests: c.requests.load(Ordering::Relaxed),
            range_requests: c.range_requests.load(Ordering::Relaxed),
            bytes_sent: c.bytes_sent.load(Ordering::Relaxed),
            not_found: c.not_found.load(Ordering::Relaxed),
            fetched: c.fetched.load(Ordering::Relaxed),
            expired: c.expired.load(Ordering::Relaxed),
        }
    }

    /// When the receiver last asked for something.
    pub fn last_request(&self) -> Option<Instant> {
        *self.state.last_request.lock().ok()?
    }

    /// The server has stopped by itself (the first request never came).
    pub fn is_closed(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    /// Closes the server now and frees the slot.
    pub fn close(self) {}
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the cast media server thread panicked");
        }
    }
}

impl std::fmt::Debug for MediaServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

const SUB_NAME: &str = "sub.vtt";
const SRT_NAME: &str = "sub.srt";

/// `http://host:port`.
fn url_origin(addr: SocketAddr) -> String {
    match addr.ip() {
        IpAddr::V4(ip) => format!("http://{ip}:{}", addr.port()),
        IpAddr::V6(ip) => format!("http://[{ip}]:{}", addr.port()),
    }
}

/// `video.mp4`: the extension is kept because some receivers decide by it.
fn video_name(path: &Path) -> String {
    let ext: String = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    if ext.is_empty() {
        "video".into()
    } else {
        format!("video.{ext}")
    }
}

/// The `Content-Type` for a file name, `application/octet-stream` when not known.
pub fn content_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "mpg" | "mpeg" | "vob" => "video/mpeg",
        "wmv" | "asf" => "video/x-ms-wmv",
        "3gp" => "video/3gpp",
        "flv" => "video/x-flv",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// 192 random bits as 32 characters of base64url.
fn new_token() -> Result<String, ServeError> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| ServeError::Other(format!("no random bytes: {e}")))?;
    Ok(base64url(&bytes))
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

/// Loopback, RFC 1918, link local (169.254/16) and unique local (fc00::/7) addresses may be
/// listened on. A public address, `0.0.0.0` and `::` may not (design 4.7). IPv6 link local needs
/// a scope id and is not supported.
pub fn check_bindable(ip: IpAddr) -> Result<(), ServeError> {
    let ok = match ip {
        IpAddr::V4(v4) => {
            !v4.is_unspecified() && (v4.is_loopback() || v4.is_private() || v4.is_link_local())
        }
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
    };
    if ok {
        Ok(())
    } else {
        Err(ServeError::NotPrivate(ip))
    }
}

/// The local address the operating system would use to reach `peer`: the interface to listen
/// on. No packet is sent (a UDP `connect` only picks a route).
pub fn interface_toward(peer: IpAddr) -> io::Result<IpAddr> {
    let socket = match peer {
        IpAddr::V4(_) => UdpSocket::bind("0.0.0.0:0")?,
        IpAddr::V6(_) => UdpSocket::bind("[::]:0")?,
    };
    socket.connect((peer, 9))?;
    Ok(socket.local_addr()?.ip())
}

/// Accepts only the allowed peer; the others are closed before a byte is read.
struct Filtered {
    inner: TcpListener,
    only: Option<IpAddr>,
}

impl Listener for Filtered {
    type Io = tokio::net::TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (io, addr) = Listener::accept(&mut self.inner).await;
            match self.only {
                Some(only) if only != addr.ip() => {
                    tracing::debug!("cast media server closed a connection from {}", addr.ip());
                }
                _ => return (io, addr),
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

/// The peer of a connection, taken from [`Filtered`] (axum knows `SocketAddr` only for its own
/// listener type).
#[derive(Clone, Copy, Debug)]
struct Peer(SocketAddr);

impl Connected<IncomingStream<'_, Filtered>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Filtered>) -> Peer {
        Peer(*stream.remote_addr())
    }
}

fn run(
    listener: StdTcpListener,
    state: Arc<ServerState>,
    shutdown: CancellationToken,
    only: Option<IpAddr>,
    first_request_timeout: Option<Duration>,
    ready: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name("vuna-cast-serve")
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready.send(Err(format!("cannot start the runtime: {e}")));
            return;
        }
    };
    runtime.block_on(async move {
        let listener = match TcpListener::from_std(listener) {
            Ok(l) => Filtered { inner: l, only },
            Err(e) => {
                let _ = ready.send(Err(format!("cannot listen: {e}")));
                return;
            }
        };
        let app = Router::new()
            .fallback(handle)
            .with_state(state.clone())
            .into_make_service_with_connect_info::<Peer>();
        let server = axum::serve(listener, app).with_graceful_shutdown(shutdown.clone().cancelled_owned());
        let mut task = tokio::spawn(async move { server.await });
        if let Some(limit) = first_request_timeout {
            let state = state.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::time::sleep(limit) => {
                        if !state.counters.fetched.load(Ordering::Relaxed) {
                            tracing::info!("the receiver never fetched the media, closing the server");
                            state.counters.expired.store(true, Ordering::Relaxed);
                            shutdown.cancel();
                        }
                    }
                    _ = shutdown.cancelled() => {}
                }
            });
        }
        let _ = ready.send(Ok(()));
        tokio::select! {
            _ = &mut task => {}
            _ = shutdown.cancelled() => {
                if tokio::time::timeout(GRACEFUL, &mut task).await.is_err() {
                    task.abort();
                }
            }
        }
    });
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
}

/// Which file a request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Video,
    Sub,
    SubSrt,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Role::Video => "video",
            Role::Sub => "sub",
            Role::SubSrt => "sub-srt",
        }
    }
}

/// Splits `/c/<token>/<name>` and checks the token in constant time. The token is never put in
/// a log line or an error.
fn route(state: &ServerState, path: &str) -> Option<Role> {
    let rest = path.strip_prefix("/c/")?;
    let (token, name) = rest.split_once('/')?;
    if !bool::from(token.as_bytes().ct_eq(state.token.as_bytes())) {
        return None;
    }
    if name == state.video_name {
        Some(Role::Video)
    } else if name == SUB_NAME && state.subtitle.is_some() {
        Some(Role::Sub)
    } else if name == SRT_NAME && state.subtitle_srt.is_some() {
        Some(Role::SubSrt)
    } else {
        None
    }
}

fn plain(status: StatusCode) -> Response {
    let mut r = Response::new(axum::body::Body::empty());
    *r.status_mut() = status;
    r
}

/// The headers of every answer for a valid token.
fn cors(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Content-Range, Content-Length, Accept-Ranges"),
    );
}

async fn handle(
    State(state): State<Arc<ServerState>>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
    req: Request,
) -> Response {
    let method = req.method().clone();
    let Some(role) = route(&state, req.uri().path()) else {
        state.counters.not_found.fetch_add(1, Ordering::Relaxed);
        tracing::info!(peer = %peer.ip(), %method, status = 404, "cast media server: not found");
        return plain(StatusCode::NOT_FOUND);
    };
    state.counters.requests.fetch_add(1, Ordering::Relaxed);
    state.counters.fetched.store(true, Ordering::Relaxed);
    if let Ok(mut last) = state.last_request.lock() {
        *last = Some(Instant::now());
    }
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if range.is_some() {
        state
            .counters
            .range_requests
            .fetch_add(1, Ordering::Relaxed);
    }

    let mut response = if method == Method::OPTIONS {
        let mut r = plain(StatusCode::NO_CONTENT);
        let h = r.headers_mut();
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, HEAD, OPTIONS"),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Range"),
        );
        h.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        r
    } else if method != Method::GET && method != Method::HEAD {
        let mut r = plain(StatusCode::METHOD_NOT_ALLOWED);
        r.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static("GET, HEAD, OPTIONS"),
        );
        r
    } else {
        let head = method == Method::HEAD;
        match role {
            Role::Video => serve_video(&state, range.as_deref(), head).await,
            Role::Sub => {
                let bytes = state.subtitle.clone().unwrap_or_default();
                serve_bytes(
                    bytes,
                    "text/vtt; charset=utf-8",
                    range.as_deref(),
                    head,
                    &state,
                )
            }
            Role::SubSrt => {
                let bytes = state.subtitle_srt.clone().unwrap_or_default();
                serve_bytes(
                    bytes,
                    "application/x-subrip; charset=utf-8",
                    range.as_deref(),
                    head,
                    &state,
                )
            }
        }
    };
    if role == Role::Video {
        dlna_headers(&state, req.headers(), response.headers_mut());
    }
    cors(response.headers_mut());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    tracing::info!(
        peer = %peer.ip(),
        role = role.name(),
        %method,
        range = range.as_deref().unwrap_or("-"),
        status = response.status().as_u16(),
        "cast media server: served"
    );
    response
}

/// The headers a DLNA renderer looks for on the video. `transferMode.dlna.org` repeats what
/// the renderer asked for (`Streaming`, `Interactive` or `Background`) and is `Streaming` when it
/// did not ask, which is how a player reading ahead and seeking is described.
fn dlna_headers(state: &ServerState, request: &HeaderMap, out: &mut HeaderMap) {
    let Some(dlna) = &state.dlna else {
        return;
    };
    let mode = request
        .get("transferMode.dlna.org")
        .and_then(|v| v.to_str().ok())
        .filter(|m| matches!(*m, "Streaming" | "Interactive" | "Background"))
        .unwrap_or("Streaming");
    if let Ok(v) = HeaderValue::from_str(mode) {
        out.insert(HeaderName::from_static("transfermode.dlna.org"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&dlna.content_features) {
        out.insert(HeaderName::from_static("contentfeatures.dlna.org"), v);
    }
    if dlna.caption_header
        && state.subtitle_srt.is_some()
        && let Ok(v) = HeaderValue::from_str(&format!("{}{SRT_NAME}", state.base))
    {
        out.insert(HeaderName::from_static("captioninfo.sec"), v);
    }
}

/// The outcome of reading a `Range` header against a file of `len` bytes.
#[derive(Debug, PartialEq, Eq)]
enum RangeSpec {
    /// No usable range: send everything (a missing header, another unit, several ranges, or a
    /// syntax error, all of which RFC 9110 lets a server ignore).
    Whole,
    /// Inclusive byte positions inside the file.
    Part(u64, u64),
    /// Outside the file: 416.
    Unsatisfiable,
}

fn parse_range(header: Option<&str>, len: u64) -> RangeSpec {
    let Some(value) = header else {
        return RangeSpec::Whole;
    };
    let Some(spec) = value.trim().strip_prefix("bytes=") else {
        return RangeSpec::Whole;
    };
    if spec.contains(',') {
        return RangeSpec::Whole;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return RangeSpec::Whole;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // "-N": the last N bytes.
        let Ok(n) = b.parse::<u64>() else {
            return RangeSpec::Whole;
        };
        if n == 0 || len == 0 {
            return RangeSpec::Unsatisfiable;
        }
        return RangeSpec::Part(len.saturating_sub(n), len - 1);
    }
    let Ok(start) = a.parse::<u64>() else {
        return RangeSpec::Whole;
    };
    let end = if b.is_empty() {
        None
    } else if let Ok(e) = b.parse::<u64>() {
        Some(e)
    } else {
        return RangeSpec::Whole;
    };
    if matches!(end, Some(e) if e < start) {
        return RangeSpec::Whole;
    }
    if start >= len {
        return RangeSpec::Unsatisfiable;
    }
    RangeSpec::Part(start, end.map_or(len - 1, |e| e.min(len - 1)))
}

fn with_length(mut r: Response, status: StatusCode, content_type: &str, len: u64) -> Response {
    *r.status_mut() = status;
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(content_type) {
        h.insert(header::CONTENT_TYPE, v);
    }
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    r
}

fn unsatisfiable(len: u64) -> Response {
    let mut r = plain(StatusCode::RANGE_NOT_SATISFIABLE);
    if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
        r.headers_mut().insert(header::CONTENT_RANGE, v);
    }
    r
}

fn serve_bytes(
    bytes: Vec<u8>,
    content_type: &str,
    range: Option<&str>,
    head: bool,
    state: &ServerState,
) -> Response {
    let len = bytes.len() as u64;
    let (status, body, n, content_range) = match parse_range(range, len) {
        RangeSpec::Unsatisfiable => return unsatisfiable(len),
        RangeSpec::Whole => (StatusCode::OK, bytes, len, None),
        RangeSpec::Part(a, b) => (
            StatusCode::PARTIAL_CONTENT,
            bytes[a as usize..=b as usize].to_vec(),
            b - a + 1,
            Some(format!("bytes {a}-{b}/{len}")),
        ),
    };
    let sent = if head { 0 } else { n };
    state.counters.bytes_sent.fetch_add(sent, Ordering::Relaxed);
    let body = if head {
        axum::body::Body::empty()
    } else {
        axum::body::Body::from(body)
    };
    let mut r = with_length(Response::new(body), status, content_type, n);
    if let Some(cr) = content_range
        && let Ok(v) = HeaderValue::from_str(&cr)
    {
        r.headers_mut().insert(header::CONTENT_RANGE, v);
    }
    r
}

/// Counts the bytes that are really read for a response.
struct Counting<R> {
    inner: R,
    state: Arc<ServerState>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Counting<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &poll {
            let n = (buf.filled().len() - before) as u64;
            self.state
                .counters
                .bytes_sent
                .fetch_add(n, Ordering::Relaxed);
        }
        poll
    }
}

async fn serve_video(state: &Arc<ServerState>, range: Option<&str>, head: bool) -> Response {
    let mut file = match tokio::fs::File::open(&state.video).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!("cast media server cannot open the video: {e}");
            return plain(StatusCode::NOT_FOUND);
        }
    };
    let len = match file.metadata().await {
        Ok(m) if m.is_file() => m.len(),
        _ => return plain(StatusCode::NOT_FOUND),
    };
    let (status, start, n, content_range) = match parse_range(range, len) {
        RangeSpec::Unsatisfiable => return unsatisfiable(len),
        RangeSpec::Whole => (StatusCode::OK, 0, len, None),
        RangeSpec::Part(a, b) => (
            StatusCode::PARTIAL_CONTENT,
            a,
            b - a + 1,
            Some(format!("bytes {a}-{b}/{len}")),
        ),
    };
    let body = if head || n == 0 {
        axum::body::Body::empty()
    } else {
        if start > 0
            && let Err(e) = file.seek(io::SeekFrom::Start(start)).await
        {
            tracing::warn!("cast media server cannot seek: {e}");
            return plain(StatusCode::INTERNAL_SERVER_ERROR);
        }
        let reader = Counting {
            inner: file.take(n),
            state: state.clone(),
        };
        axum::body::Body::from_stream(ReaderStream::with_capacity(reader, CHUNK))
    };
    let mut r = with_length(Response::new(body), status, &state.content_type, n);
    if let Some(cr) = content_range
        && let Ok(v) = HeaderValue::from_str(&cr)
    {
        r.headers_mut().insert(header::CONTENT_RANGE, v);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_forms() {
        use RangeSpec::*;
        assert_eq!(parse_range(None, 100), Whole);
        assert_eq!(parse_range(Some("bytes=0-9"), 100), Part(0, 9));
        assert_eq!(parse_range(Some("bytes=10-"), 100), Part(10, 99));
        assert_eq!(parse_range(Some("bytes=90-200"), 100), Part(90, 99));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Part(90, 99));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Part(0, 99));
        assert_eq!(parse_range(Some("bytes=100-"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=0-"), 0), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 100), Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=5-2"), 100), Whole);
        assert_eq!(parse_range(Some("bytes=0-1,5-6"), 100), Whole);
        assert_eq!(parse_range(Some("items=0-1"), 100), Whole);
        assert_eq!(parse_range(Some("bytes=a-b"), 100), Whole);
        assert_eq!(parse_range(Some("bytes=0-9"), 1), Part(0, 0));
    }

    #[test]
    fn base64url_matches_the_known_vectors() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
    }

    #[test]
    fn tokens_are_long_and_different() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
    }

    #[test]
    fn only_private_addresses_may_be_bound() {
        let ok = [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.1",
            "192.168.1.5",
            "169.254.3.4",
            "::1",
            "fd00::1",
            "fc12::1",
        ];
        for ip in ok {
            assert!(check_bindable(ip.parse().unwrap()).is_ok(), "{ip}");
        }
        let bad = [
            "0.0.0.0",
            "8.8.8.8",
            "172.32.0.1",
            "100.64.0.1",
            "::",
            "2001:db8::1",
            "fe80::1",
        ];
        for ip in bad {
            assert!(check_bindable(ip.parse().unwrap()).is_err(), "{ip}");
        }
    }

    #[test]
    fn names_and_content_types() {
        assert_eq!(video_name(Path::new("/a/B.MP4")), "video.mp4");
        assert_eq!(video_name(Path::new("/a/noext")), "video");
        assert_eq!(video_name(Path::new("/a/x.m p4")), "video.mp4");
        assert_eq!(content_type_for(Path::new("a.mkv")), "video/x-matroska");
        assert_eq!(
            content_type_for(Path::new("a.xyz")),
            "application/octet-stream"
        );
    }

    #[test]
    fn routing_needs_the_exact_token_and_name() {
        let state = ServerState {
            token: "tok".into(),
            video: PathBuf::from("/x/v.mp4"),
            video_name: "video.mp4".into(),
            content_type: "video/mp4".into(),
            subtitle: None,
            subtitle_srt: None,
            dlna: None,
            base: String::new(),
            counters: Counters::default(),
            last_request: Mutex::new(None),
        };
        assert_eq!(route(&state, "/c/tok/video.mp4"), Some(Role::Video));
        assert_eq!(route(&state, "/c/tok/sub.vtt"), None);
        assert_eq!(route(&state, "/c/tok/../video.mp4"), None);
        assert_eq!(route(&state, "/c/tok/"), None);
        assert_eq!(route(&state, "/c/tok"), None);
        assert_eq!(route(&state, "/c/tox/video.mp4"), None);
        assert_eq!(route(&state, "/c/toks/video.mp4"), None);
        assert_eq!(route(&state, "/c/"), None);
        assert_eq!(route(&state, "/"), None);
        assert_eq!(route(&state, "/c/tok/video.mp4/x"), None);
    }

    #[test]
    fn the_route_toward_loopback_is_loopback() {
        assert!(
            interface_toward("127.0.0.1".parse().unwrap())
                .unwrap()
                .is_loopback()
        );
    }
}
