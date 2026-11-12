//! What the sound fixes need from ffmpeg itself: how long its noise filter delays what it
//! makes (so the sound can be put back where it was), and the reading of a layer's sound for
//! the places to fix ([`crate::scan`]).

use super::Ffmpeg;
use super::run::{command, run_stream};
use crate::backend::{CancelFlag, ExportError};
use crate::scan::{AudioScan, Scanner};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// The delay of `afftdn` per sample rate, measured once.
static LATENCY: OnceLock<Mutex<HashMap<u32, u32>>> = OnceLock::new();

/// The sample rate the sound is read at for a scan: high enough for flat-topped peaks to show.
pub const SCAN_RATE: u32 = 48_000;

impl Ffmpeg {
    /// How many samples (at `rate`) `afftdn` delays its output; 0 when it cannot be measured.
    /// It differs with the rate, so a tone burst is sent through it and the lag read off.
    pub fn denoise_latency(&self, rate: u32, cancel: &CancelFlag) -> u32 {
        let cache = LATENCY.get_or_init(Default::default);
        if let Some(&n) = cache
            .lock()
            .ok()
            .and_then(|c| c.get(&rate).copied())
            .as_ref()
        {
            return n;
        }
        // Only a measurement is kept: a cancelled or failed one is tried again next time.
        match self.measure_latency(rate, cancel) {
            Some(n) => {
                if let Ok(mut c) = cache.lock() {
                    c.insert(rate, n);
                }
                n
            }
            None => 0,
        }
    }

    fn measure_latency(&self, rate: u32, cancel: &CancelFlag) -> Option<u32> {
        // A burst of noise (it has one place where it fits itself, unlike a tone) from 0.5 to
        // 0.7 s over a little noise, made once and sent two ways: as it is and through the
        // filter. They come out as the two channels of one stream and are held against each
        // other.
        let graph = "aevalsrc='0.3*(random(0)-0.5)*between(t,0.5,0.7)+0.004*(random(1)-0.5)':s=RATE:d=1.2:c=mono,asplit[a][b];\
             [b]afftdn=nr=12:nf=-40:nt=w[p];[a][p]amerge=inputs=2"
            .replace("RATE", &rate.to_string());
        let mut cmd = command(&self.ffmpeg);
        cmd.args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(&graph)
        .args(["-f", "f32le", "-"]);
        // (The graph is a lavfi source with its own filters: `-i` takes the whole chain.)
        let mut bytes: Vec<u8> = Vec::new();
        run_stream(&mut cmd, cancel, &mut |b| bytes.extend_from_slice(b)).ok()?;
        let frames: Vec<[f32; 2]> = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                [
                    f32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                    f32::from_le_bytes([c[4], c[5], c[6], c[7]]),
                ]
            })
            .collect();
        let r = f64::from(rate);
        // Correlated over the burst, lags up to 0.1 s.
        let from = (0.52 * r) as usize;
        let len = (0.14 * r) as usize;
        let max_lag = (0.1 * r) as usize;
        if frames.len() < from + len + max_lag {
            return None;
        }
        let mut best = (f64::MIN, 0usize);
        for lag in 0..max_lag {
            let mut s = 0.0;
            for i in (from..from + len).step_by(3) {
                s += f64::from(frames[i][0]) * f64::from(frames[i + lag][1]);
            }
            if s > best.0 {
                best = (s, lag);
            }
        }
        Some(best.1 as u32)
    }

    /// Reads the first audio stream of `path` (`map`, from `start_secs` of the stream's own
    /// time when it is the video's sound, as the waveform does) and reports where it clips, where
    /// plosives are and how loud its noise is. A read that fails part way reports what was read.
    pub fn scan_audio(
        &self,
        path: &Path,
        map: &str,
        start_secs: Option<f64>,
        cancel: &CancelFlag,
        on_secs: &mut dyn FnMut(f64),
    ) -> Result<Option<AudioScan>, ExportError> {
        let mut cmd = command(&self.ffmpeg);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
        if start_secs.is_some() {
            cmd.arg("-copyts");
        }
        cmd.arg("-i")
            .arg(path)
            .args(["-map", map, "-vn", "-sn", "-dn"]);
        // The first channel only, as it is: a mono sound must not be upmixed (ffmpeg would put it
        // 3 dB down and hide its clipping), and a stereo one is clipped on both sides alike.
        let pan = "pan=mono|c0=c0";
        let filter = match start_secs {
            Some(s) => format!("{},{pan}", crate::graph::audio_from(s)),
            None => pan.to_string(),
        };
        cmd.arg("-af")
            .arg(filter)
            .arg("-ar")
            .arg(SCAN_RATE.to_string())
            .args(["-f", "f32le", "-"]);
        let mut scanner = Scanner::new(SCAN_RATE);
        let mut got = false;
        let mut rest: Vec<u8> = Vec::new();
        let result = run_stream(&mut cmd, cancel, &mut |b| {
            got |= !b.is_empty();
            rest.extend_from_slice(b);
            let whole = rest.len() / 4 * 4;
            let frames: Vec<[f32; 2]> = rest[..whole]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| {
                    let v = f32::from_le_bytes(*c);
                    [v, v]
                })
                .collect();
            rest.drain(..whole);
            scanner.push(&frames);
            on_secs(scanner.seconds());
        });
        match result {
            Ok(()) => Ok(scanner.finish()),
            Err(ExportError::Ffmpeg { .. }) if !got => Ok(None),
            Err(ExportError::Ffmpeg { log, .. }) => {
                tracing::warn!("scan of {} cut short: {log}", path.display());
                Ok(scanner.finish())
            }
            Err(e) => Err(e),
        }
    }
}
