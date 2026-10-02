use std::fmt;

use crate::Format;

/// Everything that can go wrong in this crate. Corrupt input is always an `Err`, never a panic.
#[derive(Debug)]
pub enum Error {
    /// Reading the file failed.
    Io(std::io::Error),
    /// The bytes are not a picture format this crate knows.
    Unrecognized,
    /// The format is recognised but cannot be decoded (yet), or a cargo feature is off.
    Unsupported(Format),
    /// A feature that was switched off at build time is needed (`raw-preview`).
    FeatureDisabled(&'static str),
    /// The decoder gave up on the data.
    Malformed(String),
    /// The picture has more pixels than the budget in the options.
    TooLarge { pixels: u64, limit: u64 },
    /// An animation has more frames or would take more memory than the limits allow.
    AnimationTooLarge { frames: u32, bytes: u64 },
    /// The cancel token was set between two stages.
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "i/o error: {e}"),
            Error::Unrecognized => f.write_str("not a recognised picture format"),
            Error::Unsupported(format) => write!(f, "{format:?} cannot be decoded yet"),
            Error::FeatureDisabled(name) => write!(f, "built without the `{name}` feature"),
            Error::Malformed(why) => write!(f, "damaged or unsupported data: {why}"),
            Error::TooLarge { pixels, limit } => {
                write!(f, "{pixels} pixels is above the limit of {limit}")
            }
            Error::AnimationTooLarge { frames, bytes } => {
                write!(
                    f,
                    "animation of {frames} frames ({bytes} bytes) is above the limit"
                )
            }
            Error::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        match e {
            image::ImageError::IoError(io) => Error::Io(io),
            image::ImageError::Limits(_) => Error::Malformed("decoder memory limit hit".into()),
            other => Error::Malformed(other.to_string()),
        }
    }
}

/// A flag the app sets from another thread to stop a decode between its stages.
///
/// Cloning gives another handle to the same flag. The crate never blocks on it; it only reads
/// it between stages (after reading, after decoding, after resizing, after colour conversion).
#[derive(Clone, Debug, Default)]
pub struct CancelToken(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn check(token: Option<&CancelToken>) -> Result<()> {
        match token {
            Some(t) if t.is_cancelled() => Err(Error::Cancelled),
            _ => Ok(()),
        }
    }
}
