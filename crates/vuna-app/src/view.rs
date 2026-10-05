//! Copies `PlayerState` into the window's properties.
//!
//! The chapter list, the settings menu and the side panel are in [`panel`], the Home pages and
//! the sidebar in [`home_page`], the Devices section in [`devices`] and the title bar's tabs in
//! [`tabs`].

pub(crate) mod devices;
mod home_page;
mod panel;
pub(crate) mod photo_grid;
pub(crate) mod return_focus;
pub(crate) mod tabs;
mod tracks;

use crate::app::App;
use crate::tab::Marker;
use crate::{AppWindow, Segment, Strings};
use slint::ComponentHandle;
use slint::{ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use vuna_core::{Clock, PlayerState, TrackKind};

/// Slint images made from files, kept so a list rebuilt from the same thumbnails doesn't
/// decode them again. A bounded one (about half a megabyte each): a machine short of memory
/// keeps fewer, see `budget`.
pub struct ImageCache(crate::photo::thumbs::Lru<slint::Image>);

/// Pictures kept at most, on a machine with room.
const IMAGE_CACHE_FULL: usize = 320;
/// And at the least: a Home page and a screenful of a folder.
const IMAGE_CACHE_MIN: usize = 64;

impl ImageCache {
    pub fn get(&mut self, path: &Path) -> Option<&slint::Image> {
        self.0.get(path)
    }

    pub fn insert(&mut self, path: PathBuf, image: slint::Image) {
        self.0.insert(path, image);
    }
}

impl Default for ImageCache {
    fn default() -> Self {
        ImageCache(crate::photo::thumbs::Lru::new(crate::budget::scaled_here(
            IMAGE_CACHE_FULL,
            IMAGE_CACHE_MIN,
        )))
    }
}

/// What the view remembers between syncs: what it last showed, so it only redoes what changed.
#[derive(Default)]
pub struct Cache {
    /// What the side panel's file and queue rows were last built from.
    pub panel_sig: Cell<u64>,
    /// Hash of the same-folder list and the playing video, for scrolling the panel to it.
    pub reveal_sig: Cell<u64>,
    /// When the user asked the side panel for a shuffle: the next list that is the same videos
    /// in another order fades in from the top instead of switching at once.
    pub shuffle_cue: Cell<Option<std::time::Instant>>,
    /// Set while the user's own drag-and-drop reorder is applied: the list must not jump.
    pub reveal_quiet: Cell<bool>,
    /// Home data version last pushed to the UI, and the page it was pushed for.
    pub home_applied: Cell<u64>,
    pub home_applied_page: RefCell<Option<crate::home::Page>>,
    /// Identity of the page last shown, to fade the content when it changes (D-063).
    pub page_fade_key: RefCell<String>,
    /// Where the window was last looking (tab, page and folder): when it changes, the popup menus
    /// that were open go away.
    pub popup_key: RefCell<String>,
    /// Paths of the rows currently shown in the sidebar tree (index = row).
    pub tree_rows: RefCell<Vec<PathBuf>>,
    /// Volumes of the rows currently shown in the sidebar's Devices section (index = row).
    pub device_rows: RefCell<Vec<vuna_volumes::VolumeId>>,
    /// Decoded Home thumbnails, so a sync doesn't reload PNGs.
    pub thumb_images: RefCell<ImageCache>,
    /// A scroll position to give the page once its data is in (see `home_page::apply_pending_scroll`).
    pub pending_scroll: Cell<Option<f32>>,
    /// The video that was playing when its tab gave way to a folder page: the card to mark when
    /// the page is back, and when the layout is settled enough to look for it (see
    /// `return_focus`).
    pub return_focus: RefCell<Option<PathBuf>>,
    pub return_focus_at: Cell<Option<std::time::Instant>>,
    /// The pictures of the photo cards and where they go (see `photo_grid`).
    pub photos: RefCell<photo_grid::PhotoView>,
}

pub fn sync(app: &App) {
    let ui = app.ui();
    let st = app.state();
    let strings = ui.global::<Strings>();

    app.drop_stale_inline_rename();
    tabs::sync_tabs(app);

    // Chapters: the time text, the chapter list and the seek bar all read them.
    let markers = app.tab().markers();
    let labels = crate::tab::marker_labels(&markers, &strings.get_chapter());
    let subs_on = st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible;

    sync_transport(
        app,
        &ui,
        st,
        marker_title(&markers, &labels, st.position),
        subs_on,
    );
    panel::sync_side_panel(app, &ui);
    panel::sync_chapters(app, &ui, st, &strings, &markers, labels);
    panel::sync_settings_menu(&ui, st, &strings, subs_on);

    home_page::sync_history(app);
    photo_grid::sync_photos(app);
    home_page::apply_pending_scroll(app);
    return_focus::apply(app);
    home_page::sync_tree(app);
    devices::sync_devices(app);
    devices::sync_page_device(app);

    set_model(
        &ui,
        AppWindow::get_segments,
        AppWindow::set_segments,
        segments(st.duration(), &markers),
    );
    set_model(
        &ui,
        AppWindow::get_favorite_marks,
        AppWindow::set_favorite_marks,
        favorite_marks(st.duration(), &app.tab().favorite_scenes),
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
    ui.set_has_media(app.has_media());
    let (has_prev, has_next) = app.sibling_ends();
    let restarts =
        vuna_core::previous_press(app.state().position) == vuna_core::PreviousPress::Restart;
    ui.set_prev_restarts(restarts);
    ui.set_has_prev(has_prev || restarts);
    ui.set_has_next(has_next);
    ui.global::<crate::PhotoState>()
        .set_active(app.photo_mode());
    let (loop_a, loop_b) = app.tab().sync.ab.fractions(duration);
    ui.set_loop_a(loop_a.unwrap_or(-1.0));
    ui.set_loop_b(loop_b.unwrap_or(-1.0));
    let failure = ui.global::<crate::VideoFailure>();
    match &app.tab().failure {
        Some((path, kind)) => {
            failure.set_file_name(crate::folder::file_name(path).into());
            failure.set_kind(kind.code());
        }
        None => failure.set_kind(0),
    }

    ui.set_paused((st.paused && !app.tab().scrubbing_while_playing()) || st.eof);
    // A file that would not open shows no time: the numbers are the previous file's.
    let (position, duration) = if app.tab().failure.is_some() {
        (0.0, 0.0)
    } else {
        (st.position, duration)
    };
    ui.set_progress(if duration > 0.0 {
        (position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    });
    ui.set_time_text(format!("{} / {}", Clock(position), Clock(duration)).into());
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
pub(crate) fn cached_image(images: &mut ImageCache, path: &Path) -> Option<slint::Image> {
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

/// The index of the marker that contains `t` seconds.
fn current_marker(markers: &[Marker], t: f64) -> Option<usize> {
    markers.iter().rposition(|m| m.time <= t + 1e-3)
}

/// Title of the chapter containing `t` seconds.
fn marker_title(markers: &[Marker], labels: &[String], t: f64) -> Option<String> {
    let i = current_marker(markers, t)?;
    Some(labels[i].clone()).filter(|l| !l.is_empty())
}

/// One segment per chapter; a single full-length segment when there are fewer than two.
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
    // Chapters at one spot make one start; the first one is at 0:00 (see `chapter_markers`).
    let mut starts: Vec<f64> = markers
        .iter()
        .map(|m| (m.time / duration).clamp(0.0, 1.0))
        .filter(|at| *at < 1.0)
        .collect();
    starts.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    if starts.first().is_none_or(|at| *at > 0.0) {
        starts.insert(0, 0.0);
    }
    if starts.len() < 2 {
        return full();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &at)| Segment {
            start: at as f32,
            end: starts.get(i + 1).copied().unwrap_or(1.0) as f32,
        })
        .collect()
}

/// Where the favorite scenes are on the seek bar (0..1 of the video's length).
fn favorite_marks(duration: f64, favorites: &[vuna_core::FavoriteScene]) -> Vec<f32> {
    if duration <= 0.0 {
        return Vec::new();
    }
    favorites
        .iter()
        .map(|f| (f.time / duration).clamp(0.0, 1.0) as f32)
        .collect()
}

/// Title of the chapter containing `t` seconds.
pub fn marker_at(app: &App, t: f64) -> Option<String> {
    let ui = app.ui();
    let strings = ui.global::<Strings>();
    let markers = app.tab().markers();
    let labels = crate::tab::marker_labels(&markers, &strings.get_chapter());
    marker_title(&markers, &labels, t)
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
    match current.as_any().downcast_ref::<VecModel<T>>() {
        Some(model) => update_rows(model, rows),
        None => set(ui, ModelRc::new(VecModel::from(rows))),
    }
}

/// Things moved under a pointer that did not (tiles that glided, blocks built as the page
/// scrolled): Slint only looks at what is under the pointer when it moves, so what left it would
/// keep its hover. Replays where the pointer is, once the app is free again (what the pointer is
/// over may call into it).
pub(crate) fn replay_pointer(app: &App) {
    let (weak, pointer) = (app.ui.clone(), app.pointer.clone());
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if let (Some(ui), Some(position)) = (weak.upgrade(), pointer.get()) {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        }
    });
}

/// Makes `model` hold `rows`, pushing, replacing and removing only where they differ.
pub(crate) fn update_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    use slint::Model;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(time: f64, bookmark: Option<i64>, implicit: bool) -> Marker {
        Marker {
            time,
            title: None,
            bookmark,
            implicit,
        }
    }

    #[test]
    fn segments_start_at_zero_and_merge_chapters_at_one_spot() {
        // No chapters, or none inside the video: one full segment.
        assert_eq!(segments(100.0, &[]).len(), 1);
        assert_eq!(segments(0.0, &[marker(10.0, None, false)]).len(), 1);
        // The first chapter is at 0:00 (the implicit one is in the list): the first segment has
        // a chapter of its own, and two chapters at one spot are one segment.
        let segs = segments(
            100.0,
            &[
                marker(0.0, None, true),
                marker(50.0, None, false),
                marker(50.0, Some(7), false),
            ],
        );
        assert_eq!(segs.len(), 2);
        assert_eq!((segs[0].start, segs[0].end), (0.0, 0.5));
        assert_eq!((segs[1].start, segs[1].end), (0.5, 1.0));
        // A list that lacks the one at 0:00 still draws from the very start.
        let segs = segments(
            100.0,
            &[marker(30.0, None, false), marker(60.0, None, false)],
        );
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].start, 0.0);
    }

    #[test]
    fn favorite_scenes_are_marks_not_segments() {
        let f = |time| vuna_core::FavoriteScene {
            id: 1,
            media: vuna_core::MediaId::v1(1, 1),
            time,
            title: None,
            note: None,
            created_at: 0,
        };
        assert_eq!(favorite_marks(100.0, &[f(25.0), f(150.0)]), [0.25, 1.0]);
        assert!(favorite_marks(0.0, &[f(25.0)]).is_empty());
    }

    #[test]
    fn the_marker_in_effect_is_the_last_one_started() {
        let markers = [marker(0.0, None, true), marker(30.0, None, false)];
        assert_eq!(current_marker(&markers, 10.0), Some(0));
        assert_eq!(current_marker(&markers, 30.0), Some(1));
        let labels = vec!["a".to_string(), String::new()];
        assert_eq!(marker_title(&markers, &labels, 5.0).as_deref(), Some("a"));
        // An empty label is no title.
        assert_eq!(marker_title(&markers, &labels, 45.0), None);
    }
}
