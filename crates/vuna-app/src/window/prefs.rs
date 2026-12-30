//! What Settings shows and changes: the MCP setup, accent, ambient light, panel widths and the
//! other preferences. They are the app's, so a change shows in every window (D-062).

use crate::app::App;
use crate::codes::{PanelList, idx};
use crate::sidebar_width::{self, Fit};
use crate::windows::Shared;
use crate::{AccentChoice, AppWindow, PreviewState, Strings, Theme, appearance, prefs, windows};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;

/// AI assistant (MCP): the server is the app's; each window shows how to connect and whether
/// the server runs. Standard stdio form: the assistant runs `vuna mcp`, which relays to the
/// app. Shown even if the server can't start now (the setup stays the same once the port is
/// free).
pub(super) fn mcp_setup(ui: &AppWindow, shared: &Rc<Shared>) {
    if let Ok(exe) = crate::program() {
        ui.set_mcp_command(vuna_mcp::claude_add_command(&exe).into());
        ui.set_mcp_json(vuna_mcp::mcp_json(&exe).into());
    }
    if let Some(problem) = shared.mcp_problem.borrow().as_ref() {
        let strings = ui.global::<Strings>();
        ui.set_mcp_status(match problem {
            windows::McpProblem::PortInUse(port) => strings.invoke_mcp_port_taken(i32::from(*port)),
            windows::McpProblem::Other(reason) => strings.invoke_mcp_failed(reason.into()),
        });
    }
}

/// What vuna keeps and what it sends, for anyone to read before or after installing it.
const PRIVACY_POLICY: &str = "https://github.com/ykuwai/vuna/blob/main/docs/privacy.md";

/// About vuna: its two buttons, and the words that differ in the App Store's copy.
fn about(ui: &AppWindow) {
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.set_from_store(vuna_core::sandbox::sandboxed());
    ui.on_open_privacy(|| open_outside(PRIVACY_POLICY.into()));
    // `cargo xtask dist` puts it into vuna.app; other copies have none.
    let licenses = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources/Licenses.txt")))
        .filter(|p| p.is_file());
    ui.set_has_licenses(licenses.is_some());
    ui.on_open_licenses(move || {
        if let Some(file) = &licenses {
            open_outside(file.clone().into_os_string());
        }
    });
}

/// Opens an address or a file in the program the system has for it.
fn open_outside(what: std::ffi::OsString) {
    crate::spawn::named("vuna-open-outside", move || {
        if let Err(e) = opener::open(&what) {
            tracing::warn!("open {}: {e}", what.to_string_lossy());
        }
    });
}

