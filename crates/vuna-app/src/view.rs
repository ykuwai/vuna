//! Copies `PlayerState` into the window's properties.

use crate::app::App;
use crate::{AppWindow, MenuItem, PanelItem, RecentItem, Segment, Strings, TabItem};
use slint::ComponentHandle;
use slint::{ModelRc, VecModel};
use vuna_core::Track;
use vuna_core::command::SPEED_STEPS;
use vuna_core::{Clock, TrackKind};

pub fn sync(app: &App) {
    let ui = app.ui();
    let st = app.state();
    let duration = st.duration();

    // Tabs (the strip only shows with two or more).
    let tabs: Vec<TabItem> = app
        .tab_strip()
        .into_iter()
        .map(|(_, title, active)| TabItem {
            title: title.into(),
            active,
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_tab_items,
        AppWindow::set_tab_items,
        tabs,
    );
    ui.set_has_media(app.tab().loaded && !app.showing_home);

    ui.set_paused(st.paused || st.eof);
    ui.set_progress(if duration > 0.0 {
        (st.position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    });
    ui.set_time_text(format!("{} / {}", Clock(st.position), Clock(duration)).into());
    ui.set_chapter_title(marker_at(app, st.position).unwrap_or_default().into());
    ui.set_volume(st.volume as f32);
    ui.set_muted(st.muted);
    let has_subs = st.tracks_of(TrackKind::Subtitle).next().is_some();
    ui.set_has_subtitles(has_subs);
    ui.set_subtitles_on(st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible);
    // Window title follows the visible tab (Home shows just "vuna").
    let title = if app.showing_home || !app.tab().loaded {
        String::new()
    } else {
        app.tab().label()
    };
    if ui.get_media_title() != title.as_str() {
        ui.set_media_title(title.into());
    }

    // Side panel
    let (files, current) = app.siblings();
    let items: Vec<PanelItem> = files
        .iter()
        .enumerate()
        .map(|(i, p)| PanelItem {
            title: crate::folder::file_name(p).into(),
            detail: Default::default(),
            current: Some(i) == current,
            bookmark: false,
            editable: true,
            removable: false,
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_panel_files,
        AppWindow::set_panel_files,
        items,
    );
    let folder_name = app
        .current_path()
        .and_then(|p| p.parent().map(crate::folder::file_name))
        .unwrap_or_default();
    ui.set_folder_name(folder_name.into());
    let markers = app.tab().markers();
    let current_marker = markers.iter().rposition(|m| m.time <= st.position + 1e-3);
    let strings = ui.global::<Strings>();
    let labels = crate::tab::marker_labels(&markers, &strings.get_bookmark(), &strings.get_scene());
    let chapters: Vec<PanelItem> = markers
        .iter()
        .zip(labels)
        .enumerate()
        .map(|(i, (m, label))| PanelItem {
            title: label.into(),
            detail: Clock(m.time).to_string().into(),
            current: Some(i) == current_marker,
            bookmark: m.bookmark.is_some(),
            editable: m.bookmark.is_some(),
            removable: m.bookmark.is_some(),
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_panel_chapters,
        AppWindow::set_panel_chapters,
        chapters,
    );

    // Settings menu
    let strings = ui.global::<Strings>();
    let ext = strings.get_external_file().to_string();
    let speed_label = |s: f64| -> String {
        if (s - 1.0).abs() < 1e-6 {
            strings.get_normal_speed().to_string()
        } else {
            format!("{s}x")
        }
    };
    ui.set_speed_value(speed_label(st.speed).into());
    let speeds: Vec<MenuItem> = SPEED_STEPS
        .iter()
        .map(|&s| MenuItem {
            label: speed_label(s).into(),
            selected: (s - st.speed).abs() < 1e-6,
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_speed_items,
        AppWindow::set_speed_items,
        speeds,
    );
    let audio: Vec<&Track> = st.tracks_of(TrackKind::Audio).collect();
    ui.set_audio_value(
        st.selected(TrackKind::Audio)
            .map(|t| track_label(t, &ext))
            .unwrap_or_default()
            .into(),
    );
    let audio_items: Vec<MenuItem> = audio
        .iter()
        .map(|t| MenuItem {
            label: track_label(t, &ext).into(),
            selected: t.selected,
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_audio_items,
        AppWindow::set_audio_items,
        audio_items,
    );
    let subs_on = st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible;
    ui.set_subtitle_value(
        if subs_on {
            st.selected(TrackKind::Subtitle)
                .map(|t| track_label(t, &ext))
                .unwrap_or_default()
        } else {
            strings.get_off().to_string()
        }
        .into(),
    );
    let mut subtitle_items = vec![MenuItem {
        label: strings.get_off(),
        selected: !subs_on,
    }];
    subtitle_items.extend(st.tracks_of(TrackKind::Subtitle).map(|t| MenuItem {
        label: track_label(t, &ext).into(),
        selected: subs_on && t.selected,
    }));
    set_model(
        &ui,
        AppWindow::get_subtitle_items,
        AppWindow::set_subtitle_items,
        subtitle_items,
    );

    sync_history(app);

    let segments = segments(app);
    if segments_changed(&ui.get_segments(), &segments) {
        ui.set_segments(ModelRc::new(VecModel::from(segments)));
    }
}

/// One segment per chapter or bookmark; a single full-length segment when there are none.
fn segments(app: &App) -> Vec<Segment> {
    let duration = app.state().duration();
    let full = vec![Segment {
        start: 0.0,
        end: 1.0,
        bookmark: false,
    }];
    if duration <= 0.0 {
        return full;
    }
    let mut starts: Vec<(f64, bool)> = app
        .tab()
        .markers()
        .into_iter()
        .map(|m| ((m.time / duration).clamp(0.0, 1.0), m.bookmark.is_some()))
        .filter(|(t, _)| *t < 1.0)
        .collect();
    starts.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-4);
    if starts.first().is_none_or(|(t, _)| *t > 0.0) {
        starts.insert(0, (0.0, false));
    }
    if starts.len() < 2 {
        return full;
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &(s, bookmark))| Segment {
            start: s as f32,
            end: starts.get(i + 1).map(|n| n.0).unwrap_or(1.0) as f32,
            bookmark,
        })
        .collect()
}

fn segments_changed(current: &ModelRc<Segment>, new: &[Segment]) -> bool {
    use slint::Model;
    current.row_count() != new.len()
        || current
            .iter()
            .zip(new)
            .any(|(a, b)| a.start != b.start || a.end != b.end || a.bookmark != b.bookmark)
}

/// Title of the chapter or bookmark containing `t` seconds.
pub fn marker_at(app: &App, t: f64) -> Option<String> {
    let ui = app.ui();
    let strings = ui.global::<Strings>();
    let markers = app.tab().markers();
    let labels = crate::tab::marker_labels(&markers, &strings.get_bookmark(), &strings.get_scene());
    let i = markers.iter().rposition(|m| m.time <= t + 1e-3)?;
    Some(labels[i].clone()).filter(|l| !l.is_empty())
}

/// Start screen: recent videos and the last folder.
fn sync_history(app: &App) {
    let ui = app.ui();
    let slot = app.history.lock().unwrap();
    let Some(h) = slot.as_ref() else {
        return;
    };
    let strings = ui.global::<Strings>();
    let mut images = app.thumb_images.borrow_mut();
    let recent: Vec<RecentItem> = h
        .recent
        .iter()
        .map(|r| {
            let thumb = r.thumbnail.as_ref().and_then(|p| {
                if let Some(img) = images.get(p) {
                    return Some(img.clone());
                }
                let img = slint::Image::load_from_path(p).ok()?;
                images.insert(p.clone(), img.clone());
                Some(img)
            });
            RecentItem {
                title: r.title.as_str().into(),
                detail: match r.resume {
                    Some(t) => format!("{} {}", strings.get_resume_from(), Clock(t)),
                    None => r.folder.clone(),
                }
                .into(),
                progress: r.progress,
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                duration: r
                    .duration
                    .map(|d| Clock(d).to_string())
                    .unwrap_or_default()
                    .into(),
            }
        })
        .collect();
    drop(images);
    set_model(
        &ui,
        AppWindow::get_recent_items,
        AppWindow::set_recent_items,
        recent,
    );
    let (name, files) = match &h.last_folder {
        Some((dir, files)) => (crate::folder::file_name(dir), files.clone()),
        None => (String::new(), Vec::new()),
    };
    ui.set_last_folder_name(name.into());
    let last = h.recent.first().map(|r| &r.path);
    let items: Vec<PanelItem> = files
        .iter()
        .map(|p| PanelItem {
            title: crate::folder::file_name(p).into(),
            detail: Default::default(),
            current: last == Some(p),
            bookmark: false,
            editable: false,
            removable: false,
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_last_folder_items,
        AppWindow::set_last_folder_items,
        items,
    );
}

/// "English 660Hz (eng)", "日本語 (ja) · external", or "Track 2".
pub fn track_label(t: &Track, external_mark: &str) -> String {
    let mut label = match (&t.title, &t.language) {
        (Some(title), Some(lang)) => format!("{title} ({lang})"),
        (Some(title), None) => title.clone(),
        (None, Some(lang)) => lang.clone(),
        (None, None) => format!("#{}", t.id),
    };
    if t.external {
        label.push_str(" · ");
        label.push_str(external_mark);
    }
    label
}

/// Replaces a list model only when its rows changed. `sync` runs on every position update;
/// rebuilding list rows that often would drop clicks that straddle a rebuild and flicker hovers.
fn set_model<T: Clone + PartialEq + 'static>(
    ui: &AppWindow,
    get: fn(&AppWindow) -> ModelRc<T>,
    set: fn(&AppWindow, ModelRc<T>),
    rows: Vec<T>,
) {
    use slint::Model;
    let current = get(ui);
    let same = current.row_count() == rows.len() && current.iter().zip(&rows).all(|(a, b)| a == *b);
    if !same {
        set(ui, ModelRc::new(VecModel::from(rows)));
    }
}
