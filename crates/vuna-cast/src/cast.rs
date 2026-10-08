//! Google Cast (CASTV2) as a [`Receiver`]. Written here instead of using `rust_cast`: it links
//! rustls only with aws-lc-rs (cmake and NASM on Windows), pins an exact protobuf version, has no
//! text tracks and offers no way to rejoin a running session. The protocol part is small.
//!
//! The flow, all over one TLS connection to port 8009:
//! 1. `CONNECT` to `receiver-0`, `GET_STATUS` on the receiver namespace.
//! 2. `LAUNCH` the Default Media Receiver ([`DEFAULT_MEDIA_RECEIVER`]) unless it already runs,
//!    wait for its `transportId`, `CONNECT` to it.
//! 3. `LOAD` on the media namespace (url, content type, start position, subtitle track), then
//!    `PLAY`, `PAUSE`, `SEEK`, `STOP` with the `mediaSessionId` the device reports, and
//!    `SET_VOLUME` on the receiver namespace.
//! 4. The device reports `MEDIA_STATUS`; a poll every second keeps the position fresh.
//!
//! A lost connection is not a lost session: the device keeps playing. [`Receiver::reconnect`]
//! joins it again without a new `LAUNCH` or `LOAD`.

pub(crate) mod conn;
pub mod proto;

pub use conn::Timing;

use crate::discovery::Device;
use crate::receiver::{
    CastError, MediaSpec, PlayState, Receiver, ReceiverEvent, ReceiverKind, RemoteStatus,
};
use conn::{Connection, Handler, NS_CONNECTION, NS_MEDIA, NS_RECEIVER, RECEIVER_ID};
use proto::CastMessage;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The Default Media Receiver: plays a URL, no app of ours on the device.
pub const DEFAULT_MEDIA_RECEIVER: &str = "CC1AD845";
/// The port of CASTV2.
pub const CAST_PORT: u16 = 8009;

/// How long a launch may take before the device is declared stuck.
const LAUNCH_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
struct App {
    session_id: String,
    transport_id: String,
    /// The app listens on the media channel: right after a launch it is listed before its page
    /// has loaded, and a `LOAD` sent then is lost or refused. True when the device does not
    /// list channels at all.
    ready: bool,
}

struct State {
    app: Option<App>,
    media_session: Option<i64>,
    /// The id of the session a running `LOAD` replaces: its late `IDLE` is not news.
    ignore_session: Option<i64>,
    /// Something was loaded through this receiver and not stopped since.
    loaded: bool,
    player: PlayState,
    position: f64,
    position_at: Instant,
    rate: f64,
    duration: Option<f64>,
    volume: f32,
    muted: bool,
    events: Vec<ReceiverEvent>,
}

impl State {
    fn new() -> State {
        State {
            app: None,
            media_session: None,
            ignore_session: None,
            loaded: false,
            player: PlayState::Idle,
            position: 0.0,
            position_at: Instant::now(),
            rate: 1.0,
            duration: None,
            volume: 1.0,
            muted: false,
            events: Vec::new(),
        }
    }

