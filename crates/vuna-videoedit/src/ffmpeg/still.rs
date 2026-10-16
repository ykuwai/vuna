//! One decoded frame of the source, upright as it is shown, for the masks' colour picker. It
//! comes from the file itself, not from the player, whose picture already has the masks on it.
//! Small frames of a video placed over the picture, for its bar on the strip, and what is known
//! about such a video's file.

use super::Ffmpeg;
use super::run::{command, run_capture, run_stream};
use crate::backend::{CancelFlag, ExportError};
use crate::index::{MediaIndex, StreamKind};
use crate::overlay::OverlayMedia;
use std::ffi::OsString;
use std::path::Path;

/// A frame as packed 8 bit RGB.
#[derive(Clone, Debug, PartialEq)]
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

impl RgbFrame {
    /// The colour around the point `(x, y)` (0..1 across the picture): the average of the
    /// pixels within `radius` of it, so a single noisy pixel does not decide.
    pub fn sample(&self, x: f64, y: f64, radius: u32) -> Option<[u8; 3]> {
        if self.width == 0 || self.height == 0 || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let cx = (x.clamp(0.0, 1.0) * f64::from(self.width)).floor() as i64;
        let cy = (y.clamp(0.0, 1.0) * f64::from(self.height)).floor() as i64;
        let (w, h) = (i64::from(self.width), i64::from(self.height));
        let r = i64::from(radius);
        let mut sum = [0u64; 3];
        let mut n = 0u64;
        for py in (cy - r).max(0)..=(cy + r).min(h - 1) {
            for px in (cx - r).max(0)..=(cx + r).min(w - 1) {
                let i = ((py * w + px) * 3) as usize;
                let Some(p) = self.rgb.get(i..i + 3) else {
                    continue;
                };
                for c in 0..3 {
                    sum[c] += u64::from(p[c]);
                }
                n += 1;
            }
        }
        (n > 0).then(|| sum.map(|s| ((s + n / 2) / n) as u8))
    }
}

/// The facts of a video placed over the picture, from its index (no packets needed).
pub(crate) fn media_of(index: &MediaIndex) -> Option<OverlayMedia> {
    let v = index.main_video()?;
    let s = &index.streams[v];
    let start = index.start_secs;
    let audio = index
        .streams
        .iter()
        .find(|a| a.kind == Some(StreamKind::Audio) && !a.attached_pic);
    let audio_offset = audio
        .and_then(|a| Some(a.time_base?.secs(a.start_pts?) - start))
        .filter(|o| o.is_finite() && o.abs() < 10.0)
        .unwrap_or(0.0);
    Some(OverlayMedia {
        width: s.width.filter(|w| *w > 0)?,
        height: s.height.filter(|h| *h > 0)?,
        rotation: s.rotation.unwrap_or(0.0),
        duration: index.duration_secs.max(0.0),
        start,
        has_audio: audio.is_some(),
        audio_offset,
    })
}

/// Reads a binary PPM (`P6`, 8 bit).
fn parse_ppm(bytes: &[u8]) -> Option<RgbFrame> {
    let mut fields: Vec<u32> = Vec::new();
    let mut i = 2;
    if bytes.get(..2)? != b"P6" {
        return None;
    }
    while fields.len() < 3 {
        // Whitespace and comments between the header's numbers.
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'#') {
            if bytes[i] == b'#' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        fields.push(std::str::from_utf8(&bytes[start..i]).ok()?.parse().ok()?);
    }
    let (width, height, max) = (fields[0], fields[1], fields[2]);
    if max != 255 {
        return None;
    }
    let data = bytes.get(i + 1..)?;
    let len = (width as usize) * (height as usize) * 3;
    (data.len() >= len).then(|| RgbFrame {
        width,
        height,
        rgb: data[..len].to_vec(),
    })
}

impl Ffmpeg {
    /// The frame of `path` shown at `secs` media seconds, turned upright.
    pub fn frame_at(
        &self,
        path: &Path,
        secs: f64,
        cancel: &CancelFlag,
    ) -> Result<RgbFrame, ExportError> {
        self.frame_scaled(path, secs, None, cancel)
    }

    /// [`Ffmpeg::frame_at`] at most `width` pixels wide (its proportions kept).
    pub fn small_frame_at(
        &self,
        path: &Path,
        secs: f64,
        width: u32,
        cancel: &CancelFlag,
    ) -> Result<RgbFrame, ExportError> {
        self.frame_scaled(path, secs, Some(width.max(2)), cancel)
    }

    /// What a video placed over the picture is: its picture's size and turn, its length and
    /// start, its sound. An error when it has no picture.
    pub fn overlay_media(
        &self,
        path: &Path,
        cancel: &CancelFlag,
    ) -> Result<OverlayMedia, ExportError> {
        let args: Vec<OsString> = [
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ]
        .iter()
        .map(OsString::from)
        .chain([path.into()])
        .collect();
        let json = run_capture(&self.ffprobe, &args, cancel).map_err(|e| match e {
            ExportError::Cancelled => e,
            ExportError::Ffmpeg { log, .. } => ExportError::Probe(log),
            other => ExportError::Probe(other.to_string()),
        })?;
        let index =
            MediaIndex::from_ffprobe(&json, "").map_err(|e| ExportError::Probe(e.to_string()))?;
        media_of(&index).ok_or_else(|| ExportError::Probe("the file has no picture".into()))
    }

    fn frame_scaled(
        &self,
        path: &Path,
        secs: f64,
        width: Option<u32>,
        cancel: &CancelFlag,
    ) -> Result<RgbFrame, ExportError> {
        let mut cmd = command(&self.ffmpeg);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-ss"])
            .arg(format!("{:.6}", secs.max(0.0)))
            .arg("-i")
            .arg(path)
            .args(["-map", "0:v:0", "-an", "-sn", "-dn"]);
        if let Some(w) = width {
            cmd.arg("-vf")
                .arg(format!("scale='min({w},iw)':-2:flags=bilinear"));
        }
        cmd.args([
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "ppm",
            "-pix_fmt",
            "rgb24",
            "-",
        ]);
        let mut bytes: Vec<u8> = Vec::new();
        run_stream(&mut cmd, cancel, &mut |b| bytes.extend_from_slice(b))?;
        parse_ppm(&bytes).ok_or_else(|| ExportError::Probe("no frame was decoded".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_ppm_and_samples_it() {
        let mut ppm = b"P6\n# made here\n3 2\n255\n".to_vec();
        for p in 0..6u8 {
            ppm.extend_from_slice(&[p * 10, 100, 200]);
        }
        let f = parse_ppm(&ppm).unwrap();
        assert_eq!((f.width, f.height), (3, 2));
        assert_eq!(f.sample(0.0, 0.0, 0), Some([0, 100, 200]));
        assert_eq!(f.sample(0.99, 0.99, 0), Some([50, 100, 200]));
        // The average of the 2x2 around the top left corner: 0, 10, 30, 40.
        assert_eq!(f.sample(0.0, 0.0, 1), Some([20, 100, 200]));
        assert!(parse_ppm(b"P5\n1 1\n255\n\0").is_none());
        assert!(parse_ppm(b"P6\n2 2\n255\n\0\0\0").is_none());
    }
}
