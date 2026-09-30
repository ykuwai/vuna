//! Copies `PlayerState` into the window's properties.

use crate::app::App;
use crate::home::{HomeData, Page, VideoEntry};
use crate::tab::Marker;
use crate::{AppWindow, MenuItem, PanelItem, RecentItem, Segment, Strings, TabItem, Theme};
use slint::ComponentHandle;
use slint::{ModelRc, VecModel};
use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vuna_core::command::SPEED_STEPS;
use vuna_core::{Clock, PlayerState, Track, TrackKind};

/// Slint images made from files, kept so a list rebuilt from the same thumbnails doesn't
/// decode them again.
type ImageCache = HashMap<PathBuf, slint::Image>;

pub fn sync(app: &App) {
    let ui = app.ui();
    let st = app.state();
    let strings = ui.global::<Strings>();

    sync_tabs(app);

    // Chapters and bookmarks: the time text, the chapter list and the seek bar all read them.
    let markers = app.tab().markers();
    let labels = crate::tab::marker_labels(&markers, &strings.get_bookmark(), &strings.get_scene());
    let subs_on = st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible;

    sync_transport(
        app,
        &ui,
        st,
        marker_title(&markers, &labels, st.position),
        subs_on,
    );
    sync_side_panel(app, &ui);
    sync_chapters(app, &ui, st, &strings, &markers, labels);
    sync_settings_menu(&ui, st, &strings, subs_on);

    sync_history(app);
    apply_pending_scroll(app);
    sync_tree(app);

    set_model(
        &ui,
        AppWindow::get_segments,
        AppWindow::set_segments,
        segments(st.duration(), &markers),
    );
}

