//! The side panel and the settings menu: the folder's files and the queue, the chapter list
//! and the speed, audio and subtitle choices.

use super::tracks::track_names;
use super::{cached_image, current_marker, set_model, sig};
use crate::app::App;
use crate::chapter_thumbs::Wanted;
use crate::codes::{PanelList, SettingsPage};
use crate::marks::{self, MarkKind, MarkRow, MarksView};
use crate::sync::MutexExt;
use crate::tab::{ListSource, Marker};
use crate::{AppWindow, MenuItem, PanelItem, RecentItem, Strings};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::hash::Hash;
use std::path::PathBuf;
use vuna_core::command::SPEED_STEPS;
use vuna_core::{Clock, PlayerCommand, PlayerState, Track, TrackKind, TrackSelection};

/// Side panel: the folder's files and the queue, and the panel's title and switches.
pub(super) fn sync_side_panel(app: &App, ui: &AppWindow) {
    // Rebuilt only when they changed (a sync runs up to 30 times a second while playing; a
    // folder can hold a thousand files).
    let (files, current) = app.siblings();
    let panel_sig = sig(|h| {
        // The whole list, not just its ends: dragging rows changes only the order (D-060).
        files.hash(h);
        current.hash(h);
        app.sibling_thumbs.locked().len().hash(h);
        app.queue.hash(h);
    });
    if panel_sig != app.view.panel_sig.get() {
        app.view.panel_sig.set(panel_sig);
        let infos = app.sibling_thumbs.locked();
        let mut images = app.view.thumb_images.borrow_mut();
        let mut file_item = |p: &PathBuf, current: bool, removable: bool| {
            let info = infos.get(p);
            let thumb = info
                .and_then(|e| e.thumbnail.as_deref())
                .and_then(|png| cached_image(&mut images, png));
            PanelItem {
                id: p.to_string_lossy().into_owned().into(),
                title: crate::folder::stem_title(p).into(),
                detail: info
                    .and_then(|e| e.duration)
                    .map(|d| Clock(d).to_string())
                    .unwrap_or_default()
                    .into(),
                current,
                editable: !removable,
                removable,
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                progress: info.map(|e| e.progress).unwrap_or(0.0),
                ..PanelItem::default()
            }
        };
        let items: Vec<PanelItem> = files
            .iter()
            .enumerate()
            .map(|(i, p)| file_item(p, Some(i) == current, false))
            .collect();
        let queued: Vec<PanelItem> = app
            .queue
            .iter()
            .map(|p| file_item(p, false, true))
            .collect();
        drop(images);
        drop(infos);
        // The same videos as cards, for the Library page. The queue keeps what the user put
        // there, as it is (never dimmed).
        let queue_cards: Vec<RecentItem> = queued
            .iter()
            .zip(&app.queue)
            .map(|(row, path)| RecentItem {
                title: row.title.clone(),
                detail: path
                    .parent()
                    .map(crate::folder::file_name)
                    .unwrap_or_default()
                    .into(),
                progress: row.progress,
                thumb: row.thumb.clone(),
                has_thumb: row.has_thumb,
                duration: row.detail.clone(),
                path: path.to_string_lossy().as_ref().into(),
                ..RecentItem::default()
            })
            .collect();
        set_model(
            ui,
            AppWindow::get_library_queue,
            AppWindow::set_library_queue,
            queue_cards,
        );
        fade_shuffled_rows(app, ui, &items);
        set_model(
            ui,
            AppWindow::get_panel_files,
            AppWindow::set_panel_files,
            items,
        );
        // The queue panel closes once the last queued video has started.
        if queued.is_empty()
            && PanelList::from_i32(ui.get_panel_tab()) == Some(PanelList::Queue)
            && ui.get_panel_open()
        {
            ui.set_panel_open(false);
        }
        set_model(
            ui,
            AppWindow::get_panel_queue,
            AppWindow::set_panel_queue,
            queued,
        );
    }
    // The same-folder list scrolls to the playing video when this changes: the list or the
    // video, not the thumbnails or the queue, which come and go while the user scrolls.
    let reveal_sig = sig(|h| {
        files.hash(h);
        current.hash(h);
    });
    if reveal_sig != app.view.reveal_sig.get() {
        app.view.reveal_sig.set(reveal_sig);
        ui.set_panel_current(current.map_or(-1, |i| i as i32));
        // A drag the user just dropped moves rows, not the list under the pointer.
        if !app.view.reveal_quiet.get() {
            ui.set_panel_reveal(ui.get_panel_reveal().wrapping_add(1));
        }
    }
    // The panel's title: the playlist the video was started from, else its folder.
    let in_playlist = app.panel_in_playlist();
    let folder_name = match &app.tab().context {
        Some(ctx) if in_playlist && ctx.source == ListSource::Search => ui
            .global::<Strings>()
            .invoke_search_results_of(ctx.name.clone().into())
            .to_string(),
        Some(ctx) if in_playlist => ctx.name.clone(),
        _ => app
            .current_path()
            .and_then(|p| p.parent().map(crate::folder::file_name))
            .unwrap_or_default(),
    };
    ui.set_folder_name(folder_name.into());
    let source = match &app.tab().context {
        Some(ctx) if in_playlist => match ctx.source {
            ListSource::Playlist(_) => 1,
            ListSource::Search => 2,
            ListSource::Subfolders => 3,
        },
        _ => 0,
    };
    if ui.get_panel_source() != source {
        ui.set_panel_source(source);
    }
    if ui.get_panel_playlist() != in_playlist {
        ui.set_panel_playlist(in_playlist);
    }
    let sort = app.panel_sort_index();
    if ui.get_panel_sort() != sort {
        ui.set_panel_sort(sort);
    }
    if ui.get_autoplay() != app.autoplay_on() {
        ui.set_autoplay(app.autoplay_on());
    }
}