    fn set_position(&mut self, secs: f64) {
        self.position = secs;
        self.position_at = Instant::now();
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Reads the device's messages into [`State`].
struct CastHandler {
    shared: Arc<Shared>,
    next_id: Arc<AtomicU32>,
    sender_id: String,
}

impl CastHandler {
    fn apply_receiver_status(&self, json: &Value) {
        let status = &json["status"];
        let mut st = self.shared.lock();
        if let Some(level) = status["volume"]["level"].as_f64() {
            st.volume = level as f32;
        }
        if let Some(muted) = status["volume"]["muted"].as_bool() {
            st.muted = muted;
        }
        let ours = status["applications"].as_array().and_then(|apps| {
            apps.iter()
                .find(|a| a["appId"].as_str() == Some(DEFAULT_MEDIA_RECEIVER))
        });
        match ours {
            Some(app) => {
                if let (Some(session), Some(transport)) =
                    (app["sessionId"].as_str(), app["transportId"].as_str())
                {
                    let ready = app["namespaces"].as_array().is_none_or(|spaces| {
                        spaces.iter().any(|n| n["name"].as_str() == Some(NS_MEDIA))
                    });
                    st.app = Some(App {
                        session_id: session.into(),
                        transport_id: transport.into(),
                        ready,
                    });
                }
            }
            None => {
                // The app was closed from outside (the TV remote, another phone's cast).
                if st.app.take().is_some() {
                    st.media_session = None;
                    if st.loaded {
                        st.loaded = false;
                        st.player = PlayState::Idle;
                        st.events.push(ReceiverEvent::Stopped);
                    }
                }
            }
        }
        drop(st);
        self.shared.changed.notify_all();
    }

    fn apply_media_status(&self, json: &Value) {
        let Some(entry) = json["status"].as_array().and_then(|a| a.first()) else {
            return;
        };
        let id = entry["mediaSessionId"].as_i64();
        let mut st = self.shared.lock();
        if id.is_some() && id == st.ignore_session {
            return;
        }
        if let Some(id) = id {
            st.media_session = Some(id);
            st.ignore_session = None;
        }
        if let Some(t) = entry["currentTime"].as_f64() {
            st.set_position(t);
        }
        if let Some(r) = entry["playbackRate"].as_f64() {
            st.rate = r;
        }
        if let Some(d) = entry["media"]["duration"].as_f64() {
            st.duration = Some(d);
        }
        if let Some(v) = entry["volume"]["level"].as_f64() {
            st.volume = v as f32;
        }
        if let Some(m) = entry["volume"]["muted"].as_bool() {
            st.muted = m;
        }
        let before = st.player;
        match entry["playerState"].as_str() {
            Some("PLAYING") => st.player = PlayState::Playing,
            Some("PAUSED") => st.player = PlayState::Paused,
            Some("BUFFERING") | Some("LOADING") => st.player = PlayState::Buffering,
            Some("IDLE") => match entry["idleReason"].as_str() {
                Some("FINISHED") => {
                    st.player = PlayState::Ended;
                    if before != PlayState::Ended {
                        st.events.push(ReceiverEvent::Finished);
                    }
                }
                Some("ERROR") => {
                    st.player = PlayState::Failed;
                    if before != PlayState::Failed {
                        st.events.push(ReceiverEvent::Failed(CastError::Media(
                            "the receiver stopped with an error".into(),
                        )));
                    }
                }
                // Cancelled by a newer load, or interrupted: the newer one reports itself.
                Some("CANCELLED") | Some("INTERRUPTED") => {}
                _ => {
                    if st.loaded && before != PlayState::Idle {
                        st.player = PlayState::Idle;
                    }
                }
            },
            _ => {}
        }
        drop(st);
        self.shared.changed.notify_all();
    }
}

impl Handler for CastHandler {
    fn on_message(&mut self, msg: &CastMessage, json: &Value, _out: &mut Vec<CastMessage>) {
        let kind = json["type"].as_str().unwrap_or("");
        let reply = json["requestId"].as_u64().unwrap_or(0) != 0;
        match (msg.namespace.as_str(), kind) {
            (NS_RECEIVER, "RECEIVER_STATUS") => self.apply_receiver_status(json),
            (NS_MEDIA, "MEDIA_STATUS") => self.apply_media_status(json),
            (NS_MEDIA, "LOAD_FAILED")
            | (NS_MEDIA, "INVALID_REQUEST")
            | (NS_MEDIA, "LOAD_CANCELLED")
                if !reply =>
            {
                // A reply is reported to its caller; one that nobody asked for is an event.
                let mut st = self.shared.lock();
                st.player = PlayState::Failed;
                st.events
                    .push(ReceiverEvent::Failed(CastError::Media(kind.into())));
                drop(st);
                self.shared.changed.notify_all();
            }
            (NS_CONNECTION, "CLOSE") => {
                // The app's own virtual connection closed: the app ended.
                let mut st = self.shared.lock();
                if st
                    .app
                    .as_ref()
                    .is_some_and(|a| a.transport_id == msg.source)
                {
                    st.app = None;
                    st.media_session = None;
                    if st.loaded {
                        st.loaded = false;
                        st.player = PlayState::Idle;
                        st.events.push(ReceiverEvent::Stopped);
                    }
                }
                drop(st);
                self.shared.changed.notify_all();
            }
            _ => {}
        }
    }

    fn on_tick(&mut self, out: &mut Vec<CastMessage>) {
        let st = self.shared.lock();
        if let (Some(app), Some(session)) = (&st.app, st.media_session)
            && st.loaded
        {
            let id = self.next_id.fetch_add(1, Ordering::SeqCst);
            out.push(CastMessage::json(
                &self.sender_id,
                &app.transport_id,
                NS_MEDIA,
                &json!({"type": "GET_STATUS", "mediaSessionId": session, "requestId": id}),
            ));
        }
    }

    fn on_closed(&mut self, _reason: &CastError) {
        let mut st = self.shared.lock();
        let was_up = st.player != PlayState::Disconnected;
        st.player = PlayState::Disconnected;
        if was_up {
            st.events.push(ReceiverEvent::Disconnected);
        }
        drop(st);
        self.shared.changed.notify_all();
    }
}

/// One Cast device. Make it with [`CastReceiver::connect`].
pub struct CastReceiver {
    id: String,
    name: String,
    addr: SocketAddr,
    timing: Timing,
    sender_id: String,
    next_id: Arc<AtomicU32>,
    shared: Arc<Shared>,
    conn: Option<Connection>,
    /// [`Receiver::close`] was called: no more automatic rejoining.
    closed: bool,
}

impl CastReceiver {
    /// Connects to a device found by [`crate::Discovery`] and starts the Default Media Receiver
    /// on it (or joins it when it already runs). Blocks for a second or two.
    pub fn connect(device: &Device) -> Result<CastReceiver, CastError> {
        let ip = device
            .preferred_address()
            .ok_or_else(|| CastError::Connect("the device has no address".into()))?;
        CastReceiver::connect_addr(&device.id, &device.name, SocketAddr::new(ip, device.port))
    }

    /// [`CastReceiver::connect`] for an address known by other means (a typed IP, a test).
    pub fn connect_addr(id: &str, name: &str, addr: SocketAddr) -> Result<CastReceiver, CastError> {
        CastReceiver::connect_with(id, name, addr, Timing::default())
    }

    pub fn connect_with(
        id: &str,
        name: &str,
        addr: SocketAddr,
        timing: Timing,
    ) -> Result<CastReceiver, CastError> {
        let mut random = [0u8; 4];
        getrandom::fill(&mut random).map_err(|e| CastError::Other(e.to_string()))?;
        let mut me = CastReceiver {
            id: id.into(),
            name: name.into(),
            addr,
            timing,
            sender_id: format!("sender-{:08x}", u32::from_be_bytes(random)),
            next_id: Arc::new(AtomicU32::new(1)),
            shared: Arc::new(Shared {
                state: Mutex::new(State::new()),
                changed: Condvar::new(),
            }),
            conn: None,
            closed: false,
        };
        me.establish(true)?;
        Ok(me)
    }

    /// The address that was connected to.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Opens the connection and brings the app to a state where media can be loaded. With
    /// `launch` false a session that no longer runs is not started again.
    fn establish(&mut self, launch: bool) -> Result<(), CastError> {
        self.conn = None;
        {
            let mut st = self.shared.lock();
            st.app = None;
            // The new connection starts from what the device says, not from what was cached.
            st.media_session = None;
        }
        let conn = Connection::open(
            self.addr,
            self.sender_id.clone(),
            self.next_id.clone(),
            self.timing,
            CastHandler {
                shared: self.shared.clone(),
                next_id: self.next_id.clone(),
                sender_id: self.sender_id.clone(),
            },
        )?;
        conn.send(
            conn::NS_CONNECTION,
            RECEIVER_ID,
            &json!({"type": "CONNECT", "connType": 0, "userAgent": "vuna"}),
        )?;
        conn.request(NS_RECEIVER, RECEIVER_ID, json!({"type": "GET_STATUS"}))?;
        if self.shared.lock().app.is_none() && launch {
            let reply = conn.request(
                NS_RECEIVER,
                RECEIVER_ID,
                json!({"type": "LAUNCH", "appId": DEFAULT_MEDIA_RECEIVER}),
            )?;
            if reply["type"] == "LAUNCH_ERROR" {
                let why = reply["reason"].as_str().unwrap_or("unknown reason");
                return Err(CastError::Launch(why.into()));
            }
            self.wait_until(LAUNCH_WAIT, |st| st.app.is_some())
                .map_err(|_| CastError::Launch("the app did not start in time".into()))?;
            // Its page may still be loading: a `LOAD` now is the first send that fails while the
            // second one, to the app that stayed up, works. Not ready in time is tried anyway.
            let _ = self.wait_until(LAUNCH_WAIT, |st| st.app.as_ref().is_some_and(|a| a.ready));
        }
        let app = self.shared.lock().app.clone();
        if let Some(app) = app {
            conn.send(
                NS_CONNECTION,
                &app.transport_id,
                &json!({"type": "CONNECT", "connType": 0}),
            )?;
            // A running session reports itself (the rejoin case); an empty answer is fine.
            match conn.request(NS_MEDIA, &app.transport_id, json!({"type": "GET_STATUS"})) {
                Ok(_) => {}
                // An app that does not answer yet is connected to once more before going on.
                Err(CastError::Timeout) => {
                    conn.send(
                        NS_CONNECTION,
                        &app.transport_id,
                        &json!({"type": "CONNECT", "connType": 0}),
                    )?;
                    match conn.request(NS_MEDIA, &app.transport_id, json!({"type": "GET_STATUS"})) {
                        Ok(_) | Err(CastError::Timeout) => {}
                        Err(e) => return Err(e),
                    }
                }
                Err(e) => return Err(e),
            }
        } else {
            // Nothing runs any more: say so instead of pretending.
            let mut st = self.shared.lock();
            if st.loaded {
                st.loaded = false;
                st.events.push(ReceiverEvent::Stopped);
            }
        }
        {
            let mut st = self.shared.lock();
            if st.player == PlayState::Disconnected {
                st.player = if st.loaded {
                    PlayState::Buffering
                } else {
                    PlayState::Idle
                };
            }
        }
        self.conn = Some(conn);
        Ok(())
    }

    /// Waits on the shared state until `done`, at most `limit`.
    fn wait_until(&self, limit: Duration, done: impl Fn(&State) -> bool) -> Result<(), ()> {
        let deadline = Instant::now() + limit;
        let mut st = self.shared.lock();
        while !done(&st) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(());
            }
            st = self
                .shared
                .changed
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Ok(())
    }

    /// A live connection, rejoining once when it dropped (not after [`Receiver::close`]).
    fn live(&mut self) -> Result<&Connection, CastError> {
        if self.closed {
            return Err(CastError::Disconnected);
        }
        if !self.conn.as_ref().is_some_and(Connection::is_alive) {
            self.rejoin()?;
        }
        self.conn.as_ref().ok_or(CastError::Disconnected)
    }

    fn rejoin(&mut self) -> Result<(), CastError> {
        self.establish(false)?;
        self.shared.lock().events.push(ReceiverEvent::Reconnected);
        Ok(())
    }

    /// The app's transport id and the running media session, for a media command.
    fn media_target(&mut self) -> Result<(String, i64), CastError> {
        self.live()?;
        let st = self.shared.lock();
        match (&st.app, st.media_session) {
            (Some(app), Some(id)) if st.loaded => Ok((app.transport_id.clone(), id)),
            _ => Err(CastError::NotLoaded),
        }
    }

    /// Sends a media command and checks the answer.
    fn media_command(&mut self, kind: &str, extra: Value) -> Result<(), CastError> {
        let (transport, session) = self.media_target()?;
        let mut payload = json!({"type": kind, "mediaSessionId": session});
        if let (Some(base), Some(more)) = (payload.as_object_mut(), extra.as_object()) {
            base.extend(more.clone());
        }
        let reply = self.live()?.request(NS_MEDIA, &transport, payload)?;
        check_reply(&reply)
    }
}

/// Turns the device's error replies into errors.
fn check_reply(reply: &Value) -> Result<(), CastError> {
    match reply["type"].as_str().unwrap_or("") {
        "LOAD_FAILED" | "LOAD_CANCELLED" => Err(CastError::Media(
            reply["detailedErrorCode"].as_i64().map_or_else(
                || "load failed".to_string(),
                |c| format!("load failed ({c})"),
            ),
        )),
        "INVALID_REQUEST" | "INVALID_PLAYER_STATE" => Err(CastError::Media(
            reply["reason"]
                .as_str()
                .unwrap_or("invalid request")
                .to_string(),
        )),
        _ => Ok(()),
    }
}

impl Receiver for CastReceiver {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> ReceiverKind {
        ReceiverKind::Cast
    }