/// The seek bar's texts and switches: position, volume, subtitles, the window title.
fn sync_transport(
    app: &App,
    ui: &AppWindow,
    st: &PlayerState,
    chapter: Option<String>,
    subs_on: bool,
) {
    let duration = st.duration();
    ui.set_has_media(app.tab().loaded && !app.showing_home);

    ui.set_paused(st.paused || st.eof);
    ui.set_progress(if duration > 0.0 {
        (st.position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    });
    ui.set_time_text(format!("{} / {}", Clock(st.position), Clock(duration)).into());
    ui.set_chapter_title(chapter.unwrap_or_default().into());
    ui.set_volume(st.volume as f32);
    ui.set_muted(st.muted);
    ui.set_has_subtitles(st.tracks_of(TrackKind::Subtitle).next().is_some());
    ui.set_subtitles_on(subs_on);
    // Window title follows the visible tab (Home shows just "vuna").
    let title = if app.showing_home || !app.tab().loaded {
        String::new()
    } else {
        app.tab().label()
    };
    if ui.get_media_title() != title.as_str() {
        ui.set_media_title(title.into());
    }
}

/// A hash of whatever `parts` feeds it, to tell whether anything changed since last time.
fn sig(parts: impl FnOnce(&mut std::hash::DefaultHasher)) -> u64 {
    use std::hash::Hasher;
    let mut h = std::hash::DefaultHasher::new();
    parts(&mut h);
    h.finish()
}

/// The Slint image of the picture at `path`, loaded once and kept.
fn cached_image(images: &mut ImageCache, path: &Path) -> Option<slint::Image> {
    if let Some(img) = images.get(path) {
        return Some(img.clone());
    }
    let img = slint::Image::load_from_path(path).ok()?;
    images.insert(path.to_path_buf(), img.clone());
    Some(img)
}

/// "Continue 12:34" (in the UI's language).
fn resume_text(strings: &Strings<'_>, at: f64) -> String {
    format!("{} {}", strings.get_resume_from(), Clock(at))
}

/// "12 videos".
fn count_text(n: impl std::fmt::Display, unit: &slint::SharedString) -> String {
    format!("{n} {unit}")
}

/// Side panel: the folder's files and the queue, and the panel's title and switches.
fn sync_side_panel(app: &App, ui: &AppWindow) {
    // Rebuilt only when they changed (a sync runs up to 30 times a second while playing; a
    // folder can hold a thousand files).
    let (files, current) = app.siblings();
    let panel_sig = sig(|h| {
        // The whole list, not just its ends: dragging rows changes only the order (D-060).
        files.hash(h);
        current.hash(h);
        app.sibling_thumbs.lock().unwrap().len().hash(h);
        app.queue.hash(h);
    });
    if panel_sig != app.panel_sig.get() {
        app.panel_sig.set(panel_sig);
        let infos = app.sibling_thumbs.lock().unwrap();
        let mut images = app.thumb_images.borrow_mut();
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
                ..RecentItem::default()
            })
            .collect();
        set_model(
            ui,
            AppWindow::get_library_queue,
            AppWindow::set_library_queue,
            queue_cards,
        );
        set_model(
            ui,
            AppWindow::get_panel_files,
            AppWindow::set_panel_files,
            items,
        );
        // The queue panel closes once the last queued video has started.
        if queued.is_empty() && ui.get_panel_tab() == 2 && ui.get_panel_open() {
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
    if reveal_sig != app.reveal_sig.get() {
        app.reveal_sig.set(reveal_sig);
        ui.set_panel_current(current.map_or(-1, |i| i as i32));
        // A drag the user just dropped moves rows, not the list under the pointer.
        if !app.reveal_quiet.get() {
            ui.set_panel_reveal(ui.get_panel_reveal().wrapping_add(1));
        }
    }
    // The panel's title: the playlist the video was started from, else its folder.
    let in_playlist = app.panel_in_playlist();
    let folder_name = match &app.tab().context {
        Some(ctx) if in_playlist => ctx.name.clone(),
        _ => app
            .current_path()
            .and_then(|p| p.parent().map(crate::folder::file_name))
            .unwrap_or_default(),
    };
    ui.set_folder_name(folder_name.into());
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

/// The index of the marker that contains `t` seconds.
fn current_marker(markers: &[Marker], t: f64) -> Option<usize> {
    markers.iter().rposition(|m| m.time <= t + 1e-3)
}

/// Title of the chapter or bookmark containing `t` seconds.
fn marker_title(markers: &[Marker], labels: &[String], t: f64) -> Option<String> {
    let i = current_marker(markers, t)?;
    Some(labels[i].clone()).filter(|l| !l.is_empty())
}

/// Side panel: the chapter list (with the start frames made in the background) and the scene
/// scan's progress.
fn sync_chapters(
    app: &App,
    ui: &AppWindow,
    st: &PlayerState,
    strings: &Strings<'_>,
    markers: &[Marker],
    labels: Vec<String>,
) {
    // Start frames: made in the background, rows on screen first, only while the list is open.
    let times: Vec<f64> = markers.iter().map(|m| m.time).collect();
    let listed = ui.get_panel_open() && ui.get_panel_tab() == 1 && !app.showing_home;
    let order = listed.then(|| {
        let first = (ui.get_panel_first_row().max(0) as usize).min(times.len());
        let last = (ui.get_panel_last_row().max(0) as usize).min(times.len().saturating_sub(1));
        // The rows in sight, then the rest downwards, then what lies above.
        (first..=last.max(first))
            .chain(last + 1..times.len())
            .chain(0..first)
            .filter(|i| *i < times.len())
            .collect::<Vec<usize>>()
    });
    let frames = app.tab().chapter_frames(&times, order.as_deref());
    let playing_at = current_marker(markers, st.position);
    let chapters: Vec<PanelItem> = markers
        .iter()
        .zip(labels)
        .zip(frames)
        .enumerate()
        .map(|(i, ((m, label), frame))| PanelItem {
            id: m.bookmark.map(|b| b.to_string()).unwrap_or_default().into(),
            title: label.into(),
            detail: Clock(m.time).to_string().into(),
            current: Some(i) == playing_at,
            bookmark: m.bookmark.is_some(),
            scene: m.scene,
            mine: m.mine,
            favorite: m.favorite,
            editable: m.bookmark.is_some(),
            removable: m.bookmark.is_some(),
            frame: true,
            thumb: frame.unwrap_or_default(),
            ..PanelItem::default()
        })
        .collect();
    set_model(
        ui,
        AppWindow::get_panel_chapters,
        AppWindow::set_panel_chapters,
        chapters,
    );

    // Scene scan progress in the chapter panel
    let status = app.scene_status(&strings.get_scanning(), &strings.get_scenes_found());
    if ui.get_scene_status() != status.as_str() {
        ui.set_scene_status(status.into());
    }
    ui.set_scenes_done(app.tab().scenes_done);
}

/// The settings menu: speed, audio and subtitle tracks.
fn sync_settings_menu(ui: &AppWindow, st: &PlayerState, strings: &Strings<'_>, subs_on: bool) {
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
        ui,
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
        ui,
        AppWindow::get_audio_items,
        AppWindow::set_audio_items,
        audio_items,
    );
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
        ui,
        AppWindow::get_subtitle_items,
        AppWindow::set_subtitle_items,
        subtitle_items,
    );
}

/// Extra time a closed tab's row stays after its animation, so it is gone for sure (a row
/// removed while still a pixel wide would make its neighbours jump).
const TAB_REMOVE_SLACK: Duration = Duration::from_millis(60);

