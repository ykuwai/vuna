//! Apple's on-device speech recognition (macOS), through `vuna-speech-helper`.
//!
//! The speech framework has only a Swift API, so a small Swift program (built from
//! `helper/speech_helper.swift` by this crate's build script, bundled in the app's
//! `Contents/Helpers`) does the recognizing. vuna writes each stretch of sound to a WAV file in
//! the temporary folder, hands the helper its path and reads back pieces of text with their times
//! as lines of JSON (the protocol is at the top of the Swift file). Cancelling kills the helper.
//!
//! On macOS 26 and later this is SpeechAnalyzer: no permission is asked and macOS fetches the
//! language's model itself the first time. Before that it is SFSpeechRecognizer with on-device
//! recognition required, which asks the user for permission once.

use std::path::{Path, PathBuf};

/// The helper's file name.
pub const HELPER: &str = "vuna-speech-helper";

/// Where the helper is: beside the running program (a development build), or in the app
/// bundle's `Contents/Helpers`.
pub fn find_helper() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [
        dir.join(HELPER),
        dir.join("..").join("Helpers").join(HELPER),
        // A test binary, in `deps` below the build folder.
        dir.join("..").join(HELPER),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// What the helper says this Mac can do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Support {
    /// SpeechAnalyzer (macOS 26 and later).
    pub analyzer: bool,
    /// The older recognizer, which asks for permission.
    pub legacy: bool,
    /// BCP 47 codes it recognizes (`ja-JP`, `en-US`, ...).
    pub locales: Vec<String>,
}

impl Support {
    /// The locale of the list that speaks `language` (`ja` or `ja-JP`), preferring the exact
    /// region, then the language's usual one.
    pub fn locale_for(&self, language: &str) -> Option<String> {
        let wanted = language.replace('_', "-");
        if let Some(l) = self
            .locales
            .iter()
            .find(|l| l.eq_ignore_ascii_case(&wanted))
        {
            return Some(l.clone());
        }
        let base = wanted.split('-').next().unwrap_or("").to_ascii_lowercase();
        let usual = match base.as_str() {
            "ja" => "ja-JP",
            "en" => "en-US",
            "zh" => "zh-CN",
            "ko" => "ko-KR",
            "fr" => "fr-FR",
            "de" => "de-DE",
            "es" => "es-ES",
            "it" => "it-IT",
            "pt" => "pt-BR",
            _ => "",
        };
        self.locales
            .iter()
            .find(|l| l.as_str() == usual)
            .or_else(|| {
                self.locales.iter().find(|l| {
                    l.split('-')
                        .next()
                        .is_some_and(|b| b.eq_ignore_ascii_case(&base))
                })
            })
            .cloned()
    }
}

