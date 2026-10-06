//! One whole send: prepare the file, connect, serve, load. The pieces are public on their own;
//! this is the order the app uses them in, so the UI lane has one call to make. It works for
//! every kind of device: [`Device::kind`] picks the receiver (Google Cast or DLNA), what the
//! device can play, and the headers the server adds.

use crate::cast::{CastReceiver, Timing};
use crate::discovery::Device;
use crate::dlna::{self, DlnaHints, DlnaInfo, DlnaProfile, DlnaReceiver, DlnaTiming};
use crate::prepare::{self, Action, Decision, PrepareError, Prepared, Target, tier_from_model};
use crate::receiver::{CastError, MediaSpec, Receiver, ReceiverEvent, ReceiverKind, SubtitleSpec};
use crate::serve::{
    DlnaServe, MediaServer, ServeConfig, ServeError, SessionSlot, check_bindable, interface_toward,
};
use crate::subtitle;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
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
    /// Answer only the device's own address (design 4.5). Turn it off for a renderer that
    /// fetches from another address than the one it was found at.
    pub restrict_peer: bool,
    /// DLNA only: how the device is treated, instead of the guess from its name.
    pub dlna_profile: Option<DlnaProfile>,
    /// DLNA only: intervals and limits, instead of the real ones.
    pub dlna_timing: Option<DlnaTiming>,
}

impl Default for SessionOptions {
    fn default() -> SessionOptions {
        SessionOptions {
            timing: Timing::default(),
            subtitle: true,
            first_request_timeout: Duration::from_secs(30),
            cancel: CancelFlag::new(),
            bind: None,
            restrict_peer: true,
            dlna_profile: None,
            dlna_timing: None,
        }
    }
}

/// A send in progress. Dropping it (or [`CastSession::close`]) closes the server and the
/// connection, forgets the token and deletes the remuxed copy. The picture on the TV stays until
/// [`Receiver::stop`] is called.
pub struct CastSession {
    // Declared so the receiver closes first and the server before the temporary file goes.
    receiver: Box<dyn Receiver>,
    server: MediaServer,
    prepared: Prepared,
}

/// The receiver of a send before it is boxed: DLNA needs its hints set once the server runs.
enum Connection {
    Cast(CastReceiver),
    Dlna(DlnaReceiver),
}

impl Connection {
    fn as_receiver(&mut self) -> &mut dyn Receiver {
        match self {
            Connection::Cast(r) => r,
            Connection::Dlna(r) => r,
        }
    }

    fn boxed(self) -> Box<dyn Receiver> {
        match self {
            Connection::Cast(r) => Box::new(r),
            Connection::Dlna(r) => Box::new(r),
        }
    }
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
        let dlna: Option<(Arc<DlnaInfo>, DlnaProfile)> = match device.kind {
            ReceiverKind::Cast => None,
            ReceiverKind::Dlna => {
                let info = dlna::lookup(&device.id).ok_or_else(|| {
                    CastError::Connect("the device is not known any more, search again".into())
                })?;
                let profile = options
                    .dlna_profile
                    .clone()
                    .unwrap_or_else(|| DlnaProfile::for_device(&info));
                Some((info, profile))
            }
            ReceiverKind::AirPlay => {
                return Err(CastError::Other("AirPlay is not supported yet".into()).into());
            }
        };
        let target = match &dlna {
            Some((_, profile)) => Target::Dlna(profile.clone()),
            None => Target::Cast(tier_from_model(device.model.as_deref())),
        };
        let prepared = prepare::prepare_for(ffmpeg, file, &target, &options.cancel, progress)?;

        let bind = match options.bind {
            Some(ip) => ip,
            None => interface_toward(peer)
                .map_err(|e| CastError::Connect(format!("no route to the device: {e}")))?,
        };
        check_bindable(bind)?;

        let mut connection = match &dlna {
            Some((info, profile)) => Connection::Dlna(DlnaReceiver::connect_with(
                info,
                profile.clone(),
                options.dlna_timing.unwrap_or_default(),
            )?),
            None => Connection::Cast(CastReceiver::connect_with(
                &device.id,
                &device.name,
                std::net::SocketAddr::new(peer, device.port),
                options.timing,
            )?),
        };

        let sub = options
            .subtitle
            .then(|| subtitle::find_sidecar(file).and_then(|p| subtitle::load(&p, file)))
            .flatten();
        let sub_language = sub.as_ref().map(|s| s.language.clone());
        let mut config = ServeConfig::new(bind, prepared.path.clone());
        config.content_type = prepared.content_type.clone();
        config.subtitle = sub;
        config.allowed_peer = options.restrict_peer.then_some(peer);
        config.first_request_timeout = Some(options.first_request_timeout);
        let profile_name = dlna.as_ref().and_then(|(_, p)| {
            p.send_profile_name
                .then(|| dlna_profile_name(&prepared))
                .flatten()
        });
        if let Some((_, profile)) = &dlna {
            let mut serve = DlnaServe::new(profile_name.as_deref());
            serve.caption_header = profile.caption_tags;
            config.dlna = Some(serve);
        }
        let server = MediaServer::start(slot, config)?;

        if let Connection::Dlna(r) = &mut connection {
            r.set_hints(DlnaHints {
                profile_name,
                size: std::fs::metadata(&prepared.path).ok().map(|m| m.len()),
                duration: Some(prepared.facts.duration).filter(|d| *d > 0.0),
                resolution: prepared
                    .facts
                    .video
                    .as_ref()
                    .and_then(|v| v.width.zip(v.height)),
                subtitle_srt_url: server.subtitle_srt_url(),
            });
        }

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
        if let Err(e) = connection.as_receiver().load(&spec, start) {
            return Err(if e.is_media_problem() && prepared.decision.is_a_gamble() {
                SessionError::GambleFailed(e)
            } else {
                e.into()
            });
        }
        Ok(CastSession {
            receiver: connection.boxed(),
            server,
            prepared,
        })
    }

    pub fn receiver(&mut self) -> &mut dyn Receiver {
        self.receiver.as_mut()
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

/// The DLNA media profile of what is served, when it is one of the certain ones.
fn dlna_profile_name(prepared: &Prepared) -> Option<String> {
    let audio = match prepared.decision.action {
        Action::Remux {
            audio_stream: Some(i),
        } => prepared.facts.audio.iter().find(|a| a.stream == i),
        _ => prepared.facts.audio.first(),
    };
    let video = prepared.facts.video.as_ref();
    dlna::profile::profile_name(
        &prepared.content_type,
        video.map(|v| v.codec.as_str()),
        audio.map(|a| a.codec.as_str()),
        video.and_then(|v| v.width),
    )
}
