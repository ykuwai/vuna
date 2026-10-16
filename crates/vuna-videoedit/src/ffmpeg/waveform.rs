//! The waveform: the first audio stream decoded to mono 8 kHz PCM through a pipe and reduced
//! to peaks while it streams, so nothing large is kept or written.

use super::Ffmpeg;
use super::run::{command, run_stream};
use crate::backend::{CancelFlag, ExportError};
use crate::index::MediaIndex;
use crate::peaks::{PeakBuilder, Peaks, RATE, buckets_for};
use std::path::Path;

impl Ffmpeg {
    /// Peaks of the first audio stream of `path`, from its first sample (as a clip of the edit
    /// is mixed). `Ok(None)` when there is no audio stream (or nothing could be decoded from
    /// it); the caller shows no waveform then. A decode that fails part way keeps the peaks
    /// read so far. Stops with [`ExportError::Cancelled`] soon after `cancel` is set. For the
    /// video's own sound use [`Ffmpeg::waveform_of_video`].
    pub fn waveform(
        &self,
        path: &Path,
        duration_secs: f64,
        cancel: &CancelFlag,
    ) -> Result<Option<Peaks>, ExportError> {
        self.peaks(path, "0:a:0", None, duration_secs, cancel)
    }

    /// Peaks of the video's own sound as the edited mix has it: the stream the mix rebuilds
    /// (the first audio stream it keeps), on the video's timeline. A stream that starts after
    /// the picture (MPEG-TS, an MP4 with an edit list) starts that much into the waveform, as it
    /// is heard, instead of at its left edge.
    pub fn waveform_of_video(
        &self,
        path: &Path,
        index: &MediaIndex,
        cancel: &CancelFlag,
    ) -> Result<Option<Peaks>, ExportError> {
        let Some(pos) = crate::plan::audio_positions(index, &crate::plan::PlanOptions::default())
            .first()
            .copied()
        else {
            return Ok(None);
        };
        let map = format!("0:{}", index.streams[pos].index);
        self.peaks(
            path,
            &map,
            Some(index.start_secs),
            index.duration_secs,
            cancel,
        )
    }

    fn peaks(
        &self,
        path: &Path,
        map: &str,
        start_secs: Option<f64>,
        duration_secs: f64,
        cancel: &CancelFlag,
    ) -> Result<Option<Peaks>, ExportError> {
        let mut cmd = command(&self.ffmpeg);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
        if start_secs.is_some() {
            cmd.arg("-copyts");
        }
        cmd.arg("-i")
            .arg(path)
            .args(["-map", map, "-vn", "-sn", "-dn"]);
        if let Some(s) = start_secs {
            // The mix's own head: media time 0 is the video's start, silence before the sound.
            cmd.arg("-af").arg(format!(
                "asetpts=PTS-{s:.6}/TB,aresample=async=1:min_hard_comp=0.001:first_pts=0"
            ));
        }
        cmd.args(["-ac", "1", "-ar"])
            .arg(RATE.to_string())
            .args(["-f", "s16le", "-"]);
        let mut builder = PeakBuilder::new(duration_secs, RATE, buckets_for(duration_secs));
        let mut got = false;
        match run_stream(&mut cmd, cancel, &mut |b| {
            got |= !b.is_empty();
            builder.push_bytes(b)
        }) {
            Ok(()) => Ok(builder.finish()),
            // `-map` matches nothing (no audio): no waveform and no error. A decode that broke
            // off part way: what was read.
            Err(ExportError::Ffmpeg { log, .. }) => {
                if got {
                    tracing::warn!("waveform of {} cut short: {log}", path.display());
                    Ok(builder.finish())
                } else {
                    Ok(None)
                }
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn tools() -> Option<Ffmpeg> {
        let ok = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .ok()?
            .status
            .success();
        ok.then(|| Ffmpeg {
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            caps: Default::default(),
        })
    }

    fn make(dir: &Path, name: &str, args: &[&str]) -> std::path::PathBuf {
        let out = dir.join(name);
        let st = Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args(args)
            .arg(&out)
            .status()
            .unwrap();
        assert!(st.success());
        out
    }

    #[test]
    fn speech_then_silence_shows_as_loud_then_flat() {
        let Some(ff) = tools() else { return };
        let dir = tempfile::tempdir().unwrap();
        // 2 s of tone, then 2 s of silence.
        let f = make(
            dir.path(),
            "a.wav",
            &[
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=8000:cl=mono:d=2",
                "-filter_complex",
                "[0][1]concat=n=2:v=0:a=1",
            ],
        );
        let p = ff.waveform(&f, 4.0, &CancelFlag::new()).unwrap().unwrap();
        let n = p.levels.len();
        assert!((3900..=4100).contains(&n), "{n}");
        assert!(p.levels[..n / 2 - 100].iter().all(|&l| l > 100));
        assert!(p.levels[n / 2 + 100..].iter().all(|&l| l == 0));
    }

    #[test]
    fn no_audio_stream_is_no_waveform_and_no_error() {
        let Some(ff) = tools() else { return };
        let dir = tempfile::tempdir().unwrap();
        let f = make(
            dir.path(),
            "v.nut",
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=16x16:d=1",
                "-c:v",
                "rawvideo",
            ],
        );
        assert_eq!(ff.waveform(&f, 1.0, &CancelFlag::new()).unwrap(), None);
    }

    #[test]
    fn a_cancelled_read_stops() {
        let Some(ff) = tools() else { return };
        let dir = tempfile::tempdir().unwrap();
        let f = make(
            dir.path(),
            "a.wav",
            &["-f", "lavfi", "-i", "sine=duration=1"],
        );
        let cancel = CancelFlag::new();
        cancel.cancel();
        assert!(matches!(
            ff.waveform(&f, 1.0, &cancel),
            Err(ExportError::Cancelled)
        ));
    }
}
