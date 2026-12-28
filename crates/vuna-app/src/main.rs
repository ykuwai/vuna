// No console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod access;
mod activation;
mod ambient;
mod app;
mod appearance;
mod audio_memory;
mod awake;
mod browse;
mod budget;
mod cast;
mod chapter_thumbs;
mod clipboard;
mod cliptext;
mod codes;
mod crashlog;
mod dialog;
mod dragout;
mod dupes;
mod edit_host;
mod failure;
mod favorites;
mod feedback;
mod file_manager;
mod folder;
#[cfg(test)]
mod folder_access_tests;
mod framefile;
mod home;
#[cfg(test)]
mod home_ui_tests;
#[cfg(test)]
mod ime_tests;
mod instance;
mod keymap;
mod keys;
#[cfg(test)]
mod lane_drag_tests;
mod language;
#[cfg(test)]
mod lyrics_tests;
mod marks;
mod mcp_host;
mod mediakeys;
mod menubar;
mod mixes;
mod music;
#[cfg(test)]
mod music_list_tests;
mod photo;
mod pinch;
mod pip;
#[cfg(test)]
mod play_edit_tests;
#[cfg(test)]
mod play_feedback_tests;
#[cfg(test)]
mod play_page_tests;
#[cfg(test)]
mod player_popup_tests;
mod png_cache;
mod pointer;
mod prefs;
#[cfg(test)]
mod prefs_ui_tests;
mod preview;
mod rail_peek;
mod refocus;
mod resize;
#[cfg(test)]
mod rightcol_tests;
mod scrub;
mod search;
mod search_history;
#[cfg(test)]
mod selectable_tests;
mod selection;
mod self_update;
mod shuffle;
mod sidebar_layout;
mod sidebar_width;
mod spawn;
mod surface;
mod sync;
mod tab;
#[cfg(test)]
mod tab_focus_tests;
mod tabdrag;
mod tabdrive;
mod tabghost;
#[cfg(test)]
mod tags_page_tests;
mod thumbs;
mod tilenav;
mod tint;
mod upnext;
mod view;
mod viewer;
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

// The interface, compiled once in its own crate (see vuna-ui).
pub use vuna_ui::*;

/// The file to start vuna again with, now or later. An AppImage runs from a folder that is there
/// only while it runs, so for one it is the AppImage itself. The Microsoft Store's copy is in a
/// folder named after its version, so for it it is the alias Windows keeps for it.
fn program() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    if let Some(alias) = store_alias_of(&exe, std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .filter(|a| a.symlink_metadata().is_ok())
    {
        return Ok(alias);
    }
    Ok(appimage_of(
        &exe,
        std::env::var_os("APPDIR").map(PathBuf::from),
        std::env::var_os("APPIMAGE").map(PathBuf::from),
    )
    .unwrap_or(exe))
}

/// The AppImage that `exe` runs from. A program started by another AppImage inherits that one's
/// variables, so they count only if `exe` is in that folder.
fn appimage_of(
    exe: &std::path::Path,
    appdir: Option<PathBuf>,
    appimage: Option<PathBuf>,
) -> Option<PathBuf> {
    exe.starts_with(appdir?).then_some(appimage?)
}

/// The alias of the Microsoft Store's copy (`xtask msix`), if `exe` is that copy. It can be turned
/// off in Windows' settings, so it may not be there.
#[cfg(any(windows, test))]
fn store_alias_of(exe: &std::path::Path, local_app_data: Option<PathBuf>) -> Option<PathBuf> {
    in_store_folder(exe)
        .then_some(local_app_data?)
        .map(|dir| dir.join("Microsoft").join("WindowsApps").join("vuna.exe"))
}

/// Whether vuna runs from the Microsoft Store's package. The package holds the same `vuna.exe` as
/// the download from GitHub, so what the Store's copy leaves out is decided while it runs.
fn from_microsoft_store() -> bool {
    static STORE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STORE.get_or_init(|| {
        cfg!(windows) && std::env::current_exe().is_ok_and(|exe| in_store_folder(&exe))
    })
}

/// Whether `exe` is in the folder Windows keeps packages in (`WindowsApps`, on any drive).
fn in_store_folder(exe: &std::path::Path) -> bool {
    exe.components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}

#[cfg(test)]
mod program_tests {
    use super::{appimage_of, in_store_folder, store_alias_of};
    use std::path::Path;

    #[test]
    fn the_stores_copy_goes_by_its_alias() {
        let local = Path::new("local");
        let packaged = Path::new("files/WindowsApps/1234.vuna_1.1.2.0_x64__abc/vuna.exe");
        assert_eq!(
            store_alias_of(packaged, Some(local.into())),
            Some(local.join("Microsoft/WindowsApps/vuna.exe"))
        );
        assert_eq!(store_alias_of(packaged, None), None);
        let plain = Path::new("local/vuna/current/vuna.exe");
        assert_eq!(store_alias_of(plain, Some(local.into())), None);
    }

