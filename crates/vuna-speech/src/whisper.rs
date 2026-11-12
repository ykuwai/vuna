//! whisper.cpp (MIT) through whisper-rs: a model file from the catalogue, run on this computer.
//!
//! Each stretch of sound is one `whisper_full` run with token timestamps, so a sentence can be cut
//! between any two tokens. The language is detected on the first stretch when the user left it to
//! Automatic and kept for the rest, so a film does not change language halfway. Few threads (at
//! most four, half the cores): the computer stays usable while it works; on Apple computers the
//! GPU (Metal) does most of the work anyway.

use crate::Piece;
use crate::job::{Error, Recognizer};
use std::path::Path;
use std::sync::Arc;
use vuna_videoedit::backend::CancelFlag;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

/// Japanese with its punctuation, so Whisper writes Japanese with it too (without a hint it often
/// leaves out 。 and 、, and then sentences cannot be told apart).
/// Words that turn up in any conversation, so little of it can leak into the subtitles.
const JAPANESE_PROMPT: &str = "はい。そうですね、わかりました。";

pub(crate) struct Whisper {
    ctx: WhisperContext,
    /// A code (`ja`), or `None` until the first stretch tells.
    language: Option<String>,
    threads: i32,
}

impl Whisper {
    pub(crate) fn load(model: &Path, language: Option<&str>) -> Result<Whisper, Error> {
        whisper_rs::install_logging_hooks();
        let params = WhisperContextParameters::default();
        let ctx = WhisperContext::new_with_params(model, params)
            .map_err(|e| Error::Engine(format!("the model could not be loaded: {e}")))?;
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Ok(Whisper {
            ctx,
            language: language.map(str::to_owned),
            threads: (cores / 2).clamp(1, 4) as i32,
        })
    }
}

impl Recognizer for Whisper {
    fn transcribe(
        &mut self,
        pcm: &[f32],
        cancel: &CancelFlag,
        progress: Arc<dyn Fn(f64) + Send + Sync>,
    ) -> Result<Vec<Piece>, Error> {
        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| Error::Engine(e.to_string()))?;
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: -1.0,
        });
        params.set_n_threads(self.threads);
        params.set_language(Some(self.language.as_deref().unwrap_or("auto")));
        params.set_translate(false);
        params.set_token_timestamps(true);
        params.set_suppress_nst(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_special(false);
        params.set_print_timestamps(false);
        if self.language.as_deref() == Some("ja") {
            params.set_initial_prompt(JAPANESE_PROMPT);
        }
        params.set_progress_callback_safe(move |percent: i32| {
            progress(f64::from(percent.clamp(0, 100)) / 100.0)
        });
        // A boxed closure: whisper-rs hands its trampoline the box it makes of this, typed as
        // the closure, so the two must be the same type.
        let stop = cancel.clone();
        let abort: Box<dyn FnMut() -> bool> = Box::new(move || stop.is_cancelled());
        params.set_abort_callback_safe(abort);

        let ran = state.full(params, pcm);
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        ran.map_err(|e| Error::Engine(e.to_string()))?;

        if self.language.is_none() {
            self.language =
                whisper_rs::get_lang_str(state.full_lang_id_from_state()).map(str::to_owned);
        }
        let eot = self.ctx.token_eot();
        let mut pieces = Vec::new();
        for segment in state.as_iter() {
            let seg_start = segment.start_timestamp() as f64 / 100.0;
            let seg_end = segment.end_timestamp() as f64 / 100.0;
            // Tokens may hold part of a character (Japanese is several tokens a character):
            // bytes are gathered until they make whole text.
            let mut bytes: Vec<u8> = Vec::new();
            let mut start = None;
            for i in 0..segment.n_tokens() {
                let Some(token) = segment.get_token(i) else {
                    continue;
                };
                let data = token.token_data();
                if data.id >= eot {
                    continue;
                }
                let Ok(b) = token.to_bytes() else {
                    continue;
                };
                let t0 = (data.t0 as f64 / 100.0).clamp(seg_start, seg_end);
                let t1 = (data.t1 as f64 / 100.0).clamp(seg_start, seg_end);
                start.get_or_insert(t0);
                bytes.extend_from_slice(b);
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    pieces.push(Piece {
                        text: text.to_owned(),
                        start: start.take().unwrap_or(t0),
                        end: t1.max(t0),
                    });
                    bytes.clear();
                }
            }
        }
        Ok(pieces)
    }

    fn language(&self) -> Option<String> {
        self.language.clone()
    }
}
