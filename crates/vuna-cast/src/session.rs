//! One whole send: prepare the file, connect, serve, load. The pieces are public on their own;
//! this is the order the app uses them in, so the UI lane has one call to make.

use crate::cast::{CastReceiver, Timing};
use crate::discovery::Device;
use crate::prepare::{self, Action, Decision, PrepareError, Prepared, tier_from_model};
use crate::receiver::{CastError, MediaSpec, Receiver, ReceiverEvent, SubtitleSpec};
use crate::serve::{
    MediaServer, ServeConfig, ServeError, SessionSlot, check_bindable, interface_toward,
};
use crate::subtitle;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;
use vuna_videoedit::backend::CancelFlag;
use vuna_videoedit::ffmpeg::Ffmpeg;

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Prepare(#[from] PrepareError),
    #[error(transparent)]
    Serve(#[from] ServeError),
    #[error(transparent)]
    Cast(#[from] CastError),
    /// The receiver refused a file that was sent on a guess (HEVC, AV1 ...). It would need a
    /// re-encode; the UI says so.
    #[error("the device cannot play this file (tried as it is): {0}")]
    GambleFailed(CastError),
}

pub struct SessionOptions {
    pub timing: Timing,
    /// Send the subtitle found next to the video.
    pub subtitle: bool,
    /// Close the media server when the device has not fetched anything after this long.
    pub first_request_timeout: Duration,
    /// Stops the remux.
    pub cancel: CancelFlag,
    /// Listen here instead of on the interface that reaches the device. Tests use loopback.
    pub bind: Option<IpAddr>,
}

impl Default for SessionOptions {
    fn default() -> SessionOptions {
        SessionOptions {
            timing: Timing::default(),
            subtitle: true,
            first_request_timeout: Duration::from_secs(30),
            cancel: CancelFlag::new(),
            bind: None,
        }
    }
}

/// A send in progress. Dropping it (or [`CastSession::close`]) closes the server and the
/// connection, forgets the token and deletes the remuxed copy. The picture on the TV stays until
/// [`Receiver::stop`] is called.
pub struct CastSession {
    // Declared so the server closes before the temporary file goes.
    receiver: CastReceiver,
    server: MediaServer,
    prepared: Prepared,
}

impl CastSession {
    /// Sends `file` to `device`, starting at `start` seconds. Blocks while it remuxes (when the
    /// file needs it, `progress` gets 0 to 1), connects and loads: call it off the UI thread.
    pub fn start(
        slot: &SessionSlot,
        device: &Device,
        file: &Path,
        start: f64,
        ffmpeg: &Ffmpeg,
        options: &SessionOptions,
        progress: &mut dyn FnMut(f64),
    ) -> Result<CastSession, SessionError> {
        if slot.is_busy() {
            return Err(ServeError::Busy.into());
        }
        let peer = device
            .preferred_address()
            .ok_or_else(|| CastError::Connect("the device has no address".into()))?;
        let tier = tier_from_model(device.model.as_deref());
        let prepared = prepare::prepare(ffmpeg, file, tier, &options.cancel, progress)?;

        let bind = match options.bind {
            Some(ip) => ip,
            None => interface_toward(peer)
                .map_err(|e| CastError::Connect(format!("no route to the device: {e}")))?,
        };
        check_bindable(bind)?;

        let mut receiver = CastReceiver::connect_with(
            &device.id,
            &device.name,
            std::net::SocketAddr::new(peer, device.port),
            options.timing,
        )?;

        let sub = options
            .subtitle
            .then(|| subtitle::find_sidecar(file).and_then(|p| subtitle::load(&p, file)))
            .flatten();
        let sub_language = sub.as_ref().map(|s| s.language.clone());
        let mut config = ServeConfig::new(bind, prepared.path.clone());
        config.content_type = prepared.content_type.clone();
        config.subtitle = sub;
        config.allowed_peer = Some(peer);
        config.first_request_timeout = Some(options.first_request_timeout);
        let server = MediaServer::start(slot, config)?;

        let spec = MediaSpec {
            url: server.video_url(),
            content_type: prepared.content_type.clone(),
            title: file.file_stem().map(|s| s.to_string_lossy().into_owned()),
            subtitle: server.subtitle_url().map(|url| SubtitleSpec {
                url,
                language: sub_language.unwrap_or_else(|| "und".into()),
                name: "Subtitles".into(),
            }),
        };
        if let Err(e) = receiver.load(&spec, start) {
            return Err(if e.is_media_problem() && prepared.decision.is_a_gamble() {
                SessionError::GambleFailed(e)
            } else {
                e.into()
            });
        }
        Ok(CastSession {
            receiver,
            server,
            prepared,
        })
    }

    pub fn receiver(&mut self) -> &mut CastReceiver {
        &mut self.receiver
    }

    pub fn server(&self) -> &MediaServer {
        &self.server
    }

    pub fn decision(&self) -> &Decision {
        &self.prepared.decision
    }

    /// The file was copied into an mp4 for this send.
    pub fn was_remuxed(&self) -> bool {
        matches!(self.prepared.decision.action, Action::Remux { .. })
    }

    /// What happened on the device since the last call.
    pub fn take_events(&mut self) -> Vec<ReceiverEvent> {
        self.receiver.take_events()
    }

    /// Closes the connection, the server and the temporary copy.
    pub fn close(self) {}
}
