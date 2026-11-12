//! The sound of a video as the recognizers want it: 16 kHz, mono, 32-bit float, decoded by ffmpeg
//! as it is needed (a whole film is never held in memory), and cut into stretches of a few
//! minutes at a quiet moment.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use vuna_videoedit::backend::{CancelFlag, ExportError};
use vuna_videoedit::ffmpeg::{command, run_capture, run_stream};

/// Samples per second.
pub const RATE: usize = 16_000;

/// What ffprobe says about the sound of a video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    /// Seconds, when the file says.
    pub duration: Option<f64>,
    /// The number of audio tracks.
    pub audio_tracks: usize,
}

/// Asks ffprobe for the length and the audio tracks of `video`.
pub fn probe(ffprobe: &Path, video: &Path, cancel: &CancelFlag) -> Result<Probe, ExportError> {
    let args: Vec<OsString> = [
        "-v",
        "error",
        "-select_streams",
        "a",
        "-show_entries",
        "stream=index:format=duration",
        "-of",
        "default=noprint_wrappers=1",
    ]
    .iter()
    .map(OsString::from)
    .chain([video.as_os_str().to_owned()])
    .collect();
    let out = run_capture(ffprobe, &args, cancel)?;
    Ok(parse_probe(&out))
}

fn parse_probe(out: &str) -> Probe {
    let mut probe = Probe {
        duration: None,
        audio_tracks: 0,
    };
    for line in out.lines() {
        if let Some(d) = line.strip_prefix("duration=") {
            probe.duration = d
                .trim()
                .parse()
                .ok()
                .filter(|d: &f64| d.is_finite() && *d > 0.0);
        } else if line.starts_with("index=") {
            probe.audio_tracks += 1;
        }
    }
    probe
}

/// Decodes audio track `track` (0 is the first) of `video` and hands it to `sink` in blocks of
/// samples. `sink` may take its time (the recognizer runs in it): ffmpeg waits.
pub fn decode(
    ffmpeg: &Path,
    video: &Path,
    track: usize,
    cancel: &CancelFlag,
    sink: &mut dyn FnMut(&[f32]),
) -> Result<(), ExportError> {
    let mut cmd = command(ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(video)
        .args(["-map", &format!("0:a:{track}"), "-vn", "-sn", "-dn"])
        .args([
            "-ac",
            "1",
            "-ar",
            &RATE.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ]);
    // A float may be split between two blocks of the pipe.
    let mut carry: Vec<u8> = Vec::with_capacity(4);
    let mut samples: Vec<f32> = Vec::new();
    run_stream(&mut cmd, cancel, &mut |bytes| {
        samples.clear();
        let mut rest = bytes;
        if !carry.is_empty() {
            let need = 4 - carry.len();
            if rest.len() < need {
                carry.extend_from_slice(rest);
                return;
            }
            carry.extend_from_slice(&rest[..need]);
            samples.push(f32::from_le_bytes([carry[0], carry[1], carry[2], carry[3]]));
            carry.clear();
            rest = &rest[need..];
        }
        let whole = rest.len() / 4 * 4;
        samples.extend(
            rest[..whole]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b)),
        );
        carry.extend_from_slice(&rest[whole..]);
        sink(&samples);
    })
}

/// Collects samples and gives them out in stretches of about `target` samples, each ending at the
/// quietest moment of its last `window` samples, so a word is seldom cut in two.
pub struct Chunker {
    buf: Vec<f32>,
    target: usize,
    window: usize,
    /// Samples given out before the buffer's first.
    taken: usize,
}

impl Chunker {
    pub fn new(target_secs: f64, window_secs: f64) -> Chunker {
        Chunker {
            buf: Vec::new(),
            target: (target_secs * RATE as f64) as usize,
            window: (window_secs * RATE as f64) as usize,
            taken: 0,
        }
    }

    /// Adds samples; returns a stretch when one is full, with its start in seconds.
    pub fn push(&mut self, samples: &[f32]) -> Option<(f64, Vec<f32>)> {
        self.buf.extend_from_slice(samples);
        if self.buf.len() < self.target + self.window / 2 {
            return None;
        }
        let from = self.target.saturating_sub(self.window / 2);
        let to = (self.target + self.window / 2).min(self.buf.len());
        let cut = quietest(&self.buf, from, to);
        Some(self.take(cut))
    }

    /// The rest, at the end of the sound.
    pub fn finish(&mut self) -> Option<(f64, Vec<f32>)> {
        if self.buf.is_empty() {
            return None;
        }
        let n = self.buf.len();
        Some(self.take(n))
    }

    fn take(&mut self, n: usize) -> (f64, Vec<f32>) {
        let start = self.taken as f64 / RATE as f64;
        let rest = self.buf.split_off(n);
        let chunk = std::mem::replace(&mut self.buf, rest);
        self.taken += n;
        (start, chunk)
    }
}

/// The sample index in `from..to` that starts the quietest tenth of a second.
fn quietest(buf: &[f32], from: usize, to: usize) -> usize {
    let step = RATE / 10;
    let mut best = (f32::INFINITY, to);
    let mut at = from;
    while at + step <= to {
        let energy: f32 = buf[at..at + step].iter().map(|s| s * s).sum();
        if energy < best.0 {
            best = (energy, at + step / 2);
        }
        at += step / 2;
    }
    best.1.min(buf.len())
}

