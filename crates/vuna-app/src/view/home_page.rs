//! The Home pages (recent cards, folder sections, History, Favorites, Library, a folder, search
//! results) and the sidebar's playlists and folder tree.

use super::photo_grid::{self, PhotoView};
use super::{ImageCache, cached_image, count_text, resume_text, set_model, shuffle_fade};
use crate::app::App;
use crate::home::{HomeData, Page, VideoEntry};
use crate::photo::EntryKind;
use crate::sync::MutexExt;
use crate::{AppWindow, FolderSection, RecentItem, Strings};
use slint::ComponentHandle;
use slint::{ModelRc, VecModel};
use vuna_core::Clock;

/// A browse tab that comes to the front gets its scroll position back, once the data of its
/// page is in the window (before that the page is too short to scroll to it).
/// The Music page's lists come from its own worker, after the page's data: the position waits
/// for them too.
pub(crate) fn apply_pending_scroll(app: &App) {
    let Some(y) = app.view.pending_scroll.get() else {
        return;
    };
    if !app.showing_home {
        return;
    }
    let loaded = app.home.locked().page == app.page
        && app.view.home_applied_page.borrow().as_ref() == Some(&app.page)
        && (!app.page.is_music() || crate::music::page::ready(app));
    if !loaded && app.library.is_some() {
        return;
    }
    app.view.pending_scroll.set(None);
    let ui = app.ui();
    // The start view clamps it to the page's height (and again once its content is laid out).
    ui.set_home_restore_y(y);
    ui.set_home_restore_serial(ui.get_home_restore_serial() + 1);
}

/// The cards of the page being shown (Home's rows, folder sections, a list page's videos).
struct Cards {
    recent: Vec<RecentItem>,
    next_up: Vec<RecentItem>,
    /// Mix list suggestions, drawn like playlists: the word, the count and the first pictures.
    mixes: Vec<crate::PlaylistTile>,
    /// The suggestions were worked out (see `HomeData::mixes_ready`).
    mixes_ready: bool,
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
    /// The tag page's counts and related tags.
    tag_head: Option<crate::favorites::TagHead>,
}

