//! A few seconds of an audio file as samples (D-083): what the music scan listens to when the tags
//! do not say whether a file is music or speech.
//!
//! One mpv core plays nothing aloud: its audio output is `pcm`, which writes the decoded sound
//! (mono, 16-bit, at the rate asked for) to a file in a folder of the caller's, as fast as it
//! decodes. Each piece is one `loadfile` with `start` and `length` set before it; with gapless
//! audio off the output is closed at the end of each file, so the file holds that piece and
//! nothing else once mpv says the file ended. The core is kept for the next piece and the next
//! file, so only the first piece pays for starting mpv.

use crate::mpv::{Event, Mpv};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::debug;

/// How long one piece may take before it is given up on: a file on a slow or sleeping disk, or
/// one mpv cannot seek in (a piece in the middle of some xHE-AAC files never ends).
const PIECE_TIMEOUT: Duration = Duration::from_secs(10);

/// Decodes pieces of audio files to samples. Not `Sync`: one thread uses it.
pub struct PcmReader {
    mpv: Mpv,
    out: PathBuf,
    rate: u32,
}

impl PcmReader {
    /// A reader that decodes to mono at `rate` Hz, writing its pieces to a file in `dir` (which
    /// must exist and be the caller's own). `None` when mpv cannot be started.
    pub fn new(dir: &Path, rate: u32) -> Option<PcmReader> {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out = dir.join(format!("piece-{}-{n}.pcm", std::process::id()));
        let out_text = out.to_str()?.to_owned();
        let mpv = Mpv::with_initializer(|init| {
            for (name, value) in [
                ("vo", "null"),
                ("vid", "no"),
                ("sid", "no"),
                ("ao", "pcm"),
                ("ao-pcm-file", out_text.as_str()),
                ("ao-pcm-waveheader", "no"),
                ("audio-format", "s16"),
                ("audio-channels", "mono"),
                ("audio-samplerate", &rate.to_string()),
                ("gapless-audio", "no"),
                ("idle", "yes"),
                ("config", "no"),
                ("terminal", "no"),
            ] {
                init.set_option(name, value.to_owned())?;
            }
            // Speed and isolation; some depend on how libmpv was built, so failures are ignored.
            for (name, value) in [
                ("audio-display", "no"),
                ("sub-auto", "no"),
                ("audio-file-auto", "no"),
                ("cover-art-auto", "no"),
                // Not with `demuxer-readahead-secs=0` too: with both, an MP4 file was seen to
                // decode nothing.
                ("cache", "no"),
                ("ytdl", "no"),
                ("load-scripts", "no"),
                ("osc", "no"),
                ("resume-playback", "no"),
                ("save-position-on-quit", "no"),
                ("replaygain", "no"),
                ("volume", "100"),
                ("input-default-bindings", "no"),
                ("msg-level", "all=no"),
            ] {
                let _ = init.set_option(name, value.to_owned());
            }
            Ok(())
        })
        .map_err(|e| debug!("pcm: cannot create mpv: {e}"))
        .ok()?;
        Some(PcmReader { mpv, out, rate })
    }

    /// The samples (-1..=1) of `seconds` of `path` from `start`. `None` when the file cannot be
    /// read there (it does not open, the piece is past its end, or it takes too long).
    pub fn read(&mut self, path: &Path, start: f64, seconds: f64) -> Option<Vec<f32>> {
        let path = path.to_str()?;
        let _ = std::fs::remove_file(&self.out);
        self.mpv.set_property("start", format!("{start:.3}")).ok()?;
        self.mpv
            .set_property("length", format!("{seconds:.3}"))
            .ok()?;
        self.mpv
            .command("loadfile", &[path, "replace"])
            .map_err(|e| debug!("pcm: loadfile: {e}"))
            .ok()?;
        let began = Instant::now();
        let ended = loop {
            if began.elapsed() > PIECE_TIMEOUT {
                let _ = self.mpv.command("stop", &[]);
                break false;
            }
            match self.mpv.wait_event(0.1) {
                Some(Ok(Event::EndFile(reason))) => {
                    break matches!(reason, crate::mpv::EndFileReason::Eof);
                }
                Some(Ok(Event::Shutdown)) | Some(Err(_)) => break false,
                _ => {}
            }
        };
        let bytes = std::fs::read(&self.out).ok();
        let _ = std::fs::remove_file(&self.out);
        let bytes = bytes.filter(|_| ended)?;
        let (pairs, _) = bytes.as_chunks::<2>();
        let samples: Vec<f32> = pairs
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect();
        // A piece far shorter than asked for began past the end, or the file broke off.
        (samples.len() as f64 >= seconds * f64::from(self.rate) * 0.5).then_some(samples)
    }
}