    fn load(&mut self, media: &MediaSpec, start: f64) -> Result<(), CastError> {
        self.live()?;
        if self.shared.lock().app.is_none() {
            // The app ended (the TV remote): start it again for this load.
            self.establish(true)?;
        }
        let transport = self
            .shared
            .lock()
            .app
            .as_ref()
            .map(|a| a.transport_id.clone())
            .ok_or(CastError::NotLoaded)?;
        let session = self
            .shared
            .lock()
            .app
            .as_ref()
            .map(|a| a.session_id.clone());

        let mut info = json!({
            "contentId": media.url,
            "contentType": media.content_type,
            "streamType": "BUFFERED",
        });
        if let Some(title) = &media.title {
            info["metadata"] = json!({"metadataType": 0, "title": title});
        }
        let mut payload = json!({
            "type": "LOAD",
            "sessionId": session,
            "autoplay": true,
            "currentTime": start.max(0.0),
            "media": info,
        });
        if let Some(sub) = &media.subtitle {
            payload["media"]["tracks"] = json!([{
                "trackId": 1,
                "type": "TEXT",
                "subtype": "SUBTITLES",
                "trackContentId": sub.url,
                "trackContentType": "text/vtt",
                "language": sub.language,
                "name": sub.name,
            }]);
            payload["activeTrackIds"] = json!([1]);
        }
        {
            let mut st = self.shared.lock();
            st.ignore_session = st.media_session.take();
            st.loaded = true;
            st.player = PlayState::Buffering;
            st.duration = None;
            st.set_position(start.max(0.0));
        }
        let reply = self.live()?.request(NS_MEDIA, &transport, payload);
        let result = reply.and_then(|r| check_reply(&r));
        if let Err(e) = result {
            let mut st = self.shared.lock();
            st.loaded = false;
            st.ignore_session = None;
            st.player = PlayState::Idle;
            // The failure is the return value; do not report it a second time as an event.
            st.events
                .retain(|ev| !matches!(ev, ReceiverEvent::Failed(_)));
            return Err(e);
        }
        self.wait_until(LAUNCH_WAIT, |st| {
            st.media_session.is_some() || st.player == PlayState::Failed
        })
        .map_err(|_| CastError::Timeout)?;
        if self.shared.lock().player == PlayState::Failed {
            return Err(CastError::Media("the receiver refused the media".into()));
        }
        self.shared.lock().events.push(ReceiverEvent::Loaded);
        Ok(())
    }

