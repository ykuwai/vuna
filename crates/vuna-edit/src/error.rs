use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// Decoding or JPEG encoding failed in `vuna-image`.
    #[error("{0}")]
    Image(#[from] vuna_image::Error),
    #[error("encoding failed: {0}")]
    Encode(String),
    /// Asked for something the safety rules do not allow; nothing was written.
    #[error("refused: {0}")]
    Refused(&'static str),
    /// The original could not be moved to the trash, so it was not replaced; nothing changed.
    #[error("the original could not go to the trash: {0}")]
    Trash(String),
    /// The original went to the trash but its name could not be taken: the new picture is at
    /// `kept` instead.
    #[error("the new picture was kept at {kept:?}: {error}")]
    Stranded {
        kept: PathBuf,
        error: std::io::Error,
    },
    /// A planned part that is not built yet.
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
