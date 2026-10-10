//! The connection to one Cast device: TCP, TLS, CASTV2 frames and the heartbeat, on one thread.
//!
//! The thread owns the TLS stream. It writes what the caller queued, reads with a short timeout,
//! answers the device's `PING`, sends its own every [`Timing::ping_interval`] and gives up when
//! nothing has come for [`Timing::dead_after`]. Messages that answer a request (same
//! `requestId`) go to the caller waiting for it; every message also goes to the [`Handler`], so
//! the shared state is up to date before the caller wakes. No async runtime is involved.

use super::proto::{CastMessage, FrameReader, frame};
use crate::receiver::CastError;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(crate) const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub(crate) const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub(crate) const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub(crate) const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";
pub(crate) const RECEIVER_ID: &str = "receiver-0";

/// How often the thread looks at its queue between reads. A command waits this long at most.
const POLL: Duration = Duration::from_millis(25);
const TICK: Duration = Duration::from_secs(1);

/// The clocks of a connection. [`Timing::default`] is what a real device gets; tests shorten it.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub connect_timeout: Duration,
    pub ping_interval: Duration,
    /// No message at all for this long means the device is gone.
    pub dead_after: Duration,
    pub request_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            connect_timeout: Duration::from_secs(5),
            ping_interval: Duration::from_secs(5),
            dead_after: Duration::from_secs(15),
            request_timeout: crate::receiver::REQUEST_TIMEOUT,
        }
    }
}

/// Reacts to what the device says. Runs on the connection's thread: never block.
pub(crate) trait Handler: Send + 'static {
    /// Called for every message but heartbeats. Messages to send go into `out`.
    fn on_message(&mut self, msg: &CastMessage, json: &Value, out: &mut Vec<CastMessage>);
    /// About once a second.
    fn on_tick(&mut self, out: &mut Vec<CastMessage>);
    /// The thread is ending: the device closed, timed out, or [`Connection::close`] was called.
    fn on_closed(&mut self, reason: &CastError);
}

enum Cmd {
    Send(CastMessage),
    Close(Vec<CastMessage>),
}

type Pending = Arc<Mutex<HashMap<u32, Sender<Value>>>>;

pub(crate) struct Connection {
    cmd: Sender<Cmd>,
    pending: Pending,
    next_id: Arc<AtomicU32>,
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    sender_id: String,
    timing: Timing,
}

impl Connection {
    /// Connects, finishes the TLS handshake and starts the thread. `next_id` numbers the requests
    /// of the whole receiver, so ids stay unique across reconnects.
    pub(crate) fn open(
        addr: SocketAddr,
        sender_id: String,
        next_id: Arc<AtomicU32>,
        timing: Timing,
        handler: impl Handler,
    ) -> Result<Connection, CastError> {
        let mut tcp = TcpStream::connect_timeout(&addr, timing.connect_timeout)
            .map_err(|e| CastError::Connect(format!("{addr}: {e}")))?;
        let _ = tcp.set_nodelay(true);
        // The handshake runs with timeouts of its own so a device that accepts and says nothing
        // does not hang the caller.
        tcp.set_read_timeout(Some(timing.connect_timeout)).ok();
        tcp.set_write_timeout(Some(timing.connect_timeout)).ok();
        let mut tls =
            ClientConnection::new(client_config(), ServerName::IpAddress(addr.ip().into()))
                .map_err(|e| CastError::Connect(format!("TLS: {e}")))?;
        while tls.is_handshaking() {
            tls.complete_io(&mut tcp)
                .map_err(|e| CastError::Connect(format!("TLS handshake with {addr}: {e}")))?;
        }
        tcp.set_read_timeout(Some(POLL)).ok();
        tcp.set_write_timeout(Some(Duration::from_secs(5))).ok();
        let stream = StreamOwned::new(tls, tcp);

        let (cmd, cmd_rx) = mpsc::channel();
        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let thread = std::thread::Builder::new()
            .name("vuna-cast-conn".into())
            .spawn({
                let pending = pending.clone();
                let alive = alive.clone();
                let sender_id = sender_id.clone();
                move || run(stream, cmd_rx, pending, alive, sender_id, timing, handler)
            })
            .map_err(|e| CastError::Other(format!("cannot start the connection thread: {e}")))?;
        Ok(Connection {
            cmd,
            pending,
            next_id,
            alive,
            thread: Some(thread),
            sender_id,
            timing,
        })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Sends a message that expects no answer.
    pub(crate) fn send(
        &self,
        namespace: &str,
        dest: &str,
        payload: &Value,
    ) -> Result<(), CastError> {
        let msg = CastMessage::json(&self.sender_id, dest, namespace, payload);
        self.cmd
            .send(Cmd::Send(msg))
            .map_err(|_| CastError::Disconnected)
    }

    /// Sends a message with a fresh `requestId` and does not wait for the answer: for what the
    /// device reports through its status anyway (volume, mute, stop), where waiting only holds
    /// the commands behind it back for as long as a slow device takes to reply.
    pub(crate) fn fire(
        &self,
        namespace: &str,
        dest: &str,
        mut payload: Value,
    ) -> Result<(), CastError> {
        payload["requestId"] = json!(self.next_id.fetch_add(1, Ordering::SeqCst));
        self.send(namespace, dest, &payload)
    }

    /// Sends a message with a fresh `requestId` and waits for the device's answer to it.
    pub(crate) fn request(
        &self,
        namespace: &str,
        dest: &str,
        mut payload: Value,
    ) -> Result<Value, CastError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        payload["requestId"] = json!(id);
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .map_err(|_| CastError::Disconnected)?
            .insert(id, tx);
        if let Err(e) = self.send(namespace, dest, &payload) {
            self.forget(id);
            return Err(e);
        }
        match rx.recv_timeout(self.timing.request_timeout) {
            Ok(v) => Ok(v),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.forget(id);
                Err(CastError::Timeout)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(CastError::Disconnected),
        }
    }

