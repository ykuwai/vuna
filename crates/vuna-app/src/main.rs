// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ambient;
mod app;
mod appearance;
mod browse;
mod chapter_thumbs;
mod clipboard;
mod codes;
mod dialog;
mod dragout;
mod dupes;
mod feedback;
mod folder;
mod home;
mod instance;
mod keymap;
mod keys;
mod mcp_host;
mod png_cache;
mod pointer;
mod prefs;
mod preview;
mod refocus;
mod resize;
mod search;
mod shuffle;
mod spawn;
mod surface;
mod sync;
mod tab;
mod tabdrag;
mod tabdrive;
mod tabghost;
mod thumbs;
mod view;
mod volumes;
mod watch;
mod window;
mod windows;
#[cfg(x11_backend)]
mod x11_sync;
mod x11_util;
mod zoom;

use crate::sync::MutexExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use vuna_library::Library;

slint::include_modules!();

/// Every file extension vuna treats as a video: the single list behind folder listings, search,
/// the duplicate finder, drops and the open dialog's filter. Call sites that look at a file on
/// disk go through `app::is_video_file`, which also sniffs `mod` (see there).
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg",
    "vob", "ogv", "3gp", "divx", "rmvb",
    // Camcorders and broadcast: HDV (m2t), DV, JVC and Panasonic (mod, tod), MXF, 3GPP2, ASF
    // and Flash video.
    "m2t", "dv", "mod", "tod", "mxf", "3g2", "asf", "f4v",
];

/// `vuna mcp`: a standard stdio MCP server for AI assistants (Claude Code etc.). It relays to
/// the running vuna window, starting vuna if needed. Nothing may be printed to stdout here: it
/// carries the protocol.
fn run_mcp_bridge() -> Result<(), slint::PlatformError> {
    init_logging(true);
    let exe = std::env::current_exe().map_err(|e| slint::PlatformError::Other(e.to_string()))?;
    let launch: vuna_mcp::LaunchApp = Box::new(move || {
        let mut cmd = std::process::Command::new(&exe);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd.spawn().map(|_| ())
    });
    vuna_mcp::run_stdio_bridge(vuna_mcp::BridgeConfig {
        port: vuna_mcp::DEFAULT_PORT,
        token: mcp_host::load_or_create_token(),
        launch_app: Some(launch),
    })
    .map_err(|e| slint::PlatformError::Other(e.to_string()))
}

