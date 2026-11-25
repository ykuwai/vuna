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
    /// ffmpeg's version (`major`, `minor`), when its banner says it (a build from git does
    /// not).
    pub version: Option<(u32, u32)>,
    /// What rebuilding the sound needs: `amix` with `normalize` (FFmpeg 4.4) and `adelay` with
    /// `all` and sample delays (4.2). Without them the editor's sound cannot be mixed.
    pub mix_filters: bool,
    /// `scale` converts the transfer and primaries (`out_transfer`, `out_primaries`; the new
    /// swscale of FFmpeg 8): an HDR video made again for a join is brought down to SDR with it.
    pub scale_transfer: bool,
}

/// How a long filter graph is handed to ffmpeg from a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptStyle {
    /// `-/filter_complex <file>` (FFmpeg 7 and later; 9 has nothing else).
    Slash,
    /// `-filter_complex_script <file>`, `-filter_script:v <file>` (before FFmpeg 7).
    Script,
}

impl Caps {
    /// How this ffmpeg reads a filter graph from a file.
    pub fn script_style(&self) -> ScriptStyle {
        match self.version {
            Some((major, _)) if major < 7 => ScriptStyle::Script,
            _ => ScriptStyle::Slash,
        }
    }
}

/// `(major, minor)` from `ffmpeg -version`'s first line (`ffmpeg version 9.0.2 ...`, `ffmpeg
/// version n7.1 ...`); `None` for a build from git (`N-118000-g...`).
pub(super) fn parse_version(text: &str) -> Option<(u32, u32)> {
    let word = text
        .lines()
        .next()?
        .split_whitespace()
        .skip_while(|w| *w != "version")
        .nth(1)?;
    let word = word.strip_prefix('n').unwrap_or(word);
    let mut parts = word.split(|c: char| !c.is_ascii_digit());
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    Some((major, minor))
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
    // In the App Sandbox only the programs inside vuna.app may run (the system refuses any
    // other, and the App Store refuses an app that tries): its own ffmpeg, in Helpers.
    // (`APP_SANDBOX_CONTAINER_ID` is what the system sets there; see vuna_core::sandbox.)
    if std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some_and(|v| !v.is_empty()) {
        return locate_with(None, exe_dir.as_deref(), None, &[]);
    }
    locate_with(
        configured,
        exe_dir.as_deref(),
        std::env::var_os("PATH").as_deref(),
        &installed_dirs(),
    )
}

/// [`locate`] with the folder of the running executable and the value of `PATH` given, so tests
/// need not change the process environment.
pub(super) fn locate_with(
    configured: Option<&Path>,
    exe_dir: Option<&Path>,
    path_var: Option<&OsStr>,
    installed: &[PathBuf],
) -> Result<Ffmpeg, ExportError> {
    let mut candidates: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Some(conf) = configured {
        if conf.is_dir() {
            candidates.push((conf.join(FFMPEG), conf.join(FFPROBE)));
        } else if let Some(dir) = conf.parent() {
            candidates.push((conf.to_path_buf(), dir.join(FFPROBE)));
        }
    }
    // The one the user chose is taken as it is, whatever it can do.
    let chosen = candidates.len();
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

    // Where the usual installers put it, for an app opened from the Finder, the Start menu or a
    // launcher: they give it a short PATH that leaves those places out.
    for dir in installed {
        candidates.push((dir.join(FFMPEG), dir.join(FFPROBE)));
    }

    // vuna.app's own ffmpeg (Helpers) is an LGPL build without libx264: it makes pictures again
    // with Apple's encoder, which aims at a bit rate rather than a quality and cannot make 10 bit
    // HEVC. One with libx264 found anywhere else is taken before it; it is the one used only
    // when there is no such one.
    let mut first_problem: Option<ExportError> = None;
    let mut without_x264: Option<Ffmpeg> = None;
    for (i, (ffmpeg, ffprobe)) in candidates.into_iter().enumerate() {
        if !ffmpeg.is_file() || !ffprobe.is_file() {
            continue;
        }
        match check(&ffmpeg, &ffprobe) {
            Ok(caps) => {
                let found = Ffmpeg {
                    ffmpeg,
                    ffprobe,
                    caps,
                };
                if i < chosen || found.caps.libx264 {
                    return Ok(found);
                }
                without_x264.get_or_insert(found);
            }
            Err(missing) => {
                first_problem.get_or_insert(ExportError::ToolTooOld {
                    path: ffmpeg,
                    missing,
                });
            }
        }
    }
    if let Some(found) = without_x264 {
        return Ok(found);
    }
    Err(first_problem.unwrap_or(ExportError::ToolMissing))
}