/// The title bar's tabs. Rows are matched by tab id rather than position: a closed tab keeps
/// its row (`closing`) while it shrinks away and its neighbours slide into the gap, and only
/// then is the row removed. `set_model` would instead relabel the rows after it and drop the
/// last one, animating the wrong tab.
fn sync_tabs(app: &App) {
    use slint::Model;
    let ui = app.ui();
    let rows: Vec<TabItem> = app
        .strip_entries()
        .into_iter()
        .map(|e| TabItem {
            id: e.id as i32,
            title: e.title.into(),
            active: e.active,
            closing: false,
            kind: e.kind,
            closable: e.closable,
            playing: e.playing,
            muted: e.muted,
        })
        .collect();
    let count = rows.len() as i32;
    let current = ui.get_tab_items();
    let Some(model) = current.as_any().downcast_ref::<VecModel<TabItem>>() else {
        ui.set_tab_items(ModelRc::new(VecModel::from(rows)));
        ui.set_tab_count(count);
        return;
    };
    let closed = reconcile_tabs(model, rows);
    if ui.get_tab_count() != count {
        ui.set_tab_count(count);
    }
    let active_row = model
        .iter()
        .position(|r| r.active && !r.closing)
        .map_or(-1, |i| i as i32);
    if ui.get_tab_active_row() != active_row {
        ui.set_tab_active_row(active_row);
    }
    if closed.is_empty() {
        return;
    }
    let motion = Duration::from_millis(ui.global::<Theme>().get_tab_motion().max(0) as u64);
    let weak = ui.as_weak();
    let pointer = app.pointer.clone();
    slint::Timer::single_shot(motion + TAB_REMOVE_SLACK, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let current = ui.get_tab_items();
        if let Some(model) = current.as_any().downcast_ref::<VecModel<TabItem>>() {
            for id in closed {
                remove_closed_tab(model, id);
            }
        }
        // The tabs slid under a pointer that didn't move; Slint only updates hover on pointer
        // events. Replay the pointer's position so the tab now under it shows its close button
        // (closing tabs in a row with the pointer, like in Chrome).
        if let Some(position) = pointer.get() {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        }
    });
}

/// Brings the strip's rows up to `rows` (the open tabs, in order). Rows whose tab is gone are
/// marked `closing` in place; the ids of newly closing rows are returned so the caller can
/// remove them once they have shrunk away. New tabs are inserted where they belong.
fn reconcile_tabs(model: &VecModel<TabItem>, rows: Vec<TabItem>) -> Vec<i32> {
    use slint::Model;
    let mut closed = Vec::new();
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else {
            continue;
        };
        if !row.closing && !rows.iter().any(|r| r.id == row.id) {
            row.closing = true;
            closed.push(row.id);
            model.set_row_data(i, row);
        }
    }
    // Live rows (never the closing ones: an emptied tab can be reused under the same id while
    // its old row is still shrinking) are updated in place, in order.
    let live_at = |id: i32| {
        (0..model.row_count())
            .find(|&i| model.row_data(i).is_some_and(|r| !r.closing && r.id == id))
    };
    let mut at = 0;
    for row in rows {
        match live_at(row.id) {
            Some(i) if i >= at => {
                if model.row_data(i).as_ref() != Some(&row) {
                    model.set_row_data(i, row);
                }
                at = i + 1;
            }
            // Out of order (tabs don't move today): move the row to its place.
            Some(i) => {
                model.remove(i);
                model.insert(at - 1, row);
            }
            None => {
                model.insert(at, row);
                at += 1;
            }
        }
    }
    closed
}

/// Drops a closed tab's row once it has finished shrinking.
fn remove_closed_tab(model: &VecModel<TabItem>, id: i32) {
    use slint::Model;
    if let Some(i) =
        (0..model.row_count()).find(|&i| model.row_data(i).is_some_and(|r| r.closing && r.id == id))
    {
        model.remove(i);
    }
}

/// Where a chapter or bookmark starts on the seek bar.
#[derive(Default)]
struct SegmentStart {
    /// 0..1 of the video's length.
    at: f64,
    bookmark: bool,
    mine: bool,
    favorite: bool,
}

