//! Play on another device ("cast"): the foundation, without any UI (design `design-cast.md`,
//! D-205).
//!
//! | Need | Item |
//! |---|---|
//! | Find Cast devices and DLNA renderers, only when the user asks, in one stream | [`Discovery`], [`Device`] |
//! | Hand one file to a receiver over HTTP, for the length of one send | [`MediaServer`], [`ServeConfig`], [`SessionSlot`] |
//! | Talk to a Chromecast | [`CastReceiver`] through the [`Receiver`] trait |
//! | Talk to a DLNA renderer (a TV, a recorder, a Fire TV receiver app) | [`DlnaReceiver`] through the same trait, see [`dlna`] |
//! | Know what a device plays and what to do first | [`prepare`] |
//! | One call that does a whole send | [`CastSession`] |
//! | A pretend device for tests (feature `fake`) | `fake::FakeCast`, `fake::FakeDmr` |
//!
//! The crate has no UI, no libmpv and no Slint, so it is tested without a window. Nothing opens
//! a socket until the app asks: no listening at start up, no mDNS query until the device button
//! is pressed, no HTTP server except while a send runs.
//!
//! A typical send, as the app does it (see `examples/cast_send.rs`):
//!
//! ```no_run
//! # use vuna_cast::*;
//! # fn demo(device: Device, file: std::path::PathBuf, ffmpeg: vuna_videoedit::Ffmpeg) -> Result<(), Box<dyn std::error::Error>> {
//! let slot = SessionSlot::global();
//! let mut send = CastSession::start(&slot, &device, &file, 0.0, &ffmpeg, &Default::default(), &mut |_| {})?;
//! send.receiver().pause()?;
//! let status = send.receiver().status(); // cheap, every frame
//! send.close(); // closes the server and forgets the token
//! # let _ = status; Ok(()) }
//! ```

pub mod cast;
pub mod discovery;
pub mod dlna;
#[cfg(feature = "fake")]
pub mod fake;
pub mod prepare;
pub mod receiver;
pub mod serve;
pub mod session;
pub mod subtitle;

pub use cast::{CAST_PORT, CastReceiver, DEFAULT_MEDIA_RECEIVER, Timing};
pub use discovery::{
    CAST_SERVICE, Device, Discovery, DiscoveryEvent, DiscoveryOptions, device_from_service,
};
pub use dlna::{DlnaHints, DlnaInfo, DlnaProfile, DlnaReceiver, DlnaTiming, SsdpConfig};
pub use prepare::{
    Action, Blocker, Decision, DeviceTier, MediaFacts, PrepareError, Prepared, Risk, Target,
    Transcoding, decide, decide_dlna, prepare, prepare_for, prepare_with, tier_from_model,
};
pub use receiver::{
    CastError, MediaSpec, PlayState, Receiver, ReceiverEvent, ReceiverKind, RemoteStatus,
    SubtitleSpec,
};
pub use serve::{
    DlnaServe, MediaServer, ServeConfig, ServeError, ServerStats, SessionSlot, check_bindable,
    content_type_for, interface_toward,
};
pub use session::{CastSession, SessionError, SessionOptions, SessionReceiver};
// The app finds ffmpeg the way the editor does and hands it to [`CastSession::start`].
pub use vuna_videoedit::Ffmpeg;
pub use vuna_videoedit::backend::CancelFlag;
