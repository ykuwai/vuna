//! One run: a video's sound to a subtitle file next to it.

use crate::Piece;
use crate::audio::{self, Chunker};
use crate::output::{self, Ledger};
use crate::segment::{self, Limits};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vuna_videoedit::backend::{CancelFlag, ExportError};

/// The sound is recognized this many seconds at a time (Apple's engine is fast and reports its
/// progress only at the end of a stretch, so its stretches are shorter)...
const STRETCH_SECS: f64 = 180.0;
const APPLE_STRETCH_SECS: f64 = 60.0;
/// ...each stretch ending at the quietest moment of this many seconds around that.
const CUT_WINDOW_SECS: f64 = 20.0;

/// Which recognizer to use, and what it needs.
#[derive(Clone, Debug, PartialEq)]
pub enum Engine {
    /// Apple's on-device recognition through the helper, for one locale (`ja-JP`).
    Apple {
        helper: PathBuf,
        locale: String,
        /// SFSpeechRecognizer even where SpeechAnalyzer is there (for testing).
        legacy: bool,
    },
    /// whisper.cpp with this model file.
    Whisper {
        model: PathBuf,
        /// The model writes Japanese only (kotoba-whisper): the language is Japanese.
        japanese_only: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Request {
    pub video: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// The audio track to listen to, 0 for the first.
    pub audio_track: usize,
    pub engine: Engine,
    /// A language code (`ja`, `en`), or `None` to let Whisper tell. Apple's engine goes by the
    /// locale of [`Engine::Apple`].
    pub language: Option<String>,
    /// vuna's cache folder (for a video whose folder cannot be written).
    pub cache: PathBuf,
    /// vuna's data folder (the ledger of the files made).
    pub data: PathBuf,
}

/// What the run is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Reading the file, loading the model.
    Preparing,
    /// macOS is fetching its speech model for the language (the first time only).
    Installing,
    Recognizing,
    /// Writing the file.
    Writing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub stage: Stage,
    /// Of the whole run, 0 to 1.
    pub fraction: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub path: PathBuf,
    /// The language written, as a code, when known.
    pub language: Option<String>,
    pub cues: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cancelled")]
    Cancelled,
    #[error("the video has no sound")]
    NoAudio,
    #[error("no speech was heard")]
    NoSpeech,
    #[error("the speech recognizer does not know this language")]
    Unsupported,
    #[error("speech recognition is not allowed in System Settings")]
    NotAuthorized,
    #[error("this build of vuna cannot use that engine")]
    NotBuilt,
    #[error("{0}")]
    Engine(String),
    #[error("ffmpeg: {0}")]
    Ffmpeg(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl From<ExportError> for Error {
    fn from(e: ExportError) -> Self {
        match e {
            ExportError::Cancelled => Error::Cancelled,
            other => Error::Ffmpeg(other.to_string()),
        }
    }
}

/// A speech recognizer, ready to hear stretches of sound one after another.
pub(crate) trait Recognizer {
    /// The pieces heard in `pcm` (16 kHz mono), timed from its start. `progress` hears how much
    /// of it is done, 0 to 1.
    fn transcribe(
        &mut self,
        pcm: &[f32],
        cancel: &CancelFlag,
        progress: Arc<dyn Fn(f64) + Send + Sync>,
    ) -> Result<Vec<Piece>, Error>;
    /// The language it writes, as a code, once known.
    fn language(&self) -> Option<String>;
}

/// Makes the subtitles for `request`, telling `progress` along the way. Blocks until done, failed
/// or cancelled (through `cancel`, which the run also sets itself when it fails, to stop ffmpeg).
pub fn run(
    request: &Request,
    cancel: &CancelFlag,
    progress: Arc<dyn Fn(Progress) + Send + Sync>,
) -> Result<Outcome, Error> {
    progress(Progress {
        stage: Stage::Preparing,
        fraction: 0.0,
    });
    let probe = audio::probe(&request.ffprobe, &request.video, cancel)?;
    if probe.audio_tracks == 0 {
        return Err(Error::NoAudio);
    }
    let track = request.audio_track.min(probe.audio_tracks - 1);
    let mut recognizer = start(request, cancel, &progress)?;
    let duration = probe.duration.unwrap_or(0.0);

    let stretch = match request.engine {
        Engine::Apple { .. } => APPLE_STRETCH_SECS,
        Engine::Whisper { .. } => STRETCH_SECS,
    };
    let mut chunker = Chunker::new(stretch, CUT_WINDOW_SECS);
    let mut pieces: Vec<Piece> = Vec::new();
    let failure: Mutex<Option<Error>> = Mutex::new(None);
    let mut hear = |start: f64, pcm: Vec<f32>, pieces: &mut Vec<Piece>| {
        if failure.lock().unwrap().is_some() {
            return;
        }
        let rate = audio::RATE as f64;
        // Only where something is heard: over silence the recognizers make words up (Whisper
        // repeats what it heard elsewhere, with times that are off).
        for (from, to) in audio::speech_regions(&pcm) {
            let at = start + from as f64 / rate;
            let len = (to - from) as f64 / rate;
            let report = progress.clone();
            let within: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(move |f: f64| {
                if duration > 0.0 {
                    report(Progress {
                        stage: Stage::Recognizing,
                        fraction: ((at + f * len) / duration).clamp(0.0, 0.99),
                    });
                }
            });
            within(0.0);
            match recognizer.transcribe(&pcm[from..to], cancel, within) {
                Ok(heard) => add(pieces, heard, at),
                Err(e) => {
                    *failure.lock().unwrap() = Some(e);
                    cancel.cancel();
                    return;
                }
            }
        }
    };
    let decoded = audio::decode(
        &request.ffmpeg,
        &request.video,
        track,
        cancel,
        &mut |samples| {
            if let Some((start, pcm)) = chunker.push(samples) {
                hear(start, pcm, &mut pieces);
            }
        },
    );
    if let Some(e) = failure.lock().unwrap().take() {
        return Err(e);
    }
    decoded?;
    if let Some((start, pcm)) = chunker.finish() {
        hear(start, pcm, &mut pieces);
    }
    if let Some(e) = failure.lock().unwrap().take() {
        return Err(e);
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }

    progress(Progress {
        stage: Stage::Writing,
        fraction: 0.99,
    });
    let language = match &request.engine {
        Engine::Whisper {
            japanese_only: true,
            ..
        } => Some("ja".to_owned()),
        _ => request.language.clone().or_else(|| recognizer.language()),
    }
    .filter(|l| !l.is_empty());
    let cues = segment::cues(
        &pieces,
        &Limits::for_language(language.as_deref().unwrap_or("en")),
    );
    if cues.is_empty() {
        return Err(Error::NoSpeech);
    }
    let text = crate::srt::to_srt(&cues);
    let mut ledger = Ledger::load(&request.data);
    let path = output::save(
        &request.video,
        language.as_deref(),
        &text,
        &request.cache,
        &mut ledger,
    )?;
    progress(Progress {
        stage: Stage::Writing,
        fraction: 1.0,
    });
    Ok(Outcome {
        path,
        language,
        cues: cues.len(),
    })
}

/// Adds the pieces of a stretch that started at `offset` seconds. A stretch's first English word
/// may come without its space (Apple's engine starts each file afresh).
fn add(pieces: &mut Vec<Piece>, heard: Vec<Piece>, offset: f64) {
    let needs_space = pieces
        .last()
        .is_some_and(|p| p.text.chars().last().is_some_and(|c| !c.is_whitespace()));
    for (i, mut p) in heard.into_iter().enumerate() {
        if i == 0
            && needs_space
            && p.text
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() && !segment::is_wide(c))
        {
            p.text.insert(0, ' ');
        }
        p.start += offset;
        p.end += offset;
        pieces.push(p);
    }
}

fn start(
    request: &Request,
    cancel: &CancelFlag,
    progress: &Arc<dyn Fn(Progress) + Send + Sync>,
) -> Result<Box<dyn Recognizer>, Error> {
    match &request.engine {
        #[cfg(target_os = "macos")]
        Engine::Apple {
            helper,
            locale,
            legacy,
        } => {
            let p = progress.clone();
            let apple = crate::apple::Apple::start(helper, locale, *legacy, cancel, &mut || {
                p(Progress {
                    stage: Stage::Installing,
                    fraction: 0.0,
                })
            })?;
            Ok(Box::new(apple))
        }
        #[cfg(feature = "whisper")]
        Engine::Whisper {
            model,
            japanese_only,
        } => {
            let language = if *japanese_only {
                Some("ja")
            } else {
                request.language.as_deref()
            };
            Ok(Box::new(crate::whisper::Whisper::load(model, language)?))
        }
        #[allow(unreachable_patterns)]
        _ => {
            let _ = (cancel, progress);
            Err(Error::NotBuilt)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(text: &str, start: f64) -> Piece {
        Piece {
            text: text.into(),
            start,
            end: start + 0.5,
        }
    }

    #[test]
    fn stretches_are_lined_up_with_the_video_and_words_kept_apart() {
        let mut all = Vec::new();
        add(&mut all, vec![p("Hello", 0.0), p(" there.", 0.5)], 0.0);
        add(&mut all, vec![p("Next", 0.2)], 180.0);
        add(&mut all, vec![p("次", 0.1)], 360.0);
        assert_eq!(all[2].text, " Next");
        assert_eq!(all[2].start, 180.2);
        assert_eq!(all[3].text, "次");
        assert_eq!(all[3].start, 360.1);
    }
}
