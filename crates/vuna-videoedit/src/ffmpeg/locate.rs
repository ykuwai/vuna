//! Finding ffmpeg and ffprobe and checking what they can do.

use super::Ffmpeg;
use super::run::run_quick;
use crate::backend::ExportError;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// What the found ffmpeg can do beyond copying.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// `libx264` is listed in `-encoders`.
    pub libx264: bool,
    /// `libx265`.
    pub libx265: bool,
    /// The native `aac` encoder.
    pub aac: bool,
    /// `libopus`.
    pub libopus: bool,
    /// `libvpx-vp9`.
    pub libvpx_vp9: bool,
    /// Apple's `h264_videotoolbox` (macOS): used for exact exports when libx264 is missing.
    pub h264_videotoolbox: bool,
}

const FFMPEG: &str = if cfg!(windows) {
    "ffmpeg.exe"
} else {
    "ffmpeg"
};
const FFPROBE: &str = if cfg!(windows) {
    "ffprobe.exe"
} else {
    "ffprobe"
};

pub(super) fn locate(configured: Option<&Path>) -> Result<Ffmpeg, ExportError> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    locate_with(
        configured,
        exe_dir.as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

/// [`locate`] with the folder of the running executable and the value of `PATH` given, so tests
/// need not change the process environment.
pub(super) fn locate_with(
    configured: Option<&Path>,
    exe_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Result<Ffmpeg, ExportError> {
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(conf) = configured {
        if conf.is_dir() {
            candidates.push((conf.join(FFMPEG), conf.join(FFPROBE)));
        } else if let Some(dir) = conf.parent() {
            candidates.push((conf.to_path_buf(), dir.join(FFPROBE)));
        }
    }
    if let Some(dir) = exe_dir {
        candidates.push((dir.join(FFMPEG), dir.join(FFPROBE)));
        if cfg!(target_os = "macos") {
            let helpers = dir.join("..").join("Helpers");
            candidates.push((helpers.join(FFMPEG), helpers.join(FFPROBE)));
        }
    }
    if let Some(var) = path_var {
        for dir in std::env::split_paths(var) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            candidates.push((dir.join(FFMPEG), dir.join(FFPROBE)));
        }
    }

    let mut first_problem: Option<ExportError> = None;
    for (ffmpeg, ffprobe) in candidates {
        if !ffmpeg.is_file() || !ffprobe.is_file() {
            continue;
        }
        match check(&ffmpeg, &ffprobe) {
            Ok(caps) => {
                return Ok(Ffmpeg {
                    ffmpeg,
                    ffprobe,
                    caps,
                });
            }
            Err(missing) => {
                first_problem.get_or_insert(ExportError::ToolTooOld {
                    path: ffmpeg,
                    missing,
                });
            }
        }
    }
    Err(first_problem.unwrap_or(ExportError::ToolMissing))
}

/// Runs the capability checks. `Err` names what is missing.
fn check(ffmpeg: &Path, ffprobe: &Path) -> Result<Caps, String> {
    let noise = run_quick(ffmpeg, &["-hide_banner", "-h", "bsf=noise"])
        .ok_or_else(|| "a working ffmpeg".to_string())?;
    if !has_option(&noise, "drop") {
        return Err("the noise bitstream filter with a drop option (FFmpeg 5.1 or later)".into());
    }
    let setts = run_quick(ffmpeg, &["-hide_banner", "-h", "bsf=setts"])
        .ok_or_else(|| "a working ffmpeg".to_string())?;
    if setts.to_ascii_lowercase().contains("unknown") {
        return Err("the setts bitstream filter".into());
    }
    if run_quick(ffprobe, &["-hide_banner", "-version"]).is_none() {
        return Err("a working ffprobe".into());
    }
    let encoders = run_quick(ffmpeg, &["-hide_banner", "-encoders"]).unwrap_or_default();
    Ok(parse_caps(&encoders))
}

/// Whether help text lists the option `-name` (a whole word, not `-dropamount`).
fn has_option(help: &str, name: &str) -> bool {
    let flag = format!("-{name}");
    help.lines()
        .any(|line| line.split_whitespace().next() == Some(flag.as_str()))
}

/// Reads `ffmpeg -encoders`: lines like ` V....D libx264   libx264 H.264 ...`.
fn parse_caps(encoders: &str) -> Caps {
    let has = |name: &str| {
        encoders.lines().any(|line| {
            let mut words = line.split_whitespace();
            let flags = words.next().unwrap_or("");
            flags.len() == 6 && words.next() == Some(name)
        })
    };
    Caps {
        libx264: has("libx264"),
        libx265: has("libx265"),
        aac: has("aac"),
        libopus: has("libopus"),
        libvpx_vp9: has("libvpx-vp9"),
        h264_videotoolbox: has("h264_videotoolbox"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_encoder_lists() {
        let text = " Encoders:\n V..... = Video\n ------\n \
            V....D libx264              libx264 H.264\n \
            V....D libx264rgb           libx264 RGB\n \
            A....D aac                  AAC\n \
            A....D libopus              Opus\n";
        let caps = parse_caps(text);
        assert!(caps.libx264 && caps.aac && caps.libopus);
        assert!(!caps.libx265 && !caps.libvpx_vp9);
        assert_eq!(parse_caps(""), Caps::default());
    }

    #[test]
    fn drop_option_is_a_whole_word() {
        let new = "noise AVOptions:\n  -amount <string>\n  -drop   <string>\n  -dropamount <int>\n";
        let old = "noise AVOptions:\n  -amount <string>\n  -dropamount <int>\n";
        assert!(has_option(new, "drop"));
        assert!(!has_option(old, "drop"));
    }

    #[test]
    fn nothing_found_is_tool_missing() {
        let dir = std::env::temp_dir().join("vuna-no-such-folder-for-ffmpeg");
        let err = locate_with(Some(&dir), None, Some(OsStr::new(""))).unwrap_err();
        assert!(matches!(err, ExportError::ToolMissing));
        let err = locate_with(None, None, None).unwrap_err();
        assert!(matches!(err, ExportError::ToolMissing));
    }
}