/// The row of chapter `i` of the list. `own` is the player's own list, whose rows may be
/// renamed, deleted and moved; the overlay's only seeks. Both have a slot for the chapter's
/// start frame.
fn chapter_item(
    m: &Marker,
    label: &str,
    i: usize,
    playing_at: Option<usize>,
    frame: Option<slint::Image>,
    own: bool,
) -> PanelItem {
    PanelItem {
        // The first chapter has no row of its own until it is named.
        id: match m.bookmark {
            Some(b) => b.to_string(),
            None if m.implicit => crate::tab::IMPLICIT_START.to_owned(),
            None => String::new(),
        }
        .into(),
        title: label.into(),
        detail: Clock(m.time).to_string().into(),
        current: Some(i) == playing_at,
        editable: own && m.editable(),
        removable: own && m.bookmark.is_some() && i > 0,
        movable: own && m.bookmark.is_some() && i > 0,
        frame: true,
        thumb: frame.unwrap_or_default(),
        list: PanelList::Chapters.to_i32(),
        source: i as i32,
        ..PanelItem::default()
    }
}

/// The chapter rows of the overlay's list: seek only, with the start frames made so far.
pub(crate) fn chapter_items(
    markers: &[Marker],
    labels: Vec<String>,
    playing_at: Option<usize>,
    frames: Vec<Option<slint::Image>>,
) -> Vec<PanelItem> {
    let mut frames = frames.into_iter();
    markers
        .iter()
        .zip(labels)
        .enumerate()
        .map(|(i, (m, label))| {
            let frame = frames.next().flatten();
            chapter_item(m, &label, i, playing_at, frame, false)
        })
        .collect()
}

/// A shuffle asked of the panel ends in a list of the same videos in another order. The rows
/// that were on show are handed to the panel to fade out from the top, over the new order
/// (the folder page's cascade of D-163, with the timing of `photo::glide`).
fn fade_shuffled_rows(app: &App, ui: &AppWindow, items: &[PanelItem]) {
    let Some(asked) = app.view.shuffle_cue.get() else {
        return;
    };
    if asked.elapsed() > SHUFFLE_CUE_LIFE {
        app.view.shuffle_cue.set(None);
        return;
    }
    let old: Vec<PanelItem> = ui.get_panel_files().iter().collect();
    let ids = |rows: &[PanelItem]| rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    let change = crate::photo::glide::diff(&ids(&old), &ids(items));
    if !change.born.is_empty() || !change.gone.is_empty() || change.in_order {
        return;
    }
    app.view.shuffle_cue.set(None);
    let panel_shown =
        ui.get_panel_open() && PanelList::from_i32(ui.get_panel_tab()) == Some(PanelList::Folder);
    if !panel_shown || !crate::photo::glide::reorders(&change) {
        return;
    }
    ui.set_panel_ghost(ModelRc::new(VecModel::from(old)));
    ui.set_panel_ghost_gen(ui.get_panel_ghost_gen().wrapping_add(1));
}

/// How long a shuffle the user asked for may take to arrive (the list of a folder is made on a
/// worker) and still be shown as a fade.
const SHUFFLE_CUE_LIFE: std::time::Duration = std::time::Duration::from_secs(3);