/// The folders ffmpeg is usually installed in, whatever `PATH` says.
///
/// An app opened from the Finder on a Mac gets `/usr/bin:/bin:/usr/sbin:/sbin` as its `PATH`,
/// which has neither Homebrew's folder nor MacPorts'; one started from a launcher on Linux or from
/// the Start menu on Windows may miss the folders a package manager added later.
pub(super) fn installed_dirs() -> Vec<PathBuf> {
    let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
    installed_dirs_in(
        env("HOME").or_else(|| env("USERPROFILE")),
        env("LOCALAPPDATA"),
        env("ProgramData"),
        env("ProgramFiles"),
    )
}

/// [`installed_dirs`] with the home folder and the Windows folders given.
pub(super) fn installed_dirs_in(
    home: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    program_data: Option<PathBuf>,
    program_files: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        // Homebrew on Apple silicon and on Intel, MacPorts, and what Nix and Conda users have.
        dirs.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
                .into_iter()
                .map(PathBuf::from),
        );
        if let Some(h) = &home {
            dirs.push(h.join(".nix-profile/bin"));
            dirs.push(h.join("miniconda3/bin"));
            dirs.push(h.join("anaconda3/bin"));
        }
    } else if cfg!(windows) {
        // winget (its links folder), Chocolatey, Scoop, and the folders people unpack a build in.
        if let Some(l) = &local_app_data {
            dirs.push(l.join("Microsoft/WinGet/Links"));
        }
        if let Some(d) = &program_data {
            dirs.push(d.join("chocolatey/bin"));
        }
        if let Some(h) = &home {
            dirs.push(h.join("scoop/shims"));
        }
        if let Some(f) = &program_files {
            dirs.push(f.join("ffmpeg/bin"));
        }
        dirs.push(PathBuf::from("C:/ffmpeg/bin"));
    } else {
        dirs.extend(
            [
                "/usr/bin",
                "/usr/local/bin",
                "/snap/bin",
                "/home/linuxbrew/.linuxbrew/bin",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
        if let Some(h) = &home {
            dirs.push(h.join(".nix-profile/bin"));
            dirs.push(h.join(".linuxbrew/bin"));
        }
    }
    dirs
}

/// Runs the capability checks. `Err` names what is missing.
fn check(ffmpeg: &Path, ffprobe: &Path) -> Result<Caps, String> {
    let noise = run_quick(ffmpeg, &["-hide_banner", "-h", "bsf=noise"])
        .ok_or_else(|| "a working ffmpeg".to_string())?;
    if !lists_option(&noise, "-drop") {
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
    let mut caps = parse_caps(&encoders);
    caps.version = run_quick(ffmpeg, &["-version"]).and_then(|t| parse_version(&t));
    let amix = run_quick(ffmpeg, &["-hide_banner", "-h", "filter=amix"]).unwrap_or_default();
    let adelay = run_quick(ffmpeg, &["-hide_banner", "-h", "filter=adelay"]).unwrap_or_default();
    caps.mix_filters = lists_option(&amix, "normalize") && lists_option(&adelay, "all");
    let scale = run_quick(ffmpeg, &["-hide_banner", "-h", "filter=scale"]).unwrap_or_default();
    caps.scale_transfer =
        lists_option(&scale, "out_transfer") && lists_option(&scale, "out_primaries");
    Ok(caps)
}

/// Whether help text (`-h bsf=...`, `-h filter=...`) has a line starting with the word `word`
/// (an option: `-drop` of a bitstream filter, `normalize` of a filter; `-drop` is not
/// `-dropamount`).
fn lists_option(help: &str, word: &str) -> bool {
    help.lines()
        .any(|line| line.split_whitespace().next() == Some(word))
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
        version: None,
        mix_filters: false,
        scale_transfer: false,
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
    fn versions_are_read_from_the_banner() {
        assert_eq!(
            parse_version("ffmpeg version 9.0.2 Copyright (c) 2000-2026"),
            Some((9, 0))
        );
        assert_eq!(parse_version("ffmpeg version n7.1 Copyright"), Some((7, 1)));
        assert_eq!(
            parse_version("ffmpeg version 6.1.1-3ubuntu5 Copyright"),
            Some((6, 1))
        );
        assert_eq!(
            parse_version("ffmpeg version N-118000-gabc Copyright"),
            None
        );
        assert_eq!(parse_version(""), None);
        let old = Caps {
            version: Some((6, 1)),
            ..Caps::default()
        };
        assert_eq!(old.script_style(), ScriptStyle::Script);
        assert_eq!(Caps::default().script_style(), ScriptStyle::Slash);
        assert!(lists_option(
            "amix AVOptions:\n   normalize   <boolean>",
            "normalize"
        ));
        assert!(!lists_option(
            "amix AVOptions:\n   weights   <string>",
            "normalize"
        ));
    }

    #[test]
    fn drop_option_is_a_whole_word() {
        let new = "noise AVOptions:\n  -amount <string>\n  -drop   <string>\n  -dropamount <int>\n";
        let old = "noise AVOptions:\n  -amount <string>\n  -dropamount <int>\n";
        assert!(lists_option(new, "-drop"));
        assert!(!lists_option(old, "-drop"));
    }

    /// A folder with a stand-in ffmpeg and ffprobe that answer the checks, with libx264 or not.
    #[cfg(unix)]
    fn fake_tools(dir: &Path, x264: bool) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let encoders = if x264 {
            " V....D libx264  H.264\n A....D aac  AAC"
        } else {
            " V....D h264_videotoolbox  H.264\n A....D aac  AAC"
        };
        let ffmpeg = format!(
            "#!/bin/sh\ncase \"$*\" in\n\
             *bsf=noise*) printf '  -drop <string>\\n' ;;\n\
             *bsf=setts*) printf 'setts\\n' ;;\n\
             *-encoders*) printf '{encoders}\\n' ;;\n\
             *filter=amix*) printf '   normalize <boolean>\\n' ;;\n\
             *filter=adelay*) printf '   all <boolean>\\n' ;;\n\
             *) printf 'ffmpeg version 9.0.2\\n' ;;\n\
             esac\n"
        );
        for (name, body) in [
            (FFMPEG, ffmpeg.as_str()),
            (FFPROBE, "#!/bin/sh\necho ffprobe\n"),
        ] {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_ffmpeg_with_libx264_is_taken_before_the_apps_own() {
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("own");
        let installed = tmp.path().join("installed");
        fake_tools(&own, false);
        fake_tools(&installed, true);
        // The app's own comes first in the order looked in, but has no libx264.
        let found = locate_with(None, Some(&own), Some(installed.as_os_str()), &[]).unwrap();
        assert_eq!(found.ffmpeg, installed.join(FFMPEG));
        assert!(found.caps.libx264);
        // Without another, the app's own is used.
        let found = locate_with(None, Some(&own), None, &[]).unwrap();
        assert_eq!(found.ffmpeg, own.join(FFMPEG));
        assert!(found.caps.h264_videotoolbox && !found.caps.libx264);
        // The one the user chose in the settings is used as it is.
        let found = locate_with(Some(&own), None, Some(installed.as_os_str()), &[]).unwrap();
        assert_eq!(found.ffmpeg, own.join(FFMPEG));
    }

    #[test]
    fn nothing_found_is_tool_missing() {
        let dir = std::env::temp_dir().join("vuna-no-such-folder-for-ffmpeg");
        let err = locate_with(Some(&dir), None, Some(OsStr::new("")), &[]).unwrap_err();
        assert!(matches!(err, ExportError::ToolMissing));
        let err = locate_with(None, None, None, &[]).unwrap_err();
        assert!(matches!(err, ExportError::ToolMissing));
    }
}

#[cfg(test)]
mod installed_tests {
    use super::*;

    #[test]
    fn the_usual_places_are_looked_in_per_system() {
        let d = installed_dirs_in(
            Some("/home/u".into()),
            Some("/l".into()),
            Some("/pd".into()),
            Some("/pf".into()),
        );
        assert!(!d.is_empty());
        if cfg!(target_os = "macos") {
            assert!(d.iter().any(|p| p == Path::new("/opt/homebrew/bin")));
            assert!(d.iter().any(|p| p == Path::new("/usr/local/bin")));
        } else if cfg!(windows) {
            assert!(d.iter().any(|p| p.ends_with("WinGet/Links")));
            assert!(d.iter().any(|p| p.ends_with("chocolatey/bin")));
        } else {
            assert!(d.iter().any(|p| p == Path::new("/usr/bin")));
        }
        // Nothing to join to: still the fixed ones.
        assert!(!installed_dirs_in(None, None, None, None).is_empty());
    }
}