/// Settings. They are the app's: a change shows in every window (D-062).
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>, shared: &Rc<Shared>) {
    let prefs = shared.prefs.clone();
    apply_accent(ui, prefs.borrow().accent);
    ui.set_show_intro(!prefs.borrow().intro_dismissed);
    ui.set_narrow_caption(cfg!(target_os = "linux"));
    // macOS keeps the OS frame for its traffic lights; the bar is drawn under it.
    ui.set_native_frame(cfg!(target_os = "macos"));
    about(ui);
    crate::keymap::publish_hints(ui);
    crate::self_update::wire(ui, &prefs);
    let p = prefs.clone();
    ui.on_dismiss_intro(move || {
        prefs::update(&p, |p| p.intro_dismissed = true);
        windows::each_ui(|ui| ui.set_show_intro(false));
    });
    let p = prefs.clone();
    ui.on_restore_intro(move || {
        prefs::update(&p, |p| p.intro_dismissed = false);
        windows::each_ui(|ui| ui.set_show_intro(true));
    });
    // Hover previews show subtitles if they were left on last time.
    let preview = ui.global::<PreviewState>();
    preview.set_captions(prefs.borrow().preview_captions);
    let p = prefs.clone();
    let a = app.clone();
    preview.on_toggle_captions(move || {
        let on = !p.borrow().preview_captions;
        prefs::update(&p, |p| p.preview_captions = on);
        windows::each_ui(|ui| ui.global::<PreviewState>().set_captions(on));
        a.borrow_mut().set_preview_captions(on);
        windows::each_other_app(|app| app.set_preview_captions(on));
    });
    on_ref!(app, ui.on_zoom_step, |a, d| a.zoom_step(d));
    on_ref!(app, ui.on_zoom_reset, |a| a.zoom_reset());
    ui.set_mcp_enabled(shared.mcp_enabled.load(Ordering::Acquire));
    ui.set_ambient_mode(!prefs.borrow().ambient_off);
    ui.set_autoplay(!prefs.borrow().autoplay_off);
    let frames = ui.global::<crate::FrameOptions>();
    frames.set_subtitles(!prefs.borrow().frame_subtitles_off);
    let p = prefs.clone();
    frames.on_toggle(move || {
        let on = p.borrow().frame_subtitles_off;
        prefs::update(&p, |p| p.frame_subtitles_off = !on);
        windows::each_ui(|ui| ui.global::<crate::FrameOptions>().set_subtitles(on));
    });
    let edit_button = ui.global::<crate::EditButton>();
    edit_button.set_shown(!prefs.borrow().edit_button_off);
    let p = prefs.clone();
    edit_button.on_toggle(move || {
        let shown = p.borrow().edit_button_off;
        prefs::update(&p, |p| p.edit_button_off = !shown);
        windows::each_ui(|ui| ui.global::<crate::EditButton>().set_shown(shown));
    });
    let play = ui.global::<crate::PlayState>();
    play.set_plays_shown(!prefs.borrow().play_count_off);
    let p = prefs.clone();
    play.on_toggle_plays_shown(move || {
        let shown = p.borrow().play_count_off;
        prefs::update(&p, |p| p.play_count_off = !shown);
        windows::each_ui(|ui| ui.global::<crate::PlayState>().set_plays_shown(shown));
    });
    // The play page's theater mode (T, and the button on the player's bar).
    ui.global::<crate::Theater>().set_on(prefs.borrow().theater);
    let theater = ui.global::<crate::Theater>();
    on!(app, theater.on_toggle, |a| {
        a.toggle_theater();
    });
    on!(app, ui.on_toggle_autoplay, |a| {
        let on = !a.autoplay_on();
        a.set_autoplay(on);
    });
    if !prefs.borrow().settings_category.is_empty() {
        ui.set_prefs_category(prefs.borrow().settings_category.as_str().into());
    }
    let p = prefs.clone();
    ui.on_prefs_category_picked(move |id| {
        prefs::update(&p, |p| p.settings_category = id.to_string());
    });
    crate::language::publish(ui, &prefs.borrow().language);
    on!(app, ui.on_pick_language, |a, row| a.set_language(row));
    ui.set_key_feedback(prefs.borrow().key_feedback.to_index());
    on!(app, ui.on_set_key_feedback, |a, level| a.set_key_feedback(
        crate::feedback::KeyFeedback::from_index(level)
    ));
    ui.set_end_stop(prefs.borrow().end_stop.to_index());
    on!(app, ui.on_set_end_stop, |a, choice| a.set_end_stop(
        vuna_core::seek_end::EndStop::from_index(choice)
    ));
    ui.set_resume_mode(prefs.borrow().resume_mode.to_index());
    ui.global::<crate::ResumeNote>().set_mode_beginning(
        prefs.borrow().resume_mode.resolved() == vuna_core::ResumeMode::Beginning,
    );
    on!(app, ui.on_set_resume_mode, |a, choice| a
        .set_resume_mode(vuna_core::ResumeMode::from_index(choice)));
    let resume_note = ui.global::<crate::ResumeNote>();
    on!(app, resume_note.on_start_over, |a, tab| a.start_over(tab));
    on!(app, resume_note.on_continue_from, |a, tab, at| a
        .continue_from(tab, at));
    on!(
        app,
        resume_note.on_open_folder,
        |a, s, i| if let Some(section) = crate::codes::Section::from_i32(s) {
            a.open_card_folder(section, i.max(0) as usize);
        }
    );
    on!(
        app,
        resume_note.on_start_card,
        |a, s, i| if let Some(section) = crate::codes::Section::from_i32(s) {
            a.start_card(section, i.max(0) as usize);
        }
    );
    on!(
        app,
        resume_note.on_resume_card,
        |a, s, i| if let Some(section) = crate::codes::Section::from_i32(s) {
            a.resume_card(section, i.max(0) as usize);
        }
    );
    ui.set_tabs_left(prefs.borrow().tabs_left);
    ui.set_tab_col_collapsed(prefs.borrow().tab_column_collapsed);
    on!(app, ui.on_set_tabs_left, |a, left| a.set_tabs_left(left));
    on!(app, ui.on_toggle_tab_col, |a| a.toggle_tab_column());
    ui.set_tidy_folders(!prefs.borrow().tidy_folders_off);
    on!(app, ui.on_toggle_tidy_folders, |a| {
        let on = !a.tidy_folders();
        a.set_tidy_folders(on);
    });
    ui.set_photo_in_tab(prefs.borrow().photo_in_tab);
    on!(app, ui.on_set_photo_in_tab, |a, in_tab| a
        .set_photo_in_tab(in_tab));
    ui.set_video_in_tab(prefs.borrow().video_in_tab);
    on!(app, ui.on_set_video_in_tab, |a, in_tab| a
        .set_video_in_tab(in_tab));
    ui.set_mix_dismissed_count(prefs.borrow().mix_dismissed.len() as i32);
    on!(app, ui.on_reset_mix_dismissed, |a| a.reset_mix_dismissed());
    ui.set_photo_names(prefs.borrow().photo_names);
    let names = ui.global::<crate::FileNames>();
    names.on_format(|title, path, mode| {
        crate::folder::display_title(&title, std::path::Path::new(path.as_str()), mode).into()
    });
    names.set_mode(match prefs.borrow().extension_display {
        mode @ (1 | 2) => mode,
        _ => 0,
    });
    let p = prefs.clone();
    names.on_choose(move |mode| {
        let mode = mode.clamp(0, 2);
        prefs::update(&p, |p| p.extension_display = mode);
        windows::each_ui(|ui| ui.global::<crate::FileNames>().set_mode(mode));
    });
    ui.set_video_zoom(!prefs.borrow().video_zoom_off);
    on!(app, ui.on_toggle_video_zoom, |a| {
        let on = !a.video_zoom_enabled();
        a.set_video_zoom_enabled(on);
    });
    ui.set_online_lyrics_offered(crate::prefs::offers_online_lyrics());
    ui.set_online_lyrics(prefs.borrow().online_lyrics());
    on!(app, ui.on_toggle_online_lyrics, |a| {
        let on = !a.online_lyrics_enabled();
        a.set_online_lyrics_enabled(on);
    });
    on!(app, ui.on_toggle_photo_names, |a| {
        let on = !a.photo_names();
        a.set_photo_names(on);
    });
    let a = app.clone();
    ui.on_panel_reorder(move |list, from, to| {
        if let (Some(list), Some(from), Some(to)) = (PanelList::from_i32(list), idx(from), idx(to))
        {
            a.borrow_mut().reorder_panel(list, from, to);
        }
    });
    on!(app, ui.on_panel_sort_pick, |a, index| a
        .set_panel_sort(index));
    let p = prefs.clone();
    ui.on_toggle_ambient(move || {
        let on = p.borrow().ambient_off;
        prefs::update(&p, |p| p.ambient_off = !on);
        windows::each_ui(|ui| {
            ui.set_ambient_mode(on);
            ui.window().request_redraw();
        });
    });
    // The sidebar and the side panel keep the width they were given in each window; a new
    // window starts with the width given last.
    ui.on_sidebar_fit_for(|prev, w| sidebar_width::fit(Fit::from_code(prev), w).code());
    if let Some(w) = prefs.borrow().sidebar_width {
        ui.set_sidebar_width(sidebar_width::clamp(w));
    }
    ui.set_sidebar_fit(sidebar_width::fit(None, ui.get_sidebar_width()).code());
    crate::sidebar_layout::apply(
        ui,
        &prefs
            .borrow()
            .sidebar_layout
            .as_ref()
            .map(crate::sidebar_layout::Layout::from_stored)
            .unwrap_or_default(),
    );
    let p = prefs.clone();
    ui.on_sidebar_resized(move |w| {
        prefs::update(&p, |p| p.sidebar_width = Some(w));
    });
    if let Some(w) = prefs.borrow().panel_width {
        ui.set_panel_size(w.clamp(280.0, 640.0));
    }
    let p = prefs.clone();
    ui.on_panel_resized(move |w| {
        prefs::update(&p, |p| p.panel_width = Some(w));
    });
    // The video editor's band keeps the height it was given, in every window.
    if let Some(h) = prefs.borrow().edit_band_height {
        ui.set_edit_band(h.clamp(150.0, 600.0));
    }
    let p = prefs.clone();
    ui.on_edit_band_resized(move |h| {
        prefs::update(&p, |p| p.edit_band_height = Some(h));
    });
    let p = prefs.clone();
    let mcp_enabled = shared.mcp_enabled.clone();
    ui.on_toggle_mcp(move || {
        let on = p.borrow().mcp_disabled;
        prefs::update(&p, |p| p.mcp_disabled = !on);
        mcp_enabled.store(on, Ordering::Release);
        windows::each_ui(|ui| ui.set_mcp_enabled(on));
    });
    let p = prefs.clone();
    ui.on_pick_theme(move |i| {
        if let Some(mode) = appearance::mode_from_index(i) {
            appearance::choose_mode(&p, mode);
        }
    });
    ui.on_pick_accent(move |i| {
        if let Some(&accent) = vuna_core::Accent::ALL.get(i as usize) {
            prefs::update(&prefs, |p| p.accent = accent);
            windows::each_ui(|ui| apply_accent(ui, accent));
        }
    });
}

/// The accent color (Settings) in a window: its colors and the settings' row.
fn apply_accent(ui: &AppWindow, accent: vuna_core::Accent) {
    let theme = ui.global::<Theme>();
    theme.set_accent(appearance::color(accent.on_dark()));
    theme.set_accent_on_light(appearance::color(accent.on_light()));
    theme.set_ink_on_accent(appearance::color(accent.ink_on_dark()));
    theme.set_ink_on_accent_light(appearance::color(accent.ink_on_light()));
    let choices: Vec<AccentChoice> = vuna_core::Accent::ALL
        .iter()
        .map(|&a| AccentChoice {
            name: appearance::accent_name(a).into(),
            color: appearance::color(a.on_dark()),
            ink: appearance::color(a.on_light()),
            selected: a == accent,
        })
        .collect();
    ui.set_accent_choices(slint::ModelRc::new(slint::VecModel::from(choices)));
}