/// Side panel: the chapter list (with the start frames made in the background) and the scene
/// scan's progress.
pub(super) fn sync_chapters(
    app: &App,
    ui: &AppWindow,
    st: &PlayerState,
    strings: &Strings<'_>,
    markers: &[Marker],
    labels: Vec<String>,
) {
    // One list: the chapters, each with the favorite scenes in its range under it. Start frames
    // are made in the background for `wanted` (the chapters, then the favorite scenes), the rows
    // on screen first, only while the list is open.
    let favorites = &app.tab().favorite_scenes;
    // A chapter's frame is taken from within its range, which ends where the next one starts.
    let duration = Some(st.duration()).filter(|d| *d > 0.0);
    let wanted: Vec<Wanted> = markers
        .iter()
        .enumerate()
        .map(|(i, m)| Wanted {
            time: m.time,
            chapter: Some(markers.get(i + 1).map(|next| next.time).or(duration)),
        })
        .chain(favorites.iter().map(|f| Wanted {
            time: f.time,
            chapter: None,
        }))
        .collect();
    let chapter_times: Vec<f64> = markers.iter().map(|m| m.time).collect();
    let favorite_times: Vec<f64> = favorites.iter().map(|f| f.time).collect();
    let view = MarksView::from_i32(ui.get_panel_marks_view());
    let rows = marks::rows(&chapter_times, &favorite_times, view);
    let time_index = |row: &MarkRow| match row.kind {
        MarkKind::Chapter => row.index,
        MarkKind::Favorite => markers.len() + row.index,
    };
    let listed = ui.get_panel_open()
        && PanelList::from_i32(ui.get_panel_tab()) == Some(PanelList::Chapters)
        && !app.showing_home;
    let order = listed.then(|| {
        let len = rows.len();
        let first = (ui.get_panel_first_row().max(0) as usize).min(len);
        let last = (ui.get_panel_last_row().max(0) as usize).min(len.saturating_sub(1));
        // The rows in sight, then the rest downwards, then what lies above, then what the
        // view leaves out.
        let shown: Vec<usize> = (first..=last.max(first))
            .chain(last + 1..len)
            .chain(0..first)
            .filter(|i| *i < len)
            .map(|i| time_index(&rows[i]))
            .collect();
        let hidden = (0..wanted.len()).filter(|i| !shown.contains(i));
        shown.iter().copied().chain(hidden).collect::<Vec<usize>>()
    });
    let mut frames = app.tab().chapter_frames(&wanted, order.as_deref());
    let favorite_frames = frames.split_off(markers.len().min(frames.len()));
    let playing_at = current_marker(markers, st.position);
    // The scene the video is at (within a couple of seconds after it) is the one playing.
    let playing_favorite = favorites
        .iter()
        .rposition(|f| f.time <= st.position + 1e-3 && st.position - f.time < 2.0);
    let favorite_word = strings.get_favorite_scene();
    let items: Vec<PanelItem> = rows
        .iter()
        .map(|row| {
            let i = row.index;
            let depth = i32::from(row.depth);
            match row.kind {
                MarkKind::Chapter => {
                    let frame = frames.get(i).cloned().flatten();
                    PanelItem {
                        depth,
                        ..chapter_item(&markers[i], &labels[i], i, playing_at, frame, true)
                    }
                }
                MarkKind::Favorite => {
                    let f = &favorites[i];
                    PanelItem {
                        id: f.id.to_string().into(),
                        title: vuna_core::names::display_title(
                            f.title.as_deref(),
                            &favorite_word,
                            i + 1,
                        )
                        .into(),
                        detail: Clock(f.time).to_string().into(),
                        current: Some(i) == playing_favorite,
                        favorite: true,
                        editable: true,
                        removable: true,
                        frame: true,
                        thumb: favorite_frames
                            .get(i)
                            .cloned()
                            .flatten()
                            .unwrap_or_default(),
                        list: PanelList::FavoriteScenes.to_i32(),
                        source: i as i32,
                        depth,
                        ..PanelItem::default()
                    }
                }
            }
        })
        .collect();
    set_model(
        ui,
        AppWindow::get_panel_chapters,
        AppWindow::set_panel_chapters,
        items,
    );

    // Scene scan progress in the chapter panel
    let status = app.scene_status(&strings.get_scanning());
    if ui.get_scene_status() != status.as_str() {
        ui.set_scene_status(status.into());
    }
    ui.set_scenes_done(app.tab().scenes_done);
    ui.set_scenes_outcome(app.tab().scenes_outcome as i32);
    ui.set_scenes_made(app.tab().scenes_made.map_or(0, |n| n as i32));
}