    #[test]
    fn the_stores_copy_is_told_by_its_folder() {
        for packaged in [
            "Program Files/WindowsApps/1234.vuna_1.1.5.0_x64__abc/vuna.exe",
            "windowsapps/1234.vuna_1.1.5.0_x64__abc/vuna.exe",
        ] {
            assert!(in_store_folder(Path::new(packaged)), "{packaged}");
        }
        for other in ["local/vuna/current/vuna.exe", "My WindowsApps/vuna.exe"] {
            assert!(!in_store_folder(Path::new(other)), "{other}");
        }
    }

    #[test]
    fn only_the_appimage_vuna_runs_from_counts() {
        let dir = Some("/tmp/.mount_vunaX".into());
        let image = Some("/home/a/vuna.AppImage".into());
        let inside = Path::new("/tmp/.mount_vunaX/usr/bin/vuna");
        assert_eq!(appimage_of(inside, dir.clone(), image.clone()), image);
        let outside = Path::new("/usr/bin/vuna");
        assert_eq!(appimage_of(outside, dir, image), None);
        assert_eq!(appimage_of(outside, None, None), None);
    }
}

/// `vuna mcp`: a standard stdio MCP server for AI assistants (Claude Code etc.). It relays to
/// the running vuna window, starting vuna if needed. Nothing may be printed to stdout here: it
/// carries the protocol.
fn run_mcp_bridge() -> Result<(), slint::PlatformError> {
    init_logging(true);
    let exe = program().map_err(|e| slint::PlatformError::Other(e.to_string()))?;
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
        port: vuna_mcp::port(),
        token: mcp_host::load_or_create_token(),
        launch_app: Some(launch),
    })
    .map_err(|e| slint::PlatformError::Other(e.to_string()))
}