    fn forget(&self, id: u32) {
        if let Ok(mut p) = self.pending.lock() {
            p.remove(&id);
        }
    }

    /// Sends `CLOSE` for each of `virtual_connections` (the receiver and the app), then ends the
    /// thread and waits for it.
    pub(crate) fn close(&mut self, virtual_connections: &[&str]) {
        let goodbyes = virtual_connections
            .iter()
            .map(|dest| {
                CastMessage::json(
                    &self.sender_id,
                    dest,
                    NS_CONNECTION,
                    &json!({"type": "CLOSE"}),
                )
            })
            .collect();
        let _ = self.cmd.send(Cmd::Close(goodbyes));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.close(&[]);
        }
    }
}

/// A sender accepts the device's self-signed certificate (a Cast device has no certificate a
/// public authority signed), but the handshake signatures are still checked, as rust_cast does.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The provider is named explicitly so the build never depends on a process wide default (which
/// is ambiguous when two providers are linked).
pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

fn client_config() -> Arc<ClientConfig> {
    let provider = provider();
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    Arc::new(config)
}

fn write_message(
    stream: &mut StreamOwned<ClientConnection, TcpStream>,
    msg: &CastMessage,
) -> Result<(), CastError> {
    stream
        .write_all(&frame(msg))
        .and_then(|()| stream.flush())
        .map_err(|e| CastError::Other(format!("write: {e}")))
}

fn json_type(v: &Value) -> &str {
    v.get("type").and_then(Value::as_str).unwrap_or("")
}

fn run(
    mut stream: StreamOwned<ClientConnection, TcpStream>,
    cmd_rx: mpsc::Receiver<Cmd>,
    pending: Pending,
    alive: Arc<AtomicBool>,
    sender_id: String,
    timing: Timing,
    mut handler: impl Handler,
) {
    let mut reader = FrameReader::new();
    let mut buf = [0u8; 16 * 1024];
    let mut last_rx = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_tick = Instant::now();
    let ping = |sender: &str| {
        CastMessage::json(sender, RECEIVER_ID, NS_HEARTBEAT, &json!({"type": "PING"}))
    };

    let reason: CastError = 'outer: {
        loop {
            // What the caller queued.
            loop {
                match cmd_rx.try_recv() {
                    Ok(Cmd::Send(m)) => {
                        if let Err(e) = write_message(&mut stream, &m) {
                            break 'outer e;
                        }
                    }
                    Ok(Cmd::Close(goodbyes)) => {
                        for m in goodbyes {
                            let _ = write_message(&mut stream, &m);
                        }
                        stream.conn.send_close_notify();
                        let _ = stream.flush();
                        break 'outer CastError::Disconnected;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => break 'outer CastError::Disconnected,
                }
            }
            if last_ping.elapsed() >= timing.ping_interval {
                last_ping = Instant::now();
                if let Err(e) = write_message(&mut stream, &ping(&sender_id)) {
                    break 'outer e;
                }
            }
            if last_rx.elapsed() >= timing.dead_after {
                break 'outer CastError::Timeout;
            }
            if last_tick.elapsed() >= TICK {
                last_tick = Instant::now();
                let mut out = Vec::new();
                handler.on_tick(&mut out);
                for m in out {
                    if let Err(e) = write_message(&mut stream, &m) {
                        break 'outer e;
                    }
                }
            }
            match stream.read(&mut buf) {
                Ok(0) => break 'outer CastError::Disconnected,
                Ok(n) => {
                    last_rx = Instant::now();
                    reader.push(&buf[..n]);
                    loop {
                        let msg = match reader.next_message() {
                            Ok(Some(m)) => m,
                            Ok(None) => break,
                            Err(e) => break 'outer e,
                        };
                        let mut out = Vec::new();
                        if msg.namespace == NS_HEARTBEAT {
                            let kind = msg.parse_json().map(|j| json_type(&j).to_owned());
                            if kind.as_deref() == Some("PING") {
                                out.push(CastMessage::json(
                                    &sender_id,
                                    &msg.source,
                                    NS_HEARTBEAT,
                                    &json!({"type": "PONG"}),
                                ));
                            }
                        } else if let Some(json) = msg.parse_json() {
                            if json_type(&json) == "CLOSE"
                                && msg.namespace == NS_CONNECTION
                                && msg.source == RECEIVER_ID
                            {
                                break 'outer CastError::Disconnected;
                            }
                            handler.on_message(&msg, &json, &mut out);
                            let id =
                                json.get("requestId").and_then(Value::as_u64).unwrap_or(0) as u32;
                            if id != 0
                                && let Some(tx) =
                                    pending.lock().ok().and_then(|mut p| p.remove(&id))
                            {
                                let _ = tx.send(json);
                            }
                        }
                        for m in out {
                            if let Err(e) = write_message(&mut stream, &m) {
                                break 'outer e;
                            }
                        }
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => break 'outer CastError::Other(format!("read: {e}")),
            }
        }
    };

    alive.store(false, Ordering::SeqCst);
    // Callers still waiting for an answer see the connection closed.
    if let Ok(mut p) = pending.lock() {
        p.clear();
    }
    let _ = stream.sock.shutdown(std::net::Shutdown::Both);
    handler.on_closed(&reason);
}