/// One segment per chapter or bookmark; a single full-length segment when there are none.
fn segments(duration: f64, markers: &[Marker]) -> Vec<Segment> {
    let full = || {
        vec![Segment {
            end: 1.0,
            ..Segment::default()
        }]
    };
    if duration <= 0.0 {
        return full();
    }
    let mut starts: Vec<SegmentStart> = markers
        .iter()
        .map(|m| SegmentStart {
            at: (m.time / duration).clamp(0.0, 1.0),
            bookmark: m.bookmark.is_some(),
            mine: m.mine,
            favorite: m.favorite,
        })
        .filter(|s| s.at < 1.0)
        .collect();
    // Of markers at the same spot, keep the first but let a mark of the user's own win.
    starts.dedup_by(|a, b| {
        let same = (a.at - b.at).abs() < 1e-4;
        if same {
            b.bookmark |= a.bookmark;
            b.mine |= a.mine;
            b.favorite |= a.favorite;
        }
        same
    });
    if starts.first().is_none_or(|s| s.at > 0.0) {
        starts.insert(0, SegmentStart::default());
    }
    if starts.len() < 2 {
        return full();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, s)| Segment {
            start: s.at as f32,
            end: starts.get(i + 1).map(|n| n.at).unwrap_or(1.0) as f32,
            bookmark: s.bookmark,
            mine: s.mine,
            favorite: s.favorite,
        })
        .collect()
}

/// Title of the chapter or bookmark containing `t` seconds.
pub fn marker_at(app: &App, t: f64) -> Option<String> {
    let ui = app.ui();
    let strings = ui.global::<Strings>();
    let markers = app.tab().markers();
    let labels = crate::tab::marker_labels(&markers, &strings.get_bookmark(), &strings.get_scene());
    marker_title(&markers, &labels, t)
}

/// A browse tab that comes to the front gets its scroll position back, once the data of its
/// page is in the window (before that the page is too short to scroll to it).
fn apply_pending_scroll(app: &App) {
    let Some(y) = app.pending_scroll.get() else {
        return;
    };
    if !app.showing_home {
        return;
    }
    let loaded = app.home.lock().unwrap().page == app.page
        && app.home_applied_page.borrow().as_ref() == Some(&app.page);
    if !loaded && app.library.is_some() {
        return;
    }
    app.pending_scroll.set(None);
    let ui = app.ui();
    // The start view clamps it to the page's height (and again once its content is laid out).
    ui.set_home_restore_y(y);
    ui.set_home_restore_serial(ui.get_home_restore_serial() + 1);
}

/// The cards of the page being shown (Home's rows, folder sections, a list page's videos).
struct Cards {
    recent: Vec<RecentItem>,
    next_up: Vec<RecentItem>,
    folders: Vec<crate::FolderSection>,
    page_videos: Vec<RecentItem>,
    /// A folder page's videos marked not interested: the tail of the list (see
    /// `home::folder_videos`), folded away at the bottom.
    page_hidden: i32,
}

/// What the page is, for the window: its number in the UI, its title, whether its folder is
/// one of the sidebar's.
struct PageIdentity {
    page: i32,
    title: String,
    saved_here: bool,
}

/// Everything `sync_history` puts in the window when the data changed.
struct PageModels {
    cards: Cards,
    page_folders: Vec<crate::FolderTile>,
    playlist_tiles: Vec<crate::PlaylistTile>,
    identity: PageIdentity,
    crumbs: Vec<crate::Crumb>,
    suggested: Vec<slint::SharedString>,
    favorites_total: i32,
    /// The page's own lists are for the page being shown.
    loaded: bool,
    page_changed: bool,
}