/// Where something is heard in `pcm`, as sample ranges: stretches louder than the quiet of the
/// recording (its tenth percentile) by 12 dB, with the line kept between -50 and -35 dBFS,, joined across pauses of
/// up to 1.5 s and padded by 0.3 s. Speech with music under it stays one stretch.
pub fn speech_regions(pcm: &[f32]) -> Vec<(usize, usize)> {
    const FRAME: usize = RATE * 30 / 1000;
    let join = RATE * 3 / 2 / FRAME;
    let pad = RATE * 3 / 10;
    let levels: Vec<f32> = pcm
        .chunks(FRAME)
        .map(|f| {
            let power = f.iter().map(|s| s * s).sum::<f32>() / f.len().max(1) as f32;
            10.0 * power.max(1e-12).log10()
        })
        .collect();
    if levels.is_empty() {
        return Vec::new();
    }
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[sorted.len() / 10];
    // A loud floor (music under all of it) does not hide the speech: at most -35 dBFS.
    let threshold = (floor + 12.0).clamp(-50.0, -35.0);
    let mut frames: Vec<(usize, usize)> = Vec::new();
    for (i, &level) in levels.iter().enumerate() {
        if level <= threshold {
            continue;
        }
        match frames.last_mut() {
            Some(last) if i - last.1 <= join => last.1 = i + 1,
            _ => frames.push((i, i + 1)),
        }
    }
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (a, b) in frames {
        // A click or a breath is not speech.
        if (b - a) * FRAME < RATE / 4 {
            continue;
        }
        let from = (a * FRAME).saturating_sub(pad);
        let to = (b * FRAME + pad).min(pcm.len());
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = to,
            _ => out.push((from, to)),
        }
    }
    out
}

/// Writes `samples` as a 16-bit PCM WAV at [`RATE`] (what Apple's helper reads).
pub fn write_wav(path: &Path, samples: &[f32]) -> io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = io::BufWriter::new(std::fs::File::create(path)?);
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_len).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?; // PCM
    out.write_all(&1u16.to_le_bytes())?; // mono
    out.write_all(&(RATE as u32).to_le_bytes())?;
    out.write_all(&(RATE as u32 * 2).to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        out.write_all(&v.to_le_bytes())?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_output_is_read() {
        let p = parse_probe("index=1\nindex=2\nduration=12.500000\n");
        assert_eq!(p.audio_tracks, 2);
        assert_eq!(p.duration, Some(12.5));
        let none = parse_probe("duration=N/A\n");
        assert_eq!(none.audio_tracks, 0);
        assert_eq!(none.duration, None);
    }

    #[test]
    fn stretches_end_at_a_quiet_moment_and_cover_everything() {
        // 25 s of tone with silence from 9.5 s to 10.5 s; stretches of about 10 s.
        let mut sound: Vec<f32> = (0..25 * RATE)
            .map(|i| (i as f32 * 0.05).sin() * 0.5)
            .collect();
        for s in &mut sound[(9.5 * RATE as f64) as usize..(10.5 * RATE as f64) as usize] {
            *s = 0.0;
        }
        let mut c = Chunker::new(10.0, 4.0);
        let mut got = Vec::new();
        for block in sound.chunks(4000) {
            if let Some(ch) = c.push(block) {
                got.push(ch);
            }
        }
        got.extend(c.finish());
        let first_len = got[0].1.len() as f64 / RATE as f64;
        assert!((9.5..10.5).contains(&first_len), "{first_len}");
        assert_eq!(got[0].0, 0.0);
        assert!((got[1].0 - first_len).abs() < 1e-9);
        let total: usize = got.iter().map(|(_, s)| s.len()).sum();
        assert_eq!(total, sound.len());
    }

    #[test]
    fn silence_is_left_out() {
        let tone = |secs: f64| -> Vec<f32> {
            (0..(secs * RATE as f64) as usize)
                .map(|i| (i as f32 * 0.07).sin() * 0.3)
                .collect()
        };
        let hush = |secs: f64| vec![0.0005f32; (secs * RATE as f64) as usize];
        let mut pcm = hush(10.0);
        pcm.extend(tone(3.0));
        pcm.extend(hush(1.0));
        pcm.extend(tone(2.0));
        pcm.extend(hush(10.0));
        pcm.extend(tone(0.05));
        pcm.extend(hush(5.0));
        let r = speech_regions(&pcm);
        assert_eq!(r.len(), 1, "{r:?}");
        let (a, b) = (r[0].0 as f64 / RATE as f64, r[0].1 as f64 / RATE as f64);
        assert!((9.6..10.0).contains(&a), "{a}");
        assert!((16.0..16.4).contains(&b), "{b}");
        assert!(speech_regions(&hush(5.0)).is_empty());
        // Sound all through: one stretch of all of it.
        assert_eq!(speech_regions(&tone(4.0)), vec![(0, 4 * RATE)]);
    }

    #[test]
    fn a_wav_has_the_right_header() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        write_wav(&p, &[0.0, 0.5, -0.5, 1.0]).unwrap();
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(b.len(), 44 + 8);
        assert_eq!(u32::from_le_bytes([b[24], b[25], b[26], b[27]]), 16_000);
    }
}