    fn play(&mut self) -> Result<(), CastError> {
        self.media_command("PLAY", json!({}))
    }

    fn pause(&mut self) -> Result<(), CastError> {
        self.media_command("PAUSE", json!({}))
    }

    fn stop(&mut self) -> Result<(), CastError> {
        // Neither answer is waited for: the app is closed on the device whatever it says, and
        // the window must not hang on a device that is slow to reply.
        if let Ok((transport, session)) = self.media_target()
            && let Ok(conn) = self.live()
        {
            let _ = conn.fire(
                NS_MEDIA,
                &transport,
                json!({"type": "STOP", "mediaSessionId": session}),
            );
        }
        let session = self
            .shared
            .lock()
            .app
            .as_ref()
            .map(|a| a.session_id.clone());
        if let (Some(session), Ok(conn)) = (session, self.live()) {
            let _ = conn.fire(
                NS_RECEIVER,
                RECEIVER_ID,
                json!({"type": "STOP", "sessionId": session}),
            );
        }
        let mut st = self.shared.lock();
        st.loaded = false;
        st.media_session = None;
        st.app = None;
        st.player = PlayState::Idle;
        Ok(())
    }

    fn seek(&mut self, position: f64) -> Result<(), CastError> {
        let position = position.max(0.0);
        self.media_command("SEEK", json!({"currentTime": position}))?;
        // The device confirms with a status; the bar need not wait for it.
        self.shared.lock().set_position(position);
        Ok(())
    }