/// What the settings menu lists: the speeds, the audio tracks and the subtitle choices, each
/// with the name of the one in use.
pub(crate) struct SettingsMenuData {
    pub speed_value: String,
    pub speeds: Vec<MenuItem>,
    pub audio_value: String,
    pub audio_items: Vec<MenuItem>,
    pub subtitle_value: String,
    pub subtitle_items: Vec<MenuItem>,
}

/// The menu for the video `st` describes, in the UI's language.
pub(crate) fn settings_menu(
    st: &PlayerState,
    strings: &Strings<'_>,
    japanese: bool,
    subs_on: bool,
) -> SettingsMenuData {
    let ext = strings.get_external_file().to_string();
    let speed_label = |s: f64| -> String {
        if (s - 1.0).abs() < 1e-6 {
            strings.get_normal_speed().to_string()
        } else {
            format!("{s}x")
        }
    };
    let speeds: Vec<MenuItem> = SPEED_STEPS
        .iter()
        .map(|&s| MenuItem {
            label: speed_label(s).into(),
            selected: (s - st.speed).abs() < 1e-6,
        })
        .collect();
    let audio: Vec<&Track> = st.tracks_of(TrackKind::Audio).collect();
    let audio_names = track_names(&audio, japanese, &ext);
    let audio_value = selected_name(&audio, &audio_names);
    let audio_items: Vec<MenuItem> = audio
        .iter()
        .zip(audio_names)
        .map(|(t, label)| MenuItem {
            label: label.into(),
            selected: t.selected,
        })
        .collect();
    let subs: Vec<&Track> = st.tracks_of(TrackKind::Subtitle).collect();
    let sub_names = track_names(&subs, japanese, &ext);
    let subtitle_value = if subs_on {
        selected_name(&subs, &sub_names)
    } else {
        strings.get_off().to_string()
    };
    let mut subtitle_items = vec![MenuItem {
        label: strings.get_off(),
        selected: !subs_on,
    }];
    subtitle_items.extend(subs.iter().zip(sub_names).map(|(t, label)| MenuItem {
        label: label.into(),
        selected: subs_on && t.selected,
    }));
    SettingsMenuData {
        speed_value: speed_label(st.speed),
        speeds,
        audio_value,
        audio_items,
        subtitle_value,
        subtitle_items,
    }
}

/// The settings menu: speed, audio and subtitle tracks.
pub(super) fn sync_settings_menu(
    ui: &AppWindow,
    st: &PlayerState,
    strings: &Strings<'_>,
    subs_on: bool,
) {
    let menu = settings_menu(st, strings, crate::app::ui_is_japanese(ui), subs_on);
    ui.set_speed_value(menu.speed_value.into());
    set_model(
        ui,
        AppWindow::get_speed_items,
        AppWindow::set_speed_items,
        menu.speeds,
    );
    ui.set_audio_value(menu.audio_value.into());
    set_model(
        ui,
        AppWindow::get_audio_items,
        AppWindow::set_audio_items,
        menu.audio_items,
    );
    ui.set_subtitle_value(menu.subtitle_value.into());
    set_model(
        ui,
        AppWindow::get_subtitle_items,
        AppWindow::set_subtitle_items,
        menu.subtitle_items,
    );
}

/// What a pick in the settings menu does to the player: the commands for item `index` of
/// `page` (see `SettingsPage`), in the order they run.
pub(crate) fn settings_commands(
    page: SettingsPage,
    index: usize,
    st: &PlayerState,
) -> Vec<PlayerCommand> {
    match page {
        SettingsPage::Speed => SPEED_STEPS
            .get(index)
            .map(|&s| vec![PlayerCommand::SetSpeed(s)])
            .unwrap_or_default(),
        SettingsPage::Audio => st
            .tracks_of(TrackKind::Audio)
            .nth(index)
            .map(|t| vec![PlayerCommand::SetAudio(TrackSelection::Id(t.id))])
            .unwrap_or_default(),
        SettingsPage::Subtitles if index == 0 => vec![PlayerCommand::SetSubtitleVisible(false)],
        SettingsPage::Subtitles => st
            .tracks_of(TrackKind::Subtitle)
            .nth(index - 1)
            .map(|t| {
                vec![
                    PlayerCommand::SetSubtitle(TrackSelection::Id(t.id)),
                    PlayerCommand::SetSubtitleVisible(true),
                ]
            })
            .unwrap_or_default(),
        SettingsPage::Main => Vec::new(),
    }
}

/// The name of the selected track, or nothing.
fn selected_name(tracks: &[&Track], names: &[String]) -> String {
    tracks
        .iter()
        .zip(names)
        .find(|(t, _)| t.selected)
        .map(|(_, n)| n.clone())
        .unwrap_or_default()
}
