//! Subtitles made from what is said in a video (issue #12), on the user's own computer.
//!
//! The sound of the video is decoded by ffmpeg to 16 kHz mono and handed, a few minutes at a time,
//! to a speech recognizer that runs here: Apple's on-device recognition on macOS (a small Swift
//! helper beside the app, see `helper/speech_helper.swift`), or whisper.cpp with a model file the
//! user downloaded once from Hugging Face (`feature = "whisper"`). What it hears comes back as
//! pieces of text with their times; [`segment`] cuts them into subtitles of at most two lines and
//! about seven seconds, [`srt`] writes them, and [`output`] decides where the file goes so that
//! the player finds it as it finds any subtitle next to a video.
//!
//! Nothing here sends the audio anywhere. The only network use is the model download
//! ([`download`]), which the user starts and can cancel.

pub mod apple;
pub mod audio;
pub mod catalog;
pub mod download;
pub mod export;
pub mod job;
pub mod output;
pub mod segment;
pub mod srt;
#[cfg(feature = "whisper")]
mod whisper;

pub use job::{Engine, Error, Outcome, Progress, Request, Stage, run};
// What the app needs of the editor's ffmpeg backend to start a run.
pub use vuna_videoedit::Ffmpeg;
pub use vuna_videoedit::backend::CancelFlag;

/// A run of the transcript with its time, in seconds: of the stretch of sound that was handed to
/// the recognizer, then (once [`job`] adds the offset) of the video.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// As the recognizer gave it: English words start with their space (" world"), Japanese
    /// pieces are a character or a few.
    pub text: String,
    pub start: f64,
    pub end: f64,
}

/// Whether this build can run whisper.cpp.
pub const WHISPER: bool = cfg!(feature = "whisper");