/// Logging to stdout, or to stderr for the bridge (stdout carries its protocol). The level
/// comes from `VUNA_LOG` (default: warnings).
fn init_logging(to_stderr: bool) {
    let user_filter = std::env::var_os("VUNA_LOG").is_some();
    let mut filter =
        tracing_subscriber::EnvFilter::try_from_env("VUNA_LOG").unwrap_or_else(|_| "warn".into());
    // The EXIF reader warns about every photo without a GPS position, which is nearly all of
    // them (D-112). Left to the user's own filter when there is one.
    if !user_filter && let Ok(directive) = "nom_exif=error".parse() {
        filter = filter.add_directive(directive);
    }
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

/// Linux: winit draws the pointer at 24 pixels in the theme named by `XCURSOR_SIZE` and
/// `XCURSOR_THEME`, and does not read the desktop's own setting (GNOME keeps it in gsettings), so
/// a pointer made larger there stayed small over vuna alone. Takes the setting for what the
/// environment leaves unset. Runs before any thread is started.
#[cfg(target_os = "linux")]
fn adopt_desktop_cursor() {
    fn gsetting(key: &str) -> Option<String> {
        use std::io::Read;
        let mut child = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", key])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        // A desktop bus that does not answer must not hold the first window back.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
        loop {
            match child.try_wait().ok()? {
                Some(status) if status.success() => break,
                Some(_) => return None,
                None if std::time::Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                None => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        let mut text = String::new();
        child.stdout.take()?.read_to_string(&mut text).ok()?;
        Some(text.trim().trim_matches('\'').to_string()).filter(|t| !t.is_empty())
    }
    for (var, key) in [
        ("XCURSOR_SIZE", "cursor-size"),
        ("XCURSOR_THEME", "cursor-theme"),
    ] {
        if std::env::var_os(var).is_none()
            && let Some(value) = gsetting(key)
        {
            // SAFETY: called first in `main`, before the UI or any worker thread exists.
            unsafe { std::env::set_var(var, value) };
        }
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // Velopack's install, update and uninstall steps run vuna with flags of their own, and
    // end the process here when it is one of them.
    let just_installed = vuna_update::run_install_hooks();
    // A panic of any mode, the MCP bridge's too, goes to the crash log.
    crashlog::install();
    // Before anything else (logging to stdout, single-instance forwarding): `vuna mcp`.
    if std::env::args_os().nth(1).is_some_and(|a| a == "mcp") {
        return run_mcp_bridge();
    }
    let activation = activation::take_from_env();
    app::limit_malloc_arenas();

    init_logging(false);

    // `vuna a.mp4 b.mkv`: the first file opens, the rest are queued. If vuna is already
    // running, it gets the files (in the window used last, or a new window with
    // `--new-window`) and this process exits.
    let (initial_paths, new_window) = parse_args(std::env::args_os().skip(1));
    let token = mcp_host::load_or_create_token();
    if instance::forward_to_running(&initial_paths, new_window, &token, activation.as_deref()) {
        return Ok(());
    }
    activation::for_next_window(activation);

    vuna_library::profile::move_old_cache();

    // The App Sandbox: the folders and files the user gave vuna in earlier runs, open again
    // before anything reads the library's paths.
    access::restore();

    // macOS: the menu bar is ours (`menubar`), not the backend's default one.
    menubar::prepare();

    #[cfg(target_os = "linux")]
    adopt_desktop_cursor();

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
            // The desktop's busy pointer ends with this window.
            #[cfg(target_os = "linux")]
            let attributes = match activation::take() {
                Some(token) => {
                    use slint::winit_030::winit::platform::startup_notify::WindowAttributesExtStartupNotify;
                    use slint::winit_030::winit::window::ActivationToken;
                    attributes.with_activation_token(ActivationToken::from_raw(token))
                }
                None => attributes,
            };
            // macOS: the traffic lights stay, over our own bar (the content fills the window).
            #[cfg(target_os = "macos")]
            let attributes = {
                use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
                attributes
                    .with_titlebar_transparent(true)
                    .with_fullsize_content_view(true)
                    .with_title_hidden(true)
            };
            attributes
        })
        .select()?;
    menubar::accept_opened_files();

    // What every window shares (D-062): one library, one copy of the settings, one tab id
    // counter, one MCP server.
    let library = match Library::open_default() {
        Ok(lib) => Some(Arc::new(lib)),
        Err(e) => {
            tracing::warn!("library unavailable: {e}");
            None
        }
    };
    let prefs = prefs::Prefs::load();
    audio_memory::init(prefs.volume, prefs.muted);
    let shared = Rc::new(windows::Shared::new(prefs, library));
    windows::init(shared.clone());
    // The play-on-a-device button shows only when there is a device (D-216).
    app::cast::probe_devices_at_start(shared.prefs.borrow().plays_on_devices());
    // Online lyrics: the worker follows the setting (music/online.rs).
    music::online::set_enabled(shared.prefs.borrow().online_lyrics());
    // Light or dark and the zoom, before the first window shows.
    appearance::init(shared.prefs.borrow().theme);
    zoom::init(shared.prefs.borrow().zoom);
    volumes::init();
    self_update::init(&shared.prefs.borrow().update_policy);

    // MCP server: lets Claude Code and other assistants control playback.
    let mcp = {
        let host = mcp_host::AppHost::new(
            shared.mcp_queue.clone(),
            shared.status.clone(),
            shared.library.clone(),
            shared.mcp_enabled.clone(),
        );
        let config = vuna_mcp::ServerConfig {
            port: vuna_mcp::port(),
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
    if just_installed {
        self_update::say_installed();
    }
    // macOS: the menu bar, which outlives the windows (a no-op elsewhere).
    menubar::install();

    // Duplicate files are looked for in the background a little after start-up, out of the
    // way of the first video (D-069). Only what vuna already knows is looked at.
    {
        let library = shared.library.clone();
        slint::Timer::single_shot(app::duplicates::FIRST_SCAN_AFTER, move || {
            app::duplicates::start_scan(library);
        });
    }
    // The songs of the sidebar folders are read into the library in the background, after the
    // duplicate scan has started (D-083).
    if let Some(library) = shared.library.clone() {
        // From then on, songs the file watcher sees come and go in them follow.
        music::live::follow(library.clone());
        // A tag edit a crash cut short is finished (see `app::song_tags`).
        let journal = library.clone();
        spawn::named("vuna-song-tags-journal", move || {
            app::song_tags::finish_journal(journal);
        });
        slint::Timer::single_shot(
            app::duplicates::FIRST_SCAN_AFTER + std::time::Duration::from_secs(4),
            move || music::scan::request(library),
        );
    }

    // Unfinished files of video exports cut short by a crash or a kill, from the list the
    // exports keep (no folder is searched), a little after start-up.
    slint::Timer::single_shot(std::time::Duration::from_secs(5), || {
        let saved = windows::last_active()
            .and_then(|e| e.app.try_borrow().ok().map(|app| app.saved_dirs()))
            .unwrap_or_default();
        edit_host::clean_export_leftovers(saved);
    });

    // Files from later launches open in the window used last, which comes to the front.
    {
        let handoff = shared.handoff.clone();
        instance::listen(token, move |files| {
            handoff.locked().push(files);
            let _ = slint::invoke_from_event_loop(windows::handoff);
        });
    }

    // Until the last window closes (see `windows::close`), or on macOS until Quit.
    slint::run_event_loop_until_quit()?;
    // First: a subtitle run still going is stopped and its thread waited for (see the function).
    app::speech::shutdown();
    edit_host::clean_at_quit();
    dupes::get().shutdown();
    watch::shutdown();
    windows::shutdown();
    drop(mcp);
    // Last: a version downloaded in the background goes in once this process has exited.
    self_update::on_exit();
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
