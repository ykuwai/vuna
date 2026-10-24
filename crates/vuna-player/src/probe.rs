//! A quick look at a video file: picture size, codec and length, read from the container by a
//! throwaway mpv that plays nothing (no video output, no audio, no window).
//!
//! Blocking, and it opens the file, so call it on a worker thread and never for a file the user
//! did not already have in the library or a registered folder.

use libmpv2::Mpv;
use libmpv2::events::Event;
use std::path::Path;
use std::time::{Duration, Instant};
use tracing::debug;

/// How long a file may take to open before it is given up on.
const OPEN_TIMEOUT: Duration = Duration::from_secs(8);

/// What the container says about the first video stream. Anything can be unknown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoProbe {
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// mpv's codec name, e.g. `h264`, `hevc`, `av1`.
    pub codec: Option<String>,
    /// Seconds.
    pub duration: Option<f64>,
}

/// Opens `path` and reads its stream facts. `None` if mpv cannot be created or the file does not
/// open as media within a few seconds.
pub fn probe(path: &Path) -> Option<VideoProbe> {
    let path = path.to_str()?;
    let mpv = Mpv::with_initializer(|init| {
        for (name, value) in [
            ("vo", "null"),
            ("ao", "null"),
            ("pause", "yes"),
            ("aid", "no"),
            ("sid", "no"),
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
            ("hwdec", "no"),
            ("cache", "no"),
            ("demuxer-readahead-secs", "0"),
            ("demuxer-max-bytes", "128KiB"),
            ("ytdl", "no"),
            ("load-scripts", "no"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            // macOS: no media keys or Now Playing, which would ask for the Music library.
            ("input-media-keys", "no"),
            ("msg-level", "all=no"),
        ] {
            let _ = init.set_option(name, value.to_owned());
        }
        Ok(())
    })
    .map_err(|e| debug!("probe: cannot create mpv: {e}"))
    .ok()?;
    mpv.command("loadfile", &[path, "replace"])
        .map_err(|e| debug!("probe: loadfile: {e}"))
        .ok()?;
    let started = Instant::now();
    loop {
        if started.elapsed() > OPEN_TIMEOUT {
            return None;
        }
        match mpv.wait_event(0.1) {
            Some(Ok(Event::FileLoaded)) => break,
            Some(Ok(Event::EndFile(_) | Event::Shutdown)) | Some(Err(_)) => return None,
            _ => {}
        }
    }
    let positive = |v: i64| u32::try_from(v).ok().filter(|v| *v > 0);
    let text = |name: &str| {
        mpv.get_property::<String>(name)
            .ok()
            .filter(|s| !s.is_empty())
    };
    Some(VideoProbe {
        width: mpv
            .get_property::<i64>("current-tracks/video/demux-w")
            .ok()
            .and_then(positive),
        height: mpv
            .get_property::<i64>("current-tracks/video/demux-h")
            .ok()
            .and_then(positive),
        codec: text("current-tracks/video/codec"),
        duration: mpv
            .get_property::<f64>("duration")
            .ok()
            .filter(|d| d.is_finite() && *d > 0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// Makes a 2 s clip with ffmpeg (skipped where ffmpeg is not installed), then probes it.
    #[test]
    fn reads_size_codec_and_length_of_a_synthetic_clip() {
        let dir = std::env::temp_dir().join(format!("vuna-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");
        let made = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
            .args(["-i", "testsrc2=s=320x180:r=10:d=2"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .stdin(Stdio::null())
            .status();
        if made.is_ok_and(|s| s.success()) {
            let p = probe(&clip).expect("the clip opens");
            assert_eq!((p.width, p.height), (Some(320), Some(180)));
            assert_eq!(p.codec.as_deref(), Some("h264"));
            assert!(p.duration.is_some_and(|d| (1.5..2.5).contains(&d)));
        }
        // Not media at all: nothing to say.
        let text = dir.join("notes.txt");
        std::fs::write(&text, b"not a video").unwrap();
        assert_eq!(probe(&text), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
