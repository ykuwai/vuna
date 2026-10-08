//! What every kind of receiver (Google Cast now, DLNA and AirPlay later) looks like to the app.

use std::time::Duration;

/// Which protocol a receiver speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReceiverKind {
    Cast,
    Dlna,
    AirPlay,
}

/// What to play. The URLs point at the [`crate::MediaServer`] of the send.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaSpec {
    pub url: String,
    pub content_type: String,
    /// Shown on the TV while it plays.
    pub title: Option<String>,
    pub subtitle: Option<SubtitleSpec>,
}

/// A WebVTT subtitle track served next to the video.
#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleSpec {
    pub url: String,
    /// BCP 47, `und` when unknown.
    pub language: String,
    pub name: String,
}

/// Where a receiver is in the playback of what was loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    /// Nothing is loaded (or the receiver's app was stopped).
    Idle,
    /// Loaded, waiting for data (also after a seek).
    Buffering,
    Playing,
    Paused,
    /// Played to the end. The caller sends the next item, or stops.
    Ended,
    /// The receiver gave up on the media (a format it cannot play, a URL it cannot fetch).
    Failed,
    /// The connection to the receiver is gone; [`Receiver::reconnect`] can try to rejoin.
    Disconnected,
}

/// The last thing known about the receiver, never blocks to get.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RemoteStatus {
    pub state: PlayState,
    /// Seconds. While playing it is the position at the time of the last report plus the time
    /// since, so a UI that reads it twice a second sees a moving bar.
    pub position: f64,
    pub duration: Option<f64>,
    /// 0 to 1, the receiver's own volume (not the PC's).
    pub volume: f32,
    pub muted: bool,
}

impl RemoteStatus {
    pub const IDLE: RemoteStatus = RemoteStatus {
        state: PlayState::Idle,
        position: 0.0,
        duration: None,
        volume: 1.0,
        muted: false,
    };
}

/// Something that happened on its own, read with [`Receiver::take_events`].
#[derive(Clone, Debug, PartialEq)]
pub enum ReceiverEvent {
    /// The media is known to the receiver and starts.
    Loaded,
    /// Played to the end.
    Finished,
    /// The receiver could not play the media after accepting it (see [`CastError::is_media_problem`]).
    Failed(CastError),
    /// The receiver's app was closed from outside (the TV remote, another phone).
    Stopped,
    /// The connection dropped (the Wi-Fi, the device went to sleep, it was unplugged).
    Disconnected,
    /// [`Receiver::reconnect`] joined the running session again.
    Reconnected,
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CastError {
    #[error("cannot reach the receiver: {0}")]
    Connect(String),
    #[error("the receiver did not answer in time")]
    Timeout,
    #[error("the connection to the receiver is closed")]
    Disconnected,
    #[error("the receiver spoke out of turn: {0}")]
    Protocol(String),
    #[error("the receiver's app could not be started: {0}")]
    Launch(String),
    /// The receiver refused the media (`LOAD_FAILED`, `INVALID_REQUEST`) or gave up on it.
    #[error("the receiver could not play the media: {0}")]
    Media(String),
    #[error("nothing is loaded on the receiver")]
    NotLoaded,
    #[error("{0}")]
    Other(String),
}

impl CastError {
    /// The receiver answered but did not like the media. This is when the UI offers to convert
    /// (HEVC, AV1, a profile the model lacks) or says the format is not supported.
    pub fn is_media_problem(&self) -> bool {
        matches!(self, CastError::Media(_))
    }
}

/// One receiver. Calls that talk to the device block until it answers (at most
/// [`REQUEST_TIMEOUT`]); [`Receiver::status`] and [`Receiver::take_events`] never do.
pub trait Receiver: Send {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn kind(&self) -> ReceiverKind;
    /// Starts `media` at `start` seconds.
    fn load(&mut self, media: &MediaSpec, start: f64) -> Result<(), CastError>;
    fn play(&mut self) -> Result<(), CastError>;
    fn pause(&mut self) -> Result<(), CastError>;
    /// Stops the media and closes the receiver's app (the TV goes back to its home screen).
    fn stop(&mut self) -> Result<(), CastError>;
    fn seek(&mut self, position: f64) -> Result<(), CastError>;
    /// `level` is 0 to 1.
    fn set_volume(&mut self, level: f32) -> Result<(), CastError>;
    fn set_mute(&mut self, muted: bool) -> Result<(), CastError>;
    /// The playback speed (1 is normal). A device that cannot change it says so.
    fn set_rate(&mut self, _rate: f64) -> Result<(), CastError> {
        Err(CastError::Other(
            "this device cannot change the speed".into(),
        ))
    }
    /// The last known state, from the connection's own thread. Cheap, call it every frame.
    fn status(&self) -> RemoteStatus;
    /// What happened since the last call, oldest first.
    fn take_events(&mut self) -> Vec<ReceiverEvent>;
    /// Joins the session that still runs on the receiver after a lost connection. It does not
    /// load anything again, so playback goes on where the receiver is.
    fn reconnect(&mut self) -> Result<(), CastError>;
    /// Says goodbye and closes the connection. The media keeps playing unless [`Receiver::stop`]
    /// was called first.
    fn close(&mut self);
}

/// Longest wait for an answer to one command.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