/// Asks the helper at `helper` what it can do (a fraction of a second).
#[cfg(target_os = "macos")]
pub fn check(helper: &Path) -> Option<Support> {
    let out = std::process::Command::new(helper)
        .arg("--check")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(Support {
        analyzer: v["analyzer"].as_bool().unwrap_or(false),
        legacy: v["legacy"].as_bool().unwrap_or(false),
        locales: v["locales"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|l| l.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn check(_helper: &Path) -> Option<Support> {
    None
}

#[cfg(target_os = "macos")]
pub(crate) use running::Apple;

#[cfg(target_os = "macos")]
mod running {
    use crate::Piece;
    use crate::job::{Error, Recognizer};
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Stdio};
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::Duration;
    use vuna_videoedit::backend::CancelFlag;

    const POLL: Duration = Duration::from_millis(100);

    /// A running helper, ready for one language.
    pub(crate) struct Apple {
        child: Child,
        stdin: ChildStdin,
        lines: Receiver<String>,
        locale: String,
        wav: PathBuf,
    }

    impl Drop for Apple {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_file(&self.wav);
        }
    }

    impl Apple {
        /// Starts the helper for `locale` and waits until it is ready: macOS may first download
        /// the language's model (`installing` is told then).
        pub(crate) fn start(
            helper: &Path,
            locale: &str,
            legacy: bool,
            cancel: &CancelFlag,
            installing: &mut dyn FnMut(),
        ) -> Result<Apple, Error> {
            let mut cmd = vuna_videoedit::ffmpeg::command(helper);
            cmd.arg("--locale").arg(locale);
            if legacy {
                cmd.arg("--legacy");
            }
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| Error::Engine(format!("the speech helper did not start: {e}")))?;
            let stdin = child.stdin.take().expect("stdin is piped");
            let stdout = child.stdout.take().expect("stdout is piped");
            let (tx, lines) = channel();
            std::thread::Builder::new()
                .name("speech-helper-out".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                })
                .map_err(|e| Error::Engine(e.to_string()))?;
            let wav = std::env::temp_dir().join(format!(
                "vuna-speech-{}-{}.wav",
                std::process::id(),
                COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let mut apple = Apple {
                child,
                stdin,
                lines,
                locale: locale.to_owned(),
                wav,
            };
            loop {
                let v = apple.next(cancel)?;
                if v["installing"].as_bool() == Some(true) {
                    installing();
                } else if v["ready"].as_bool() == Some(true) {
                    if let Some(l) = v["locale"].as_str() {
                        apple.locale = l.to_owned();
                    }
                    return Ok(apple);
                } else if let Some(e) = v["error"].as_str() {
                    return Err(match e {
                        "unsupported-locale" => Error::Unsupported,
                        "not-authorized" => Error::NotAuthorized,
                        other => Error::Engine(other.to_owned()),
                    });
                }
            }
        }

        /// The next line of JSON, waiting for it while not cancelled.
        fn next(&mut self, cancel: &CancelFlag) -> Result<serde_json::Value, Error> {
            loop {
                if cancel.is_cancelled() {
                    let _ = self.child.kill();
                    return Err(Error::Cancelled);
                }
                match self.lines.recv_timeout(POLL) {
                    Ok(line) => {
                        if let Ok(v) = serde_json::from_str(&line) {
                            return Ok(v);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(Error::Engine("the speech helper stopped".into()));
                    }
                }
            }
        }
    }

    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    impl Recognizer for Apple {
        fn transcribe(
            &mut self,
            pcm: &[f32],
            cancel: &CancelFlag,
            progress: Arc<dyn Fn(f64) + Send + Sync>,
        ) -> Result<Vec<Piece>, Error> {
            crate::audio::write_wav(&self.wav, pcm).map_err(|e| Error::Engine(e.to_string()))?;
            let secs = (pcm.len() as f64 / crate::audio::RATE as f64).max(0.001);
            writeln!(self.stdin, "{}", self.wav.display())
                .and_then(|()| self.stdin.flush())
                .map_err(|e| Error::Engine(format!("the speech helper stopped: {e}")))?;
            let mut pieces = Vec::new();
            loop {
                let v = self.next(cancel)?;
                if let Some(text) = v["piece"].as_str() {
                    let start = v["start"].as_f64().unwrap_or(0.0);
                    let end = v["end"].as_f64().unwrap_or(start);
                    pieces.push(Piece {
                        text: text.to_owned(),
                        start,
                        end,
                    });
                } else if let Some(done) = v["progress"].as_f64() {
                    progress((done / secs).clamp(0.0, 1.0));
                } else if v["done"].as_bool() == Some(true) {
                    break;
                } else if let Some(e) = v["error"].as_str() {
                    return Err(Error::Engine(e.to_owned()));
                }
            }
            let _ = std::fs::remove_file(&self.wav);
            Ok(pieces)
        }

        fn language(&self) -> Option<String> {
            Some(self.locale.split('-').next().unwrap_or("").to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_are_matched_by_language() {
        let s = Support {
            analyzer: true,
            legacy: true,
            locales: vec![
                "en-GB".into(),
                "en-US".into(),
                "ja-JP".into(),
                "fr-CA".into(),
            ],
        };
        assert_eq!(s.locale_for("ja").as_deref(), Some("ja-JP"));
        assert_eq!(s.locale_for("en").as_deref(), Some("en-US"));
        assert_eq!(s.locale_for("en-GB").as_deref(), Some("en-GB"));
        assert_eq!(s.locale_for("en_GB").as_deref(), Some("en-GB"));
        assert_eq!(s.locale_for("fr").as_deref(), Some("fr-CA"));
        assert_eq!(s.locale_for("ko"), None);
    }
}