/// Home pages: recent cards, folder sections, the sidebar's saved folders, History/folder page.
pub(super) fn sync_history(app: &App) {
    let ui = app.ui();
    let strings = ui.global::<Strings>();
    let mut home = app.home.locked();
    // Another page (also another folder) is rebuilt at once, before its data has arrived.
    let page_changed = app.view.home_applied_page.borrow().as_ref() != Some(&app.page);
    // Fade the content in when the page's identity changes: kind and location, in this tab.
    // Search results keep one identity while the text or filter changes (D-063).
    let fade_key = match &app.page {
        Page::Search(..) => format!("{}:search", app.active_browse),
        other => format!("{}:{:?}", app.active_browse, other),
    };
    // A menu or dropdown belongs to the place it was opened in: another tab, page or folder
    // closes it. Search results keep one identity while the text changes, as above.
    let place = format!(
        "{:?}:{}:{}",
        app.tab().id,
        app.showing_home,
        if matches!(app.page, Page::Search(..)) {
            "search".to_owned()
        } else {
            format!("{:?}", app.page)
        }
    );
    if *app.view.popup_key.borrow() != place {
        let first = app.view.popup_key.borrow().is_empty();
        *app.view.popup_key.borrow_mut() = place;
        if !first {
            ui.invoke_dismiss_popups();
        }
    }
    if *app.view.page_fade_key.borrow() != fade_key {
        *app.view.page_fade_key.borrow_mut() = fade_key;
        ui.set_home_fade_serial(ui.get_home_fade_serial() + 1);
    }
    // Whether the page's own lists are for the page being shown yet. While typing, the
    // results of the previous text stay up until the new ones arrive (no flicker).
    let loaded = home.page == app.page
        || (matches!(home.page, Page::Search(..)) && matches!(app.page, Page::Search(..)));
    // The folder page's order: outside the version check, so a chip lights up at once.
    let sort = crate::home::FolderSort::ALL
        .iter()
        .position(|s| *s == app.folder_sort_with(&home))
        .unwrap_or(0) as i32;
    if ui.get_folder_sort() != sort {
        ui.set_folder_sort(sort);
    }
    let base = crate::home::FolderSort::ALL
        .iter()
        .position(|s| *s == app.folder_base_sort_with(&home))
        .unwrap_or(0) as i32;
    if ui.get_folder_base_sort() != base {
        ui.set_folder_base_sort(base);
    }
    // Whether the list of the page is in a random order of its own (the chip is lit).
    let shuffled = app.list_shuffled();
    if ui.get_list_shuffled() != shuffled {
        ui.set_list_shuffled(shuffled);
    }
    let thumb_level = app.thumb_level();
    if ui.get_thumb_level() != thumb_level {
        ui.set_thumb_level(thumb_level);
    }
    // The kinds of media the page shows, for the chips: outside the version check too, so a chip
    // lights up at once (D-111). The chips are videos, photos and audio, each offered where
    // the folder holds it beside another kind; the number is the chip lit (3 for All).
    let kinds = app.media_kinds_with(&home);
    let present = app.folder_present(&home);
    let kinds_number = i32::from(kinds.chip_number());
    if ui.get_folder_kinds() != kinds_number {
        ui.set_folder_kinds(kinds_number);
    }
    let present_number = i32::from(present.bits());
    if ui.get_folder_present() != present_number {
        ui.set_folder_present(present_number);
    }
    let include = matches!(&app.page, Page::Folder(dir) if app.include_subfolders(dir));
    if ui.get_include_subfolders() != include {
        ui.set_include_subfolders(include);
    }
    let can_include = loaded
        && matches!(app.page, Page::Folder(_))
        && crate::home::include_toggle_visible(home.subfolders(), home.flat.is_some());
    if ui.get_can_include_subfolders() != can_include {
        ui.set_can_include_subfolders(can_include);
    }
    let library_photos = matches!(app.page, Page::Library) && kinds.has_images();
    if ui.get_library_photos() != library_photos {
        ui.set_library_photos(library_photos);
    }
    // A page that is not the one the pictures were for lets them go.
    if page_changed {
        app.view.list_fade.stop(&ui);
        app.view.list_cue.set(None);
        app.drop_photo_pictures();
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
    // A large folder page whose pictures and lengths come in one by one: only those cards
    // changed, so only those rows are written (see `HomeData::bump_rows`).
    if loaded
        && !page_changed
        && matches!(app.page, Page::Folder(_))
        && let Some(rows) = home
            .patch_since(app.view.home_applied.get())
            .map(<[usize]>::to_vec)
        && patch_cards(app, &home, &strings, &rows)
        && (!home.patch.tiles || patch_tiles(app, &home, &strings, library_photos))
    {
        app.view.home_applied.set(home.version);
        let relayout = home.patch.relayout;
        home.patch = crate::home::Patch {
            base: home.version,
            expected: home.version,
            ..Default::default()
        };
        if relayout {
            let hidden = home.page_videos.iter().filter(|e| e.not_interested).count();
            let items = photo_grid::layout_items(
                &home.page_videos,
                home.laid_out() - hidden,
                app.names_under(present),
            );
            // The layout asks for the page's data again (which cards are in view): not while it
            // is held here.
            drop(home);
            photo_grid::set_items(app, &ui, items);
            photo_grid::push_layout(app);
        }
        return;
    }
    if home.version == app.view.home_applied.get() && home.version != 0 && !page_changed {
        return;
    }
    app.view.home_applied.set(home.version);
    *app.view.home_applied_page.borrow_mut() = Some(app.page.clone());
    let rebuild_started = std::time::Instant::now();
    let mut images = app.view.thumb_images.borrow_mut();
    let mut photos = app.view.photos.borrow_mut();
    let cards = build_cards(app, &home, &strings, loaded, &mut images, &mut photos);
    let (page_folders, playlist_tiles) =
        build_page_tiles(&home, &strings, loaded, library_photos, &mut images);
    *app.view.tile_paths.borrow_mut() = if loaded {
        home.page_folders.iter().map(|f| f.path.clone()).collect()
    } else {
        Vec::new()
    };
    // The justified rows of the folder page: the cards to lay out (the ones folded away as "not
    // interested" are not in them), and where the photos' pictures go.
    let on_folder = loaded && matches!(app.page, Page::Folder(_));
    let justified = justified_page(app, &home, loaded);
    let shown = home.laid_out() - cards.page_hidden as usize;
    // The Library page's strip of favorites gets its photos' pictures like the grid does.
    let strip = loaded
        && matches!(app.page, Page::Library | Page::Favorites | Page::Search(..))
        && home.page_videos.iter().any(|e| e.kind == EntryKind::Photo);
    if strip {
        photos.set_rows(home.page_videos.iter());
    }
    let items = if justified {
        photos.set_rows(home.page_videos.iter());
        photo_grid::layout_items(&home.page_videos, shown, app.names_under(present))
    } else {
        Vec::new()
    };
    if page_changed {
        photos.section.reset();
    }
    drop(photos);
    drop(images);
    // Before the page's models change: the cards that went away fade out from copies.
    photo_grid::set_items(app, &ui, items);
    // The reading of the tree below the folder, for the page that lists it (D-132).
    let flat_info = home.flat.filter(|_| on_folder);
    let (home_stopped, home_looking) = (home.stopped, home.looking);
    let home_partial = home
        .partial
        .filter(|_| on_folder)
        .map(|_| home.page_videos.len());
    let photo_hint = match flat_info {
        None if on_folder => home.photo_hint as i32,
        _ => 0,
    };
    let (hidden_tiles, hidden_tiles_kind) = match flat_info {
        None if on_folder => (
            home.hidden_tiles as i32,
            home.hidden_tiles_kind.bits() as i32,
        ),
        _ => (0, 0),
    };
    let identity = page_identity(app, &home);
    if matches!(app.page, Page::VideoEdits) {
        crate::edit_host::sync_video_edits_page(app);
    } else {
        // An archive opened the archived edits for that visit only: another page puts back
        // what the user chose for the section.
        let open = app.prefs.borrow().video_edits_archive_open;
        let state = ui.global::<crate::VideoEditsState>();
        if state.get_archive_open() != open {
            state.set_archive_open(open);
        }
    }
    let suggested = home
        .suggested
        .iter()
        .map(|(_, n)| n.as_str().into())
        .collect();
    let search_summary = home.search.clone();
    let favorites_total = home.favorites_total as i32;
    let page_whole = match home.favorites_whole {
        Some(whole) if loaded && matches!(app.page, Page::Favorites) => whole as i32,
        _ => -1,
    };
    let (whole_total, scenes_total) = match loaded && matches!(app.page, Page::Favorites) {
        true => (
            home.favorites_counts.0 as i32,
            home.favorites_counts.1 as i32,
        ),
        false => (0, 0),
    };
    let pictures_wanted = (justified && kinds.has_images()) || strip;
    // What the folder page's list holds, for its title when audio is among it (it changes only
    // with the list).
    let listed = home
        .page_videos
        .iter()
        .filter(|_| matches!(app.page, Page::Folder(_) | Page::Tag(_)))
        .fold(0, |bits, e| {
            bits | match e.kind {
                EntryKind::Video => 1,
                EntryKind::Photo => 2,
                EntryKind::Audio => 4,
            }
        });
    if ui.get_folder_listed() != listed {
        ui.set_folder_listed(listed);
    }
    let cards_built = home.page_videos.len();
    let tag_head = match &app.page {
        Page::Tag(_) if loaded => home.tag.clone(),
        _ => None,
    };
    let search_notes = crate::app::tags::search_notes(&app.page, &home, loaded);
    let tag_rows = matches!(app.page, Page::Tags).then(|| home.tag_list.clone());
    drop(home);
    // The results page's conditions (D-059).
    app.sync_filters(&search_summary);
    // A Shuffle asked for: the old cards fade out over the new ones.
    if loaded && !page_changed && !justified {
        match app.page {
            Page::Mixes => shuffle_fade::begin(app, &ui, shuffle_fade::Shown::Mixes(&cards.mixes)),
            _ => shuffle_fade::begin(app, &ui, shuffle_fade::Shown::Cards(&cards.page_videos)),
        }
    }
    write_page_models(
        &ui,
        PageModels {
            cards,
            page_folders,
            playlist_tiles,
            identity,
            crumbs: crumb_items(&app.crumbs(), &strings.get_unnamed_drive()),
            suggested,
            favorites_total,
            loaded,
            page_changed,
            tag_head,
        },
    );
    crate::app::tags::publish_search_notes(&ui, search_notes);
    crate::app::tags::publish_tag_list(&ui, tag_rows, loaded);
    if on_folder {
        tracing::debug!(
            target: "shuffle",
            cards = cards_built,
            page_changed,
            us = rebuild_started.elapsed().as_micros() as u64,
            "page models rebuilt"
        );
        tracing::debug!(
            cards = cards_built,
            us = rebuild_started.elapsed().as_micros() as u64,
            "folder page rebuilt"
        );
    }
    if ui.get_hidden_tiles() != hidden_tiles {
        ui.set_hidden_tiles(hidden_tiles);
    }
    if ui.get_hidden_tiles_kind() != hidden_tiles_kind {
        ui.set_hidden_tiles_kind(hidden_tiles_kind);
    }
    if ui.get_photo_hint() != photo_hint {
        ui.set_photo_hint(photo_hint);
    }
    if ui.get_page_justified() != justified {
        ui.set_page_justified(justified);
    }
    if ui.get_page_whole_total() != whole_total {
        ui.set_page_whole_total(whole_total);
    }
    if ui.get_page_scenes_total() != scenes_total {
        ui.set_page_scenes_total(scenes_total);
    }
    if ui.get_page_whole() != page_whole {
        ui.set_page_whole(page_whole);
    }
    let partial = home_partial.filter(|_| flat_info.is_none());
    let (flat_state, flat_count, flat_limit) = match flat_info {
        _ if on_folder && home_stopped => (6, 0, 0),
        None if on_folder && home_looking => (5, 0, 0),
        None => match partial {
            Some(shown) => (4, shown as i32, 0),
            None => (0, 0, 0),
        },
        Some(f) => (
            match (f.reading, f.capped) {
                (true, _) => 1,
                (false, true) => 3,
                (false, false) => 2,
            },
            f.found as i32,
            f.limit as i32,
        ),
    };
    if ui.get_flat_state() != flat_state {
        ui.set_flat_state(flat_state);
    }
    if ui.get_flat_count() != flat_count {
        ui.set_flat_count(flat_count);
    }
    if ui.get_flat_limit() != flat_limit {
        ui.set_flat_limit(flat_limit);
    }
    // The cards were rebuilt, so the tiles and what is in view may be others: place them, and ask
    // for the pictures again. A page that shows no photos holds no pictures.
    photo_grid::push_layout(app);
    if pictures_wanted {
        app.request_photo_thumbs();
    } else {
        app.drop_photo_pictures();
    }
}

/// The page's cards are laid out in justified rows: a folder page, and the page of the favorite
/// videos once it lists photos (D-157). Any other list is a grid of video cards.
fn justified_page(app: &App, home: &HomeData, loaded: bool) -> bool {
    loaded
        && match app.page {
            Page::Folder(_) | Page::Tag(_) => true,
            Page::FavoriteVideos => home.page_videos.iter().any(|e| e.kind == EntryKind::Photo),
            _ => false,
        }
}

/// What a card with a saved position offers: the words of the link that continues there.
fn mark_resume(item: &mut RecentItem, strings: &Strings<'_>, e: &VideoEntry) {
    item.resume_label = e
        .resume
        .map(|t| resume_text(strings, t))
        .unwrap_or_default()
        .into();
}

/// The card of `e`, with `detail` as its second line.
fn card(images: &mut ImageCache, e: &VideoEntry, detail: String) -> RecentItem {
    card_with(images, e, detail, true)
}

/// [`card`]; without `picture` the thumbnail is not loaded (the card of a row far from what the
/// window shows holds none, so a long list holds only a window's worth of pictures; they come
/// as the list scrolls, see `photo_grid::sync_video_pictures`).
fn card_with(images: &mut ImageCache, e: &VideoEntry, detail: String, picture: bool) -> RecentItem {
    let thumb = e
        .thumbnail
        .as_deref()
        .filter(|_| picture)
        .and_then(|p| cached_image(images, p));
    RecentItem {
        title: e.title.as_str().into(),
        detail: detail.into(),
        progress: e.progress,
        has_resume: e.resume.is_some(),
        has_thumb: thumb.is_some(),
        thumb: thumb.unwrap_or_default(),
        duration: e
            .duration
            .map(|d| Clock(d).to_string())
            .unwrap_or_default()
            .into(),
        dimmed: e.not_interested,
        copies: e.copies as i32,
        scenes: e.scenes.len() as i32,
        path: e.path.to_string_lossy().as_ref().into(),
        ..RecentItem::default()
    }
}

/// Writes the subfolder tiles again, in place, row by row where they differ (their totals came
/// in). `false` when the window's tiles are not the page's.
fn patch_tiles(app: &App, home: &HomeData, strings: &Strings<'_>, photos: bool) -> bool {
    use slint::Model;
    let ui = app.ui();
    let model = ui.get_page_folders();
    let Some(vec) = model.as_any().downcast_ref::<VecModel<crate::FolderTile>>() else {
        return false;
    };
    if vec.row_count() != home.page_folders.len() {
        return false;
    }
    let mut images = app.view.thumb_images.borrow_mut();
    let (tiles, _) = build_page_tiles(home, strings, true, photos, &mut images);
    *app.view.tile_paths.borrow_mut() = home.page_folders.iter().map(|f| f.path.clone()).collect();
    for (row, tile) in tiles.into_iter().enumerate() {
        if vec.row_data(row).as_ref() != Some(&tile) {
            vec.set_row_data(row, tile);
        }
    }
    true
}

/// Writes the cards of `rows` of the page's list again, in place. `false` when the window's list
/// is not the page's (the page is rebuilt instead).
fn patch_cards(app: &App, home: &HomeData, strings: &Strings<'_>, rows: &[usize]) -> bool {
    use slint::Model;
    let ui = app.ui();
    let model = ui.get_page_videos();
    let Some(vec) = model.as_any().downcast_ref::<VecModel<RecentItem>>() else {
        return false;
    };
    if vec.row_count() != home.page_videos.len() {
        return false;
    }
    let flat = home.flat.is_some();
    let list = list_mode(app);
    let mut images = app.view.thumb_images.borrow_mut();
    let mut photos = app.view.photos.borrow_mut();
    for &row in rows {
        let Some(e) = home.page_videos.get(row) else {
            return false;
        };
        // A patch never takes a picture away: that is for the window moving past the card
        // (`photo_grid::sync_video_pictures`), and the window is unknown for a moment after a
        // page that holds no photos let go of its pictures.
        // A list of cards that is not laid out by rows (a mix list's page) has no window: its
        // cards always hold their pictures, as in a full build.
        let picture = photos.video_window.contains(&row)
            || !justified_page(app, home, true)
            || list
            || vec
                .row_data(row)
                .is_some_and(|c| c.kind != 1 && c.has_thumb);
        let mut item = page_video_card(
            &app.page,
            strings,
            flat,
            list,
            e,
            &mut images,
            &mut photos,
            picture,
        );
        item.favorite = home.favorites.has(&e.path);
        if vec.row_data(row).as_ref() != Some(&item) {
            vec.set_row_data(row, item);
        }
    }
    true
}

/// The folder page shows its files as a list.
fn list_mode(app: &App) -> bool {
    app.list_view_showing()
}

/// What the list view adds to a card: the name and extension apart, the size and date as the
/// page's worker read them, and the type. Nothing is read here: this runs in the window for
/// every row of the page, and a slow disk would hold the window up.
fn list_facts(item: &mut RecentItem, e: &VideoEntry) {
    let ext = e
        .path
        .extension()
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_default();
    item.name = crate::folder::stem_title(&e.path).into();
    item.name_ext = if ext.is_empty() {
        String::new().into()
    } else {
        format!(".{ext}").into()
    };
    item.ftype = ext.to_uppercase().into();
    item.size = e
        .disk
        .map(|d| crate::dupes::format_size(d.size))
        .unwrap_or_default()
        .into();
    item.modified = e
        .disk
        .map(|d| d.modified())
        .and_then(crate::viewer::info::local_time)
        .unwrap_or_default()
        .into();
    // A photo has no length; a video's is shown by the card already.
    item.dimmed = e.not_interested;
}

/// The card of one file of the page's list.
#[allow(clippy::too_many_arguments)]
fn page_video_card(
    page: &Page,
    strings: &Strings<'_>,
    flat: bool,
    list: bool,
    e: &VideoEntry,
    images: &mut ImageCache,
    photos: &mut PhotoView,
    picture: bool,
) -> RecentItem {
    // A listing that includes the subfolders says where each file is.
    let caption = if flat {
        crate::folder::flat::caption(&e.folder)
    } else if matches!(page, Page::Search(..)) {
        e.folder.clone()
    } else {
        String::new()
    };
    let rel = if flat {
        crate::folder::flat::relative_name(&e.folder, &crate::folder::file_name(&e.path))
    } else {
        String::new()
    };
    // A photo's card has no resume point, length or progress: only what it is.
    if e.kind == EntryKind::Photo {
        let mut item = photo_grid::card(photos, e, caption);
        item.rel = rel.into();
        if list {
            list_facts(&mut item, e);
        }
        return item;
    }
    // A song's card: its cover (or an icon) and its length, no resume point (D-083).
    if e.kind == EntryKind::Audio {
        let mut item = card_with(images, e, caption, picture);
        item.kind = 2;
        item.spoken = e.spoken;
        item.rel = rel.into();
        if list {
            list_facts(&mut item, e);
        }
        return item;
    }
    let d = match (page, e.resume) {
        (Page::Folder(_), _) if flat => caption,
        // Search results say where each one is.
        (Page::Search(..), _) => e.folder.clone(),
        (
            Page::History
            | Page::Favorites
            | Page::FavoriteVideos
            | Page::FavoriteScenes
            | Page::Playlist(_)
            | Page::MixDetail(_)
            | Page::Library,
            None,
        ) => e.folder.clone(),
        _ => String::new(),
    };
    let mut item = card_with(images, e, d, picture);
    mark_resume(&mut item, strings, e);
    item.rel = rel.into();
    if let Some(t) = e.modified {
        item.age = super::age::text(strings, t);
    }
    if list {
        list_facts(&mut item, e);
    }
    item
}

fn build_cards(
    app: &App,
    home: &HomeData,
    strings: &Strings<'_>,
    loaded: bool,
    images: &mut ImageCache,
    photos: &mut PhotoView,
) -> Cards {
    // A card says which folder the video is in (a click goes there), and, when it was left
    // part-way, offers the other way to start (see `mark_resume`).
    let recent: Vec<RecentItem> = home
        .recent
        .iter()
        .map(|e| {
            let mut item = card(images, e, e.folder.clone());
            mark_resume(&mut item, strings, e);
            item
        })
        .collect();
    // The next episode says which series it is (the folder), not where it was left off.
    let next_up: Vec<RecentItem> = home
        .next_up
        .iter()
        .map(|e| card(images, e, e.folder.clone()))
        .collect();
    let videos_unit = strings.get_videos_unit();
    let mixes: Vec<crate::PlaylistTile> = home
        .mixes
        .iter()
        .map(|m| {
            let covers: Vec<RecentItem> = m
                .samples
                .iter()
                .map(|e| card(images, e, String::new()))
                .collect();
            playlist_tile(&m.label, m.videos.len(), &covers, &videos_unit)
        })
        .collect();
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
                        let mut item = card(images, e, String::new());
                        mark_resume(&mut item, strings, e);
                        item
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
    // A listing that includes the subfolders says where each file is.
    let flat = loaded && matches!(app.page, Page::Folder(_)) && home.flat.is_some();
    // On a folder page only the cards near the window hold their pictures.
    let list = list_mode(app);
    // The list shows every row's picture (it is not laid out by rows of Rust's).
    let window = (justified_page(app, home, loaded) && !list)
        .then(|| photo_grid::video_window(photos.range.as_ref(), home.laid_out()));
    let page_videos: Vec<RecentItem> = home
        .page_videos
        .iter()
        .enumerate()
        .filter(|_| loaded)
        .map(|(row, e)| {
            // Cards past the laid-out rows (the favorite scenes section) always hold theirs.
            let picture =
                row >= home.laid_out() || window.as_ref().is_none_or(|w| w.contains(&row));
            let mut item =
                page_video_card(&app.page, strings, flat, list, e, images, photos, picture);
            item.favorite = home.favorites.has(&e.path);
            item
        })
        .collect();
    if let Some(window) = window {
        photos.video_window = window;
    }
    Cards {
        recent,
        next_up,
        mixes,
        mixes_ready: home.mixes_ready,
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
    photos: bool,
    images: &mut ImageCache,
) -> (Vec<crate::FolderTile>, Vec<crate::PlaylistTile>) {
    // The Library page in the photos scope counts photos in its folder tiles.
    let videos_unit = if photos {
        strings.get_photos_unit()
    } else {
        strings.get_videos_unit()
    };
    let folders_unit = strings.get_folders_unit();
    let photos_unit = strings.get_photos_unit();
    let page_folders: Vec<crate::FolderTile> = home
        .page_folders
        .iter()
        .filter(|_| loaded)
        .map(|f| {
            let cover = f.cover.as_ref().map(|e| card(images, e, String::new()));
            // What the folder holds: both kinds named when it has both, else the count of the
            // one it has. The whole subtree counts when it was read (a folder whose files are
            // all deeper), else only what lies directly in it.
            let (videos, photos) = f.below.unwrap_or((f.videos, f.photos));
            let songs = f.songs;
            let kinds = [videos, photos, songs].iter().filter(|n| **n > 0).count();
            let own = if kinds > 1 {
                let named = [
                    (videos, strings.get_kind_videos()),
                    (photos, strings.get_kind_photos()),
                    (songs, strings.get_kind_audio()),
                ];
                Some(
                    named
                        .iter()
                        .filter(|(n, _)| *n > 0)
                        .map(|(n, name)| format!("{name} {n}"))
                        .collect::<Vec<_>>()
                        .join(" / "),
                )
            } else if videos > 0 {
                Some(count_text(videos, &videos_unit))
            } else if photos > 0 {
                Some(count_text(photos, &photos_unit))
            } else if songs > 0 {
                Some(count_text(songs, &strings.get_audio_unit()))
            } else {
                None
            };
            let (badge, detail) = match (f.counted, own, f.folders) {
                // Not read, to keep a large folder on a removable drive quick (D-085).
                (false, ..) => (String::new(), String::new()),
                (_, None, 0) => (String::new(), strings.get_empty_folder().to_string()),
                (_, None, n) => (count_text(n, &folders_unit), String::new()),
                (_, Some(own), 0) => (own, String::new()),
                (_, Some(own), n) => (own, count_text(n, &folders_unit)),
            };
            let (length, size) = totals_text(f.totals.as_ref());
            crate::FolderTile {
                empty: f.counted && videos == 0 && photos == 0 && songs == 0 && f.folders == 0,
                audio_only: audio_only(f.counted, videos, photos, songs),
                length: length.into(),
                size: size.into(),
                name: f.name.as_str().into(),
                badge: badge.into(),
                detail: detail.into(),
                photo: f
                    .cover
                    .as_ref()
                    .is_some_and(|c| c.kind == crate::photo::EntryKind::Photo),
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
            playlist_tile(&p.name, p.count, shown, &videos_unit)
        })
        .collect();
    (page_folders, tiles)
}

/// Whether a folder's tile shows the note of a folder of audio: it was counted, holds songs or
/// other audio and no video, and its pictures are an album's few (a `cover.jpg`, a scan of the
/// booklet: three at most, or no more than half as many as the songs), not photos of their own.
pub(crate) fn audio_only(counted: bool, videos: usize, photos: usize, songs: usize) -> bool {
    counted && songs > 0 && videos == 0 && (photos <= 3 || photos * 2 <= songs)
}

/// What a folder's videos add up to as text: their length ("2:41:05", with a "+" when some
/// have no known length yet) and their size on disk ("3.4 GB"). Empty until known, and for a
/// folder without videos.
pub(crate) fn totals_text(totals: Option<&crate::folder::media_tree::Totals>) -> (String, String) {
    match totals {
        Some(t) if t.videos > 0 => {
            let length = if t.seconds >= 1.0 {
                let plus = if t.unknown > 0 { "+" } else { "" };
                format!("{}{plus}", vuna_core::Clock(t.seconds))
            } else {
                String::new()
            };
            (length, crate::dupes::format_size(t.bytes))
        }
        _ => (String::new(), String::new()),
    }
}

/// A playlist's tile, and the one of a mix list suggestion: the name, how many videos, and the
/// pictures of the first three.
fn playlist_tile(
    name: &str,
    count: usize,
    shown: &[RecentItem],
    videos_unit: &slint::SharedString,
) -> crate::PlaylistTile {
    let thumb = |n: usize| {
        shown
            .get(n)
            .filter(|c| c.has_thumb)
            .map(|c| c.thumb.clone())
    };
    crate::PlaylistTile {
        name: name.into(),
        count: if count == 0 {
            Default::default()
        } else {
            count_text(count, videos_unit).into()
        },
        // Sheets behind the cover: one per further video (two at most); an empty playlist
        // keeps two blank ones so it still reads as a playlist.
        sheets: if count == 0 {
            2
        } else {
            (count - 1).min(2) as i32
        },
        has_thumb: thumb(0).is_some(),
        thumb: thumb(0).unwrap_or_default(),
        has_thumb2: thumb(1).is_some(),
        thumb2: thumb(1).unwrap_or_default(),
        has_thumb3: thumb(2).is_some(),
        thumb3: thumb(2).unwrap_or_default(),
    }
}

fn page_identity(app: &App, home: &HomeData) -> PageIdentity {
    let unnamed = app.ui().global::<Strings>().get_unnamed_drive();
    let (page, title, saved_here) = match &app.page {
        Page::Home => (0, String::new(), false),
        Page::History => (1, String::new(), false),
        Page::Folder(dir) => (
            2,
            folder_name(dir, &unnamed),
            home.saved.iter().any(|(p, _)| dir.starts_with(p)),
        ),
        Page::Favorites => (3, String::new(), false),
        Page::FavoriteVideos => (9, String::new(), false),
        Page::FavoriteScenes => (10, String::new(), false),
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
        Page::Mixes => (8, String::new(), false),
        Page::VideoEdits => (12, String::new(), false),
        Page::Music | Page::MusicAlbum { .. } | Page::MusicArtist(_) => (13, String::new(), false),
        Page::MixDetail(key) => (
            11,
            home.mixes
                .iter()
                .find(|m| m.key == *key)
                .map(|m| m.label.clone())
                .unwrap_or_default(),
            false,
        ),
        Page::Tag(name) => (14, format!("#{name}"), false),
        Page::Tags => (15, String::new(), false),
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

/// The tag page's head: its counts per kind and the tags it shares files with.
fn publish_tag_head(ui: &AppWindow, head: Option<crate::favorites::TagHead>) {
    use slint::Model as _;
    let head = head.unwrap_or_default();
    let n = |v: usize| i32::try_from(v).unwrap_or(i32::MAX);
    ui.set_tag_videos(n(head.videos));
    ui.set_tag_photos(n(head.photos));
    ui.set_tag_songs(n(head.songs));
    let related: Vec<slint::SharedString> = head.related.iter().map(|t| t.into()).collect();
    if ui.get_tag_related().iter().ne(related.iter().cloned()) {
        ui.set_tag_related(slint::ModelRc::new(slint::VecModel::from(related)));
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
        tag_head,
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

    // In place, as the lists above: a new model would take the shelves down, and with them
    // the keyboard if a row or a See all has it.
    if let Some(model) = sections_for(ui.get_home_folders(), cards.folders) {
        ui.set_home_folders(model);
    }
    ui.set_home_mixes_ready(cards.mixes_ready);
    set_model(
        ui,
        AppWindow::get_home_mixes,
        AppWindow::set_home_mixes,
        cards.mixes,
    );
    if ui.get_home_page() != identity.page {
        ui.set_home_page(identity.page);
    }
    if ui.get_home_page_title() != identity.title.as_str() {
        ui.set_home_page_title(identity.title.into());
    }
    publish_tag_head(ui, tag_head);
    ui.set_page_folder_saved(identity.saved_here);
    set_model(
        ui,
        AppWindow::get_suggested_folders,
        AppWindow::set_suggested_folders,
        suggested,
    );
}

/// [`super::model_for`] for Home's folder sections, whose rows hold models of their own: each
/// section keeps its model of videos, brought up to the new rows in place.
fn sections_for(
    current: ModelRc<FolderSection>,
    mut sections: Vec<FolderSection>,
) -> Option<ModelRc<FolderSection>> {
    use slint::Model;
    for (i, section) in sections.iter_mut().enumerate() {
        let Some(old) = current.row_data(i) else {
            break;
        };
        if let Some(items) = old.items.as_any().downcast_ref::<VecModel<RecentItem>>() {
            super::update_rows(items, section.items.iter().collect());
            section.items = old.items.clone();
        }
    }
    super::model_for(current, sections)
}

/// The name of a folder: the volume's label at the top of a removable volume, else the folder's
/// own name (the whole path for a root that has none).
fn folder_name(dir: &std::path::Path, unnamed: &str) -> String {
    if let Some(label) = super::devices::mount_label(dir, unnamed) {
        return label;
    }
    match crate::folder::file_name(dir) {
        name if name.is_empty() => dir.display().to_string(),
        name => name,
    }
}

/// Breadcrumb steps for the UI. A deep path keeps its first step and the last two, with "…"
/// in between (standing for, and opening, the step just above the last two).
fn crumb_items(crumbs: &[std::path::PathBuf], unnamed: &str) -> Vec<crate::Crumb> {
    let step = |i: usize| crate::Crumb {
        name: folder_name(&crumbs[i], unnamed).into(),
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

/// Columns of a sidebar row's name at depth 0; each level down leaves less room.
const TREE_LABEL_WIDTH: usize = 21;

/// Sidebar folder tree: saved folders and the subfolders of expanded ones, flattened. No disk
/// is read here (the window thread): the rows come from what the tree workers listed.
pub(super) fn sync_tree(app: &App) {
    let ui = app.ui();
    let saved = app.home.locked().saved.clone();
    let children = app.tree_children.locked();
    let current_dir = app
        .current_path()
        .filter(|_| app.has_media())
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    // The folder being shown, or the one holding the video being played.
    let target = match &app.page {
        Page::Folder(p) if app.showing_home => Some(p.clone()),
        _ if app.showing_home => None,
        _ => current_dir,
    };
    struct Walk<'a> {
        target: Option<&'a std::path::Path>,
        expanded: &'a std::collections::HashSet<std::path::PathBuf>,
        children: &'a crate::folder::media_tree::TreeChildren,
        rows: Vec<crate::SidebarFolder>,
        /// What each row opens.
        paths: Vec<std::path::PathBuf>,
        /// The top of the chain a row stands for (its own path, unless it joins folders).
        heads: Vec<std::path::PathBuf>,
    }
    impl Walk<'_> {
        /// Folders known to hold no media drop out, unless the page being shown is in them.
        fn shown(&self, node: &crate::folder::media_tree::TreeNode) -> bool {
            node.visible || self.target.is_some_and(|t| t.starts_with(&node.head))
        }

        fn push(
            &mut self,
            head: &std::path::Path,
            dir: &std::path::Path,
            name: String,
            depth: i32,
            unlisted_has_children: bool,
        ) {
            let children = self.children;
            let listed = children.get(dir);
            self.rows.push(crate::SidebarFolder {
                name: name.into(),
                active: false,
                depth,
                expanded: self.expanded.contains(dir),
                // Unknown until listed: show the chevron.
                has_children: match listed {
                    Some(c) => c.iter().any(|n| self.shown(n)),
                    None => unlisted_has_children,
                },
            });
            self.paths.push(dir.to_path_buf());
            self.heads.push(head.to_path_buf());
            if self.expanded.contains(dir)
                && let Some(subs) = listed
            {
                let shown: Vec<_> = subs.iter().filter(|n| self.shown(n)).collect();
                for node in shown {
                    let width = TREE_LABEL_WIDTH.saturating_sub(3 * depth as usize).max(12);
                    self.push(
                        &node.head,
                        &node.path,
                        node.label(width),
                        depth + 1,
                        node.has_children,
                    );
                }
            }
        }
    }
    let mut walk = Walk {
        target: target.as_deref(),
        expanded: &app.tree_expanded,
        children: &children,
        rows: Vec::new(),
        paths: Vec::new(),
        heads: Vec::new(),
    };
    // A saved folder stays in the tree whatever it holds, and always as itself.
    for (dir, name) in &saved {
        walk.push(dir, dir, name.clone(), 0, true);
    }
    let Walk {
        mut rows,
        paths,
        heads,
        ..
    } = walk;
    drop(children);
    // Highlight the folder being shown, or the deepest one shown in the tree that contains it
    // (a subfolder page, or a video, deeper than the tree is expanded). A row that joins a
    // chain lights up for any folder of the chain.
    if let Some(target) = target
        && let Some(best) = heads
            .iter()
            .enumerate()
            .filter(|(_, p)| target.starts_with(p))
            .max_by_key(|(_, p)| p.components().count())
            .map(|(i, _)| i)
    {
        rows[best].active = true;
    }
    *app.view.tree_rows.borrow_mut() = paths;
    set_model(
        &ui,
        AppWindow::get_saved_folders,
        AppWindow::set_saved_folders,
        rows,
    );
}

#[cfg(test)]
mod totals_text_tests {
    use super::totals_text;
    use crate::folder::media_tree::Totals;

    #[test]
    fn a_folders_totals_read_as_a_length_and_a_size() {
        let t = |videos, bytes, seconds, unknown| Totals {
            videos,
            bytes,
            seconds,
            unknown,
        };
        assert_eq!(totals_text(None), (String::new(), String::new()));
        assert_eq!(
            totals_text(Some(&t(9, 3_400_000_000, 9665.0, 0))),
            ("2:41:05".to_string(), "3.4 GB".to_string())
        );
        // Some lengths not known yet: the length is a lower bound.
        assert_eq!(totals_text(Some(&t(2, 5_000, 90.0, 1))).0, "1:30+");
        // Nothing known of the lengths: the size alone.
        assert_eq!(
            totals_text(Some(&t(1, 2_000_000, 0.0, 1))),
            (String::new(), "2.0 MB".to_string())
        );
        assert_eq!(
            totals_text(Some(&t(0, 0, 0.0, 0))),
            (String::new(), String::new())
        );
    }
}

#[cfg(test)]
mod shelf_tests {
    use super::*;
    use slint::Model;

    fn section(titles: &[&str]) -> FolderSection {
        let rows: Vec<RecentItem> = titles
            .iter()
            .map(|t| RecentItem {
                title: (*t).into(),
                ..Default::default()
            })
            .collect();
        FolderSection {
            name: "a".into(),
            count: "".into(),
            has_more: true,
            items: ModelRc::new(VecModel::from(rows)),
        }
    }

    #[test]
    fn a_refresh_keeps_the_models_of_the_shelves() {
        let current = ModelRc::new(VecModel::from(vec![section(&["x", "y"])]));
        let before = current.row_data(0).unwrap().items;
        assert!(sections_for(current.clone(), vec![section(&["x", "z"])]).is_none());
        let after = current.row_data(0).unwrap().items;
        assert!(before == after, "the same model, so the rows stay");
        assert_eq!(after.row_data(1).unwrap().title, "z");
    }
}

#[cfg(test)]
mod tests {
    use super::audio_only;

    #[test]
    fn an_album_folder_with_its_cover_is_a_folder_of_audio() {
        // Twelve songs and their cover.jpg (and a few scans).
        assert!(audio_only(true, 0, 0, 12));
        assert!(audio_only(true, 0, 1, 12));
        assert!(audio_only(true, 0, 3, 2));
        assert!(audio_only(true, 0, 6, 12));
        // Photos of their own, a video, nothing counted or no audio: not.
        assert!(!audio_only(true, 0, 40, 12));
        assert!(!audio_only(true, 1, 0, 12));
        assert!(!audio_only(false, 0, 0, 12));
        assert!(!audio_only(true, 0, 0, 0));
    }
}