/// Home pages: recent cards, folder sections, the sidebar's saved folders, History/folder page.
fn sync_history(app: &App) {
    let ui = app.ui();
    let strings = ui.global::<Strings>();
    let home = app.home.lock().unwrap();
    // Another page (also another folder) is rebuilt at once, before its data has arrived.
    let page_changed = app.home_applied_page.borrow().as_ref() != Some(&app.page);
    // Fade the content in when the page's identity changes: kind and location, in this tab.
    // Search results keep one identity while the text or filter changes (D-063).
    let fade_key = match &app.page {
        Page::Search(..) => format!("{}:search", app.active_browse),
        other => format!("{}:{:?}", app.active_browse, other),
    };
    if *app.page_fade_key.borrow() != fade_key {
        *app.page_fade_key.borrow_mut() = fade_key;
        ui.set_home_fade_serial(ui.get_home_fade_serial() + 1);
    }
    // Whether the page's own lists are for the page being shown yet. While typing, the
    // results of the previous text stay up until the new ones arrive (no flicker).
    let loaded = home.page == app.page
        || (matches!(home.page, Page::Search(..)) && matches!(app.page, Page::Search(..)));
    // The folder page's order: outside the version check, so a chip lights up at once.
    let sort = crate::home::FolderSort::ALL
        .iter()
        .position(|s| *s == app.folder_sort())
        .unwrap_or(0) as i32;
    if ui.get_folder_sort() != sort {
        ui.set_folder_sort(sort);
    }
    // Sidebar playlists: outside the version check, the highlight follows Home/playing.
    let playlists: Vec<crate::SidebarPlaylist> = home
        .playlists
        .iter()
        .map(|p| crate::SidebarPlaylist {
            name: p.name.as_str().into(),
            count: p.count as i32,
            active: app.showing_home && app.page == Page::Playlist(p.id),
        })
        .collect();
    set_model(
        &ui,
        AppWindow::get_sidebar_playlists,
        AppWindow::set_sidebar_playlists,
        playlists,
    );
    if home.version == app.home_applied.get() && home.version != 0 && !page_changed {
        return;
    }
    app.home_applied.set(home.version);
    *app.home_applied_page.borrow_mut() = Some(app.page.clone());
    let mut images = app.thumb_images.borrow_mut();
    let cards = build_cards(app, &home, &strings, loaded, &mut images);
    let (page_folders, playlist_tiles) = build_page_tiles(&home, &strings, loaded, &mut images);
    drop(images);
    let identity = page_identity(app, &home);
    let suggested = home
        .suggested
        .iter()
        .map(|(_, n)| n.as_str().into())
        .collect();
    let search_summary = home.search.clone();
    let favorites_total = home.favorites_total as i32;
    drop(home);
    // The results page's conditions (D-059).
    app.sync_filters(&search_summary);
    write_page_models(
        &ui,
        PageModels {
            cards,
            page_folders,
            playlist_tiles,
            identity,
            crumbs: crumb_items(&app.crumbs()),
            suggested,
            favorites_total,
            loaded,
            page_changed,
        },
    );
}

/// The card of `e`, with `detail` as its second line.
fn card(images: &mut ImageCache, e: &VideoEntry, detail: String) -> RecentItem {
    let thumb = e.thumbnail.as_deref().and_then(|p| cached_image(images, p));
    RecentItem {
        title: e.title.as_str().into(),
        detail: detail.into(),
        progress: e.progress,
        has_thumb: thumb.is_some(),
        thumb: thumb.unwrap_or_default(),
        duration: e
            .duration
            .map(|d| Clock(d).to_string())
            .unwrap_or_default()
            .into(),
        dimmed: e.not_interested,
        copies: e.copies as i32,
    }
}

fn build_cards(
    app: &App,
    home: &HomeData,
    strings: &Strings<'_>,
    loaded: bool,
    images: &mut ImageCache,
) -> Cards {
    let resume_detail = |e: &VideoEntry| match e.resume {
        Some(t) => resume_text(strings, t),
        None => e.folder.clone(),
    };
    let recent: Vec<RecentItem> = home
        .recent
        .iter()
        .map(|e| card(images, e, resume_detail(e)))
        .collect();
    // The next episode says which series it is (the folder), not where it was left off.
    let next_up: Vec<RecentItem> = home
        .next_up
        .iter()
        .map(|e| card(images, e, e.folder.clone()))
        .collect();
    let videos_unit = strings.get_videos_unit();
    let folders: Vec<crate::FolderSection> = home
        .folders
        .iter()
        .map(|f| crate::FolderSection {
            name: f.name.as_str().into(),
            count: count_text(f.total, &videos_unit).into(),
            items: ModelRc::new(VecModel::from(
                f.videos
                    .iter()
                    .map(|e| {
                        let d = e.resume.map(|t| resume_text(strings, t));
                        card(images, e, d.unwrap_or_default())
                    })
                    .collect::<Vec<_>>(),
            )),
            has_more: f.total > f.videos.len(),
        })
        .collect();
    let page_hidden = match app.page {
        Page::Folder(_) if loaded => home.page_videos.iter().filter(|e| e.not_interested).count(),
        _ => 0,
    } as i32;
    let page_videos: Vec<RecentItem> = home
        .page_videos
        .iter()
        .filter(|_| loaded)
        .map(|e| {
            let d = match (&app.page, e.resume) {
                // Search results say where each one is (and where it was left off).
                (Page::Search(..), Some(t)) => {
                    format!("{} · {}", e.folder, resume_text(strings, t))
                }
                (Page::Search(..), None) => e.folder.clone(),
                (_, Some(t)) => resume_text(strings, t),
                (Page::History | Page::Favorites | Page::Playlist(_) | Page::Library, None) => {
                    e.folder.clone()
                }
                _ => String::new(),
            };
            card(images, e, d)
        })
        .collect();
    Cards {
        recent,
        next_up,
        folders,
        page_videos,
        page_hidden,
    }
}

