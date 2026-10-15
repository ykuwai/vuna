use std::io;
use std::path::PathBuf;
use std::sync::Arc;

/// What can go wrong. The messages are for a log or a developer; the app shows its own
/// translated text per variant.
#[derive(Clone, Debug, thiserror::Error)]
pub enum RecordError {
    /// The system has no audio input at all.
    #[error("no microphone was found")]
    NoInputDevice,
    /// The saved microphone is not connected now (the name is the saved one).
    #[error("the microphone \"{0}\" is not connected")]
    DeviceNotFound(String),
    /// The system refused access to the microphone.
    #[error("access to the microphone was denied; {}", permission_hint())]
    PermissionDenied,
    #[error("the microphone is in use by another application")]
    DeviceBusy,
    /// The device went away while opening or recording.
    #[error("the microphone was disconnected")]
    DeviceUnavailable,
    #[error("the microphone offers no usable format: {0}")]
    UnsupportedFormat(String),
    /// The take's file exists; nothing is ever replaced.
    #[error("{} already exists", .0.display())]
    AlreadyExists(PathBuf),
    /// The take was stopped during the count-in: no file.
    #[error("the recording was stopped before it started")]
    StoppedBeforeStart,
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: Arc<io::Error>,
    },
    /// Anything else the audio system reported.
    #[error("audio system error: {0}")]
    Backend(String),
}

impl RecordError {
    pub(crate) fn io(context: impl Into<String>, e: io::Error) -> RecordError {
        RecordError::Io {
            context: context.into(),
            source: Arc::new(e),
        }
    }
}

/// Where the user grants microphone access on this system.
pub fn permission_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "allow vuna in System Settings > Privacy & Security > Microphone"
    } else if cfg!(windows) {
        "turn on microphone access for desktop apps in Settings > Privacy & security > Microphone"
    } else {
        "check that the sound server (PipeWire or PulseAudio) allows recording and that the input is not muted"
    }
}