    fn set_volume(&mut self, level: f32) -> Result<(), CastError> {
        let level = level.clamp(0.0, 1.0);
        self.live()?.fire(
            NS_RECEIVER,
            RECEIVER_ID,
            json!({"type": "SET_VOLUME", "volume": {"level": level}}),
        )?;
        self.shared.lock().volume = level;
        Ok(())
    }

    fn set_mute(&mut self, muted: bool) -> Result<(), CastError> {
        self.live()?.fire(
            NS_RECEIVER,
            RECEIVER_ID,
            json!({"type": "SET_VOLUME", "volume": {"muted": muted}}),
        )?;
        self.shared.lock().muted = muted;
        Ok(())
    }

    fn set_rate(&mut self, rate: f64) -> Result<(), CastError> {
        let rate = rate.clamp(0.5, 2.0);
        let (transport, session) = self.media_target()?;
        // Not waited for, like the volume: the device reports the new state itself.
        self.live()?.fire(
            NS_MEDIA,
            &transport,
            json!({"type": "SET_PLAYBACK_RATE", "mediaSessionId": session, "playbackRate": rate}),
        )?;
        self.shared.lock().rate = rate;
        Ok(())
    }

    fn status(&self) -> RemoteStatus {
        let st = self.shared.lock();
        let mut position = st.position;
        if st.player == PlayState::Playing {
            position += st.position_at.elapsed().as_secs_f64() * st.rate;
        }
        if let Some(d) = st.duration {
            position = position.min(d);
        }
        RemoteStatus {
            state: st.player,
            position,
            duration: st.duration,
            volume: st.volume,
            muted: st.muted,
        }
    }

    fn take_events(&mut self) -> Vec<ReceiverEvent> {
        std::mem::take(&mut self.shared.lock().events)
    }

    fn reconnect(&mut self) -> Result<(), CastError> {
        self.closed = false;
        if self.conn.as_ref().is_some_and(Connection::is_alive) {
            return Ok(());
        }
        self.rejoin()
    }

    fn close(&mut self) {
        self.closed = true;
        // Set first so the thread ending does not report its own closing as a lost connection.
        self.shared.lock().player = PlayState::Disconnected;
        let transport = self
            .shared
            .lock()
            .app
            .as_ref()
            .map(|a| a.transport_id.clone());
        if let Some(mut conn) = self.conn.take() {
            let mut ids = vec![RECEIVER_ID];
            if let Some(t) = &transport {
                ids.push(t);
            }
            conn.close(&ids);
        }
    }
}

impl Drop for CastReceiver {
    fn drop(&mut self) {
        if !self.closed {
            self.close();
        }
    }
}

impl std::fmt::Debug for CastReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CastReceiver")
            .field("name", &self.name)
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}