/// A folder page's subfolder tiles, and the Library page's playlist tiles with their covers.
fn build_page_tiles(
    home: &HomeData,
    strings: &Strings<'_>,
    loaded: bool,
    images: &mut ImageCache,
) -> (Vec<crate::FolderTile>, Vec<crate::PlaylistTile>) {
    let (videos_unit, folders_unit) = (strings.get_videos_unit(), strings.get_folders_unit());
    let page_folders: Vec<crate::FolderTile> = home
        .page_folders
        .iter()
        .filter(|_| loaded)
        .map(|f| {
            let cover = f.cover.as_ref().map(|e| card(images, e, String::new()));
            let (badge, detail) = match (f.videos, f.folders) {
                (0, 0) => (String::new(), strings.get_empty_folder().to_string()),
                (0, n) => (count_text(n, &folders_unit), String::new()),
                (v, 0) => (count_text(v, &videos_unit), String::new()),
                (v, n) => (count_text(v, &videos_unit), count_text(n, &folders_unit)),
            };
            crate::FolderTile {
                name: f.name.as_str().into(),
                badge: badge.into(),
                detail: detail.into(),
                has_thumb: cover.as_ref().is_some_and(|c| c.has_thumb),
                thumb: cover.map(|c| c.thumb).unwrap_or_default(),
            }
        })
        .collect();
    let covers: Vec<Vec<RecentItem>> = home
        .playlist_covers
        .iter()
        .map(|c| c.iter().map(|e| card(images, e, String::new())).collect())
        .collect();
    let tiles: Vec<crate::PlaylistTile> = home
        .playlists
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let shown = covers.get(i).map(Vec::as_slice).unwrap_or_default();
            let thumb = |n: usize| {
                shown
                    .get(n)
                    .filter(|c| c.has_thumb)
                    .map(|c| c.thumb.clone())
            };
            crate::PlaylistTile {
                name: p.name.as_str().into(),
                count: if p.count == 0 {
                    Default::default()
                } else {
                    count_text(p.count, &videos_unit).into()
                },
                // Sheets behind the cover: one per further video (two at most); an empty
                // playlist keeps two blank ones so it still reads as a playlist.
                sheets: if p.count == 0 {
                    2
                } else {
                    (p.count - 1).min(2) as i32
                },
                has_thumb: thumb(0).is_some(),
                thumb: thumb(0).unwrap_or_default(),
                has_thumb2: thumb(1).is_some(),
                thumb2: thumb(1).unwrap_or_default(),
                has_thumb3: thumb(2).is_some(),
                thumb3: thumb(2).unwrap_or_default(),
            }
        })
        .collect();
    (page_folders, tiles)
}

fn page_identity(app: &App, home: &HomeData) -> PageIdentity {
    let (page, title, saved_here) = match &app.page {
        Page::Home => (0, String::new(), false),
        Page::History => (1, String::new(), false),
        Page::Folder(dir) => (
            2,
            crate::folder::file_name(dir),
            home.saved.iter().any(|(p, _)| dir.starts_with(p)),
        ),
        Page::Favorites => (3, String::new(), false),
        Page::Playlist(id) => (
            4,
            home.playlists
                .iter()
                .find(|p| p.id == *id)
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            false,
        ),
        Page::Library => (5, String::new(), false),
        Page::Duplicates => (7, String::new(), false),
        // The text the results on screen are for (see `loaded`).
        Page::Search(query, _) => match &home.page {
            Page::Search(shown, _) => (6, shown.clone(), false),
            _ => (6, query.clone(), false),
        },
    };
    PageIdentity {
        page,
        title,
        saved_here,
    }
}

fn write_page_models(ui: &AppWindow, m: PageModels) {
    let PageModels {
        cards,
        page_folders,
        playlist_tiles,
        identity,
        crumbs,
        suggested,
        favorites_total,
        loaded,
        page_changed,
    } = m;
    set_model(
        ui,
        AppWindow::get_recent_items,
        AppWindow::set_recent_items,
        cards.recent,
    );
    set_model(
        ui,
        AppWindow::get_next_up_items,
        AppWindow::set_next_up_items,
        cards.next_up,
    );
    set_model(
        ui,
        AppWindow::get_page_videos,
        AppWindow::set_page_videos,
        cards.page_videos,
    );
    set_model(
        ui,
        AppWindow::get_page_folders,
        AppWindow::set_page_folders,
        page_folders,
    );
    set_model(
        ui,
        AppWindow::get_page_crumbs,
        AppWindow::set_page_crumbs,
        crumbs,
    );
    ui.set_page_loading(!loaded);
    ui.set_page_hidden(cards.page_hidden);
    // The folded row starts closed on every page.
    if page_changed {
        ui.set_page_hidden_open(false);
    }
    set_model(
        ui,
        AppWindow::get_library_playlists,
        AppWindow::set_library_playlists,
        playlist_tiles,
    );
    ui.set_favorites_total(favorites_total);

    // Folder sections hold nested models, which don't compare by value: replace when the
    // section count or names change, or when thumbnails arrive (cheap: a few rows).
    ui.set_home_folders(ModelRc::new(VecModel::from(cards.folders)));
    if ui.get_home_page() != identity.page {
        ui.set_home_page(identity.page);
    }
    if ui.get_home_page_title() != identity.title.as_str() {
        ui.set_home_page_title(identity.title.into());
    }
    ui.set_page_folder_saved(identity.saved_here);
    set_model(
        ui,
        AppWindow::get_suggested_folders,
        AppWindow::set_suggested_folders,
        suggested,
    );
}

