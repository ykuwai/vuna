#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// Decoding or JPEG encoding failed in `vuna-image`.
    #[error("{0}")]
    Image(#[from] vuna_image::Error),
    #[error("encoding failed: {0}")]
    Encode(String),
    /// A planned part that is not built yet.
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;