/// How old a piece of another process must be before [`sweep`] takes it: a reader's piece lives
/// a few seconds ([`PIECE_TIMEOUT`] at most), so one this old is no live reader's.
const LEFTOVER_AGE: Duration = Duration::from_secs(60);

/// The name of the pieces' files: `piece-<pid>-<n>.pcm`.
fn piece_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("piece-")?.strip_suffix(".pcm")?;
    let (pid, n) = rest.split_once('-')?;
    n.parse::<u64>().ok()?;
    pid.parse().ok()
}

/// Deletes the pieces in `dir` that readers of other processes left there (a crash leaves its
/// last piece behind), once they are a minute old. Returns how many went. Files of other names
/// are left alone.
pub fn sweep(dir: &Path) -> usize {
    sweep_at(dir, std::process::id(), std::time::SystemTime::now())
}

fn sweep_at(dir: &Path, own: u32, now: std::time::SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut gone = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(piece_pid) else {
            continue;
        };
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= LEFTOVER_AGE);
        if pid != own && old && std::fs::remove_file(entry.path()).is_ok() {
            gone += 1;
        }
    }
    gone
}

impl Drop for PcmReader {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV file of `rate` Hz mono: `parts` of (seconds, frequency) one after the other.
    fn wav(path: &Path, rate: u32, parts: &[(f64, f64)]) {
        let mut samples: Vec<i16> = Vec::new();
        for &(secs, freq) in parts {
            let start = samples.len();
            for i in 0..(secs * f64::from(rate)) as usize {
                let t = (start + i) as f64 / f64::from(rate);
                samples.push((0.5 * (std::f64::consts::TAU * freq * t).sin() * 32767.0) as i16);
            }
        }
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    /// How many times the samples cross zero upwards per second: the frequency of a pure tone.
    fn frequency(samples: &[f32], rate: u32) -> f64 {
        let ups = samples
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count();
        ups as f64 * f64::from(rate) / samples.len() as f64
    }

    #[test]
    fn pieces_other_processes_left_are_swept_once_old() {
        let tmp = tempfile::tempdir().unwrap();
        let own = std::process::id();
        let other = own.wrapping_add(1);
        let now = std::time::SystemTime::now();
        let touch = |name: &str, age: u64| {
            let p = tmp.path().join(name);
            std::fs::write(&p, b"x").unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(now - Duration::from_secs(age)).unwrap();
        };
        touch(&format!("piece-{other}-0.pcm"), 3600);
        touch(&format!("piece-{other}-1.pcm"), 5);
        touch(&format!("piece-{own}-0.pcm"), 3600);
        touch("notes.pcm", 3600);
        touch(&format!("piece-{other}-x.pcm"), 3600);
        assert_eq!(sweep_at(tmp.path(), own, now), 1);
        let mut left: Vec<String> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        let mut want = vec![
            format!("piece-{other}-1.pcm"),
            format!("piece-{own}-0.pcm"),
            "notes.pcm".to_owned(),
            format!("piece-{other}-x.pcm"),
        ];
        want.sort();
        assert_eq!(left, want);
        // A folder that is not there.
        assert_eq!(sweep(&tmp.path().join("none")), 0);
    }

    #[test]
    fn a_piece_is_the_part_of_the_file_asked_for_at_the_rate_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("three parts.wav");
        // 4 s of 300 Hz, 4 s of 1 kHz, 4 s of 500 Hz, at 44.1 kHz.
        wav(&file, 44_100, &[(4.0, 300.0), (4.0, 1000.0), (4.0, 500.0)]);
        let Some(mut reader) = PcmReader::new(tmp.path(), 8000) else {
            eprintln!("skipping: libmpv could not be started");
            return;
        };
        let middle = reader.read(&file, 5.0, 2.0).expect("the middle part");
        assert!(
            (middle.len() as i64 - 16_000).abs() < 400,
            "{}",
            middle.len()
        );
        assert!((frequency(&middle, 8000) - 1000.0).abs() < 20.0);
        // The same reader goes on to another piece, and the file of the last one is gone.
        let last = reader.read(&file, 8.5, 2.0).expect("the last part");
        assert!((frequency(&last, 8000) - 500.0).abs() < 20.0);
        let first = reader.read(&file, 0.5, 2.0).expect("the first part");
        assert!((frequency(&first, 8000) - 300.0).abs() < 20.0);
        // Past the end, or a file that is not audio: nothing.
        assert!(reader.read(&file, 30.0, 2.0).is_none());
        let junk = tmp.path().join("junk.mp3");
        std::fs::write(&junk, b"not audio at all").unwrap();
        assert!(reader.read(&junk, 0.0, 2.0).is_none());
        // It still works after a failure.
        assert!(reader.read(&file, 5.0, 1.0).is_some());
        drop(reader);
        let left: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "pcm"))
            .collect();
        assert!(left.is_empty());
    }
}