/// Breadcrumb steps for the UI. A deep path keeps its first step and the last two, with "…"
/// in between (standing for, and opening, the step just above the last two).
fn crumb_items(crumbs: &[std::path::PathBuf]) -> Vec<crate::Crumb> {
    let step = |i: usize| crate::Crumb {
        name: crate::folder::file_name(&crumbs[i]).into(),
        index: i as i32,
    };
    let n = crumbs.len();
    if n <= 4 {
        return (0..n).map(step).collect();
    }
    vec![
        step(0),
        crate::Crumb {
            name: "…".into(),
            index: (n - 3) as i32,
        },
        step(n - 2),
        step(n - 1),
    ]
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

/// Brings a list model up to `rows`, touching only the rows that changed. `sync` runs on every
/// position update; replacing the model would rebuild every row's elements, dropping a click
/// that straddles the rebuild and flickering hovers. Rows are updated in place for that reason,
/// and also because `slint::Image` never compares equal when empty, so a row holding one always
/// looks changed.
fn set_model<T: Clone + PartialEq + 'static>(
    ui: &AppWindow,
    get: fn(&AppWindow) -> ModelRc<T>,
    set: fn(&AppWindow, ModelRc<T>),
    rows: Vec<T>,
) {
    use slint::Model;
    let current = get(ui);
    let Some(model) = current.as_any().downcast_ref::<VecModel<T>>() else {
        set(ui, ModelRc::new(VecModel::from(rows)));
        return;
    };
    let len = rows.len();
    for (i, row) in rows.into_iter().enumerate() {
        if i >= model.row_count() {
            model.push(row);
        } else if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
    while model.row_count() > len {
        model.remove(model.row_count() - 1);
    }
}

/// Sidebar folder tree: saved folders and the subfolders of expanded ones, flattened.
fn sync_tree(app: &App) {
    let ui = app.ui();
    let saved = app.home.lock().unwrap().saved.clone();
    let children = app.tree_children.lock().unwrap();
    let current_dir = app
        .current_path()
        .filter(|_| ui.get_has_media())
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let mut rows: Vec<crate::SidebarFolder> = Vec::new();
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    fn walk(
        dir: &std::path::Path,
        name: String,
        depth: i32,
        app: &App,
        children: &std::collections::HashMap<std::path::PathBuf, Vec<std::path::PathBuf>>,
        rows: &mut Vec<crate::SidebarFolder>,
        paths: &mut Vec<std::path::PathBuf>,
    ) {
        let expanded = app.tree_expanded.contains(dir);
        let listed = children.get(dir);
        rows.push(crate::SidebarFolder {
            name: name.into(),
            active: false,
            depth,
            expanded,
            // Unknown until listed: show the chevron.
            has_children: listed.is_none_or(|c| !c.is_empty()),
        });
        paths.push(dir.to_path_buf());
        if expanded && let Some(subs) = listed {
            for sub in subs {
                walk(
                    sub,
                    crate::folder::file_name(sub),
                    depth + 1,
                    app,
                    children,
                    rows,
                    paths,
                );
            }
        }
    }
    for (dir, name) in &saved {
        walk(dir, name.clone(), 0, app, &children, &mut rows, &mut paths);
    }
    drop(children);
    // Highlight the folder being shown, or the deepest one shown in the tree that contains it
    // (a subfolder page, or a video, deeper than the tree is expanded).
    let target = match &app.page {
        Page::Folder(p) if app.showing_home => Some(p.clone()),
        _ if app.showing_home => None,
        _ => current_dir,
    };
    if let Some(target) = target
        && let Some(best) = paths
            .iter()
            .enumerate()
            .filter(|(_, p)| target.starts_with(p))
            .max_by_key(|(_, p)| p.components().count())
            .map(|(i, _)| i)
    {
        rows[best].active = true;
    }
    *app.tree_rows.borrow_mut() = paths;
    set_model(
        &ui,
        AppWindow::get_saved_folders,
        AppWindow::set_saved_folders,
        rows,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    fn tab(id: i32, active: bool) -> TabItem {
        TabItem {
            id,
            title: format!("tab {id}").into(),
            active,
            closing: false,
            kind: 0,
            closable: true,
            playing: false,
            muted: false,
        }
    }

    fn rows(model: &VecModel<TabItem>) -> Vec<(i32, bool)> {
        model.iter().map(|r| (r.id, r.closing)).collect()
    }

    #[test]
    fn closing_a_middle_tab_marks_that_row() {
        let model = VecModel::from(vec![tab(1, false), tab(2, true), tab(3, false)]);
        let closed = reconcile_tabs(&model, vec![tab(1, false), tab(3, true)]);
        assert_eq!(closed, vec![2]);
        assert_eq!(rows(&model), vec![(1, false), (2, true), (3, false)]);
        assert!(model.row_data(2).unwrap().active);
        // Syncing again changes nothing and closes nothing new.
        let closed = reconcile_tabs(&model, vec![tab(1, false), tab(3, true)]);
        assert!(closed.is_empty());
        assert_eq!(rows(&model), vec![(1, false), (2, true), (3, false)]);
        remove_closed_tab(&model, 2);
        assert_eq!(rows(&model), vec![(1, false), (3, false)]);
    }

    #[test]
    fn new_tabs_are_inserted_in_order() {
        let model = VecModel::from(vec![tab(1, true)]);
        reconcile_tabs(&model, vec![tab(1, false), tab(4, true)]);
        reconcile_tabs(&model, vec![tab(5, true), tab(1, false), tab(4, false)]);
        assert_eq!(rows(&model), vec![(5, false), (1, false), (4, false)]);
    }

    #[test]
    fn a_reused_id_gets_a_new_row_while_the_old_one_shrinks() {
        // The last tab is closed (its row shrinks away) and, before the row is gone, a video
        // opens in the same, emptied tab.
        let model = VecModel::from(vec![tab(1, true)]);
        assert_eq!(reconcile_tabs(&model, vec![]), vec![1]);
        assert!(reconcile_tabs(&model, vec![tab(1, true)]).is_empty());
        assert_eq!(rows(&model), vec![(1, false), (1, true)]);
        remove_closed_tab(&model, 1);
        assert_eq!(rows(&model), vec![(1, false)]);
    }

    #[test]
    fn rows_out_of_order_are_moved() {
        let model = VecModel::from(vec![tab(1, false), tab(2, false), tab(3, true)]);
        reconcile_tabs(&model, vec![tab(3, true), tab(1, false), tab(2, false)]);
        assert_eq!(rows(&model), vec![(3, false), (1, false), (2, false)]);
    }

    fn marker(time: f64, bookmark: Option<i64>, mine: bool) -> Marker {
        Marker {
            time,
            title: None,
            bookmark,
            scene: false,
            mine,
            favorite: false,
        }
    }

    #[test]
    fn segments_start_at_zero_and_merge_markers_at_one_spot() {
        // No markers, or none inside the video: one full segment.
        assert_eq!(segments(100.0, &[]).len(), 1);
        assert_eq!(segments(0.0, &[marker(10.0, None, false)]).len(), 1);
        // A chapter at 50 s and, at the same spot, the user's own bookmark: two segments, the
        // second one taking the bookmark's marks.
        let segs = segments(
            100.0,
            &[marker(50.0, None, false), marker(50.0, Some(7), true)],
        );
        assert_eq!(segs.len(), 2);
        assert_eq!((segs[0].start, segs[0].end), (0.0, 0.5));
        assert_eq!((segs[1].start, segs[1].end), (0.5, 1.0));
        assert!(segs[1].bookmark && segs[1].mine && !segs[0].bookmark);
    }

    #[test]
    fn the_marker_in_effect_is_the_last_one_started() {
        let markers = [marker(0.0, None, false), marker(30.0, None, false)];
        assert_eq!(current_marker(&markers, 10.0), Some(0));
        assert_eq!(current_marker(&markers, 30.0), Some(1));
        let labels = vec!["a".to_string(), String::new()];
        assert_eq!(marker_title(&markers, &labels, 5.0).as_deref(), Some("a"));
        // An empty label is no title.
        assert_eq!(marker_title(&markers, &labels, 45.0), None);
    }
}