/// Logging to stdout, or to stderr for the bridge (stdout carries its protocol). The level
/// comes from `VUNA_LOG` (default: warnings).
fn init_logging(to_stderr: bool) {
    let mut filter =
        tracing_subscriber::EnvFilter::try_from_env("VUNA_LOG").unwrap_or_else(|_| "warn".into());
    // `VUNA_SCENE_TRACE` is useless unless its info lines get through.
    if std::env::var_os("VUNA_SCENE_TRACE").is_some_and(|v| v != "0")
        && let Ok(directive) = "vuna_player::scene=info".parse()
    {
        filter = filter.add_directive(directive);
    }
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if to_stderr {
        builder.with_writer(std::io::stderr).init();
    } else {
        builder.init();
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // Before anything else (logging to stdout, single-instance forwarding): `vuna mcp`.
    if std::env::args_os().nth(1).is_some_and(|a| a == "mcp") {
        return run_mcp_bridge();
    }
    app::limit_malloc_arenas();

    init_logging(false);

    // `vuna a.mp4 b.mkv`: the first file opens, the rest are queued. If vuna is already
    // running, it gets the files (in the window used last, or a new window with
    // `--new-window`) and this process exits.
    let (initial_paths, new_window) = parse_args(std::env::args_os().skip(1));
    let token = mcp_host::load_or_create_token();
    if instance::forward_to_running(&initial_paths, new_window, &token) {
        return Ok(());
    }

    // Pin the winit backend: the video underlay and window-event hooks rely on it.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .require_opengl()
        .with_winit_window_attributes_hook(|attributes| {
            // Linux docks match windows to vuna.desktop by WM_CLASS / app id.
            #[cfg(target_os = "linux")]
            let attributes = {
                use slint::winit_030::winit::platform::wayland::WindowAttributesExtWayland;
                use slint::winit_030::winit::platform::x11::WindowAttributesExtX11;
                let attributes = WindowAttributesExtX11::with_name(attributes, "vuna", "vuna");
                WindowAttributesExtWayland::with_name(attributes, "vuna", "vuna")
            };
            // The window that follows a dragged tab (D-090) is no ordinary window.
            if tabghost::creating() {
                return tabghost::attributes(attributes);
            }
            attributes
        })
        .select()?;

    // What every window shares (D-062): one library, one copy of the settings, one tab id
    // counter, one MCP server.
    let library = match Library::open_default() {
        Ok(lib) => Some(Arc::new(lib)),
        Err(e) => {
            tracing::warn!("library unavailable: {e}");
            None
        }
    };
    let shared = Rc::new(windows::Shared::new(prefs::Prefs::load(), library));
    windows::init(shared.clone());
    // Light or dark and the zoom, before the first window shows.
    appearance::init(shared.prefs.borrow().theme);
    zoom::init(shared.prefs.borrow().zoom);
    volumes::init();

    // MCP server: lets Claude Code and other assistants control playback.
    let mcp = {
        let host = mcp_host::AppHost::new(
            shared.mcp_queue.clone(),
            shared.status.clone(),
            shared.library.clone(),
            shared.mcp_enabled.clone(),
        );
        let config = vuna_mcp::ServerConfig {
            port: vuna_mcp::DEFAULT_PORT,
            token: token.clone(),
        };
        match vuna_mcp::spawn(Arc::new(host), config) {
            Ok(handle) => {
                tracing::info!("MCP server on 127.0.0.1:{}", handle.port());
                Some(handle)
            }
            Err(e) => {
                tracing::warn!("MCP server not started: {e}");
                *shared.mcp_problem.borrow_mut() = Some(match e {
                    vuna_mcp::Error::PortInUse(port) => windows::McpProblem::PortInUse(port),
                    vuna_mcp::Error::Other(reason) => windows::McpProblem::Other(reason),
                });
                None
            }
        }
    };

    // The first window, with the files from the command line (or "Open with"), or the page of
    // the folder given there.
    let start = windows::Launch::from_paths(initial_paths).start(false);
    windows::open(start, windows::Placement::Default)?;

    // Duplicate files are looked for in the background a little after start-up, out of the
    // way of the first video (D-069). Only what vuna already knows is looked at.
    {
        let library = shared.library.clone();
        slint::Timer::single_shot(app::duplicates::FIRST_SCAN_AFTER, move || {
            app::duplicates::start_scan(library);
        });
    }

    // Files from later launches open in the window used last, which comes to the front.
    {
        let handoff = shared.handoff.clone();
        instance::listen(token, move |paths, new_window| {
            handoff.locked().push((paths, new_window));
            let _ = slint::invoke_from_event_loop(windows::handoff);
        });
    }

    // Until the last window closes (see `windows::close`).
    slint::run_event_loop_until_quit()?;
    dupes::get().shutdown();
    watch::shutdown();
    windows::shutdown();
    drop(mcp);
    Ok(())
}

/// The command line: files to open, and `--new-window` (open them, or Home, in a new window of
/// the vuna that is already running).
fn parse_args(args: impl Iterator<Item = std::ffi::OsString>) -> (Vec<PathBuf>, bool) {
    let mut new_window = false;
    let paths = args
        .filter(|a| {
            let flag = a == "--new-window";
            new_window |= flag;
            !flag
        })
        .map(PathBuf::from)
        .collect();
    (paths, new_window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_extension_list_is_clean_and_covers_camcorders() {
        for (i, e) in VIDEO_EXTENSIONS.iter().enumerate() {
            assert_eq!(*e, e.to_ascii_lowercase(), "{e} must be lower case");
            assert!(!VIDEO_EXTENSIONS[..i].contains(e), "{e} is listed twice");
        }
        // AVCHD, HDV, DV, XAVC S, JVC and Panasonic, MXF and the containers around them.
        for e in [
            "mts", "m2ts", "m2t", "dv", "mod", "tod", "mxf", "3g2", "asf", "f4v", "mp4",
        ] {
            assert!(VIDEO_EXTENSIONS.contains(&e), "{e} is missing");
        }
        // Audio, images and things people keep next to their videos are not videos.
        for e in ["mp3", "flac", "jpg", "png", "srt", "txt", "wtv", "y4m"] {
            assert!(!VIDEO_EXTENSIONS.contains(&e), "{e} must not be listed");
        }
    }

    #[test]
    fn mod_files_are_videos_only_when_they_start_like_mpeg() {
        let dir = std::env::temp_dir().join(format!("vuna-mod-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let camcorder = dir.join("MOV001.MOD");
        std::fs::write(&camcorder, [0, 0, 1, 0xBA, 0x44, 0, 4, 0]).unwrap();
        let tracker = dir.join("song.mod");
        std::fs::write(&tracker, b"my cool tune\0\0\0\0\0\0\0\0").unwrap();
        let tiny = dir.join("tiny.mod");
        std::fs::write(&tiny, [0, 0]).unwrap();
        assert!(app::is_video_file(&camcorder));
        assert!(!app::is_video_file(&tracker));
        assert!(!app::is_video_file(&tiny));
        assert!(!app::is_video_file(&dir.join("missing.mod")));
        // Other extensions are decided by the name alone, in any case.
        assert!(app::is_video_file(&dir.join("00001.MTS")));
        assert!(!app::is_video_file(&dir.join("notes.txt")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_window_flag_is_not_a_file() {
        let args = ["a.mp4", "--new-window", "b.mkv"].map(std::ffi::OsString::from);
        let (paths, new_window) = parse_args(args.into_iter());
        assert!(new_window);
        assert_eq!(paths, [PathBuf::from("a.mp4"), PathBuf::from("b.mkv")]);
        let (paths, new_window) = parse_args(std::iter::once("c.mp4".into()));
        assert!(!new_window);
        assert_eq!(paths, [PathBuf::from("c.mp4")]);
    }

    #[test]
    fn folder_arguments_pass_through_parse_args() {
        let args = ["--new-window", "/videos/trip"].map(std::ffi::OsString::from);
        let (paths, new_window) = parse_args(args.into_iter());
        assert!(new_window);
        assert_eq!(paths, [PathBuf::from("/videos/trip")]);
    }

    /// `x11_backend` (set by build.rs) must mean exactly what the triple it replaced meant.
    #[test]
    fn x11_backend_alias_matches_the_target_triple() {
        let expanded = cfg!(not(any(
            target_os = "windows",
            target_vendor = "apple",
            target_os = "android",
            target_arch = "wasm32"
        )));
        assert_eq!(cfg!(x11_backend), expanded);
    }
}
