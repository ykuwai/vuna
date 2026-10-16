//! The "Video editing" page: the videos that have an edit remembered, and what its rows do.
//!
//! The page works like a folder page: the rows are in the chosen order (kept in the settings), the
//! archived ones in a section of their own, the pictures come from the same thumbnail cache the
//! folder pages use, and a right click asks for a menu. Which rows there are comes from the edit
//! store (`EditStore::list`), never from a search of any folder.

use super::arrange::{EditSort, arrange};
use super::*;
use crate::edit_host::EditRowAction;
use slint::Model;
use std::cell::RefCell as Cell;
use std::collections::{HashMap, HashSet};

/// How long a row that was just archived or brought back stays lit.
const FLASH_FOR: Duration = Duration::from_millis(2200);
/// A picture that could not be made is asked for again after this long (the video may be back,
/// its volume mounted again).
const COVER_RETRY: Duration = Duration::from_secs(120);

thread_local! {
    /// The number of the last row lit (see `archive_edit_of`).
    static FLASHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// What the page keeps between syncs.
#[derive(Default)]
pub(super) struct PageState {
    /// Pictures the worker has made: the video, and the file of its thumbnail (none when it
    /// could not be made).
    covers: Arc<Mutex<HashMap<PathBuf, Option<PathBuf>>>>,
    /// Videos handed to the worker, so that no picture is asked for twice.
    asked: Cell<HashSet<PathBuf>>,
    /// The pictures as images, loaded once.
    images: Cell<HashMap<PathBuf, slint::Image>>,
    /// When a picture could not be made, by video (asked again after [`COVER_RETRY`]).
    failed: Arc<Mutex<HashMap<PathBuf, Instant>>>,
    /// Bumped by the picture worker as each is done; what the page showed last.
    covers_stamp: Arc<std::sync::atomic::AtomicU64>,
    covers_seen: std::cell::Cell<u64>,
    /// The listed videos, read on a worker (writing the waiting saves and looking at every
    /// file is disk work the window must not wait for), and that worker's state.
    listing: Arc<Mutex<Listing>>,
    listed_stamp: std::cell::Cell<u64>,
}

/// The edit store's list as the worker last read it.
#[derive(Default)]
struct Listing {
    list: Option<Vec<vuna_videoedit::Listed>>,
    /// Bumped with every new list.
    stamp: u64,
    busy: bool,
    /// Asked again while it read: it reads once more.
    again: bool,
}

impl PageState {
    /// The picture of `path` as an image: the one loaded before, else the one the worker has
    /// made (loaded now, once). None while there is none.
    fn image_of(&self, path: &Path) -> Option<slint::Image> {
        // The first lookup must end before the map is written: a borrow held across the
        // insert is a `RefCell` panic ("already borrowed"), which is how the page once
        // crashed the moment its first picture was ready.
        let known = self.images.borrow().get(path).cloned();
        if known.is_some() {
            return known;
        }
        let file = self.covers.locked().get(path).cloned().flatten()?;
        let image = slint::Image::load_from_path(&file).ok()?;
        self.images
            .borrow_mut()
            .insert(path.to_path_buf(), image.clone());
        Some(image)
    }
}

/// A row of the "Video editing" page.
fn edit_row(l: &vuna_videoedit::Listed, cover: Option<slint::Image>) -> VideoEditRow {
    let e = &l.entry;
    let name = e
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let when = i64::try_from(e.modified)
        .ok()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default();
    VideoEditRow {
        name: name.into(),
        folder: crate::dupes::short_folder(&e.path, &[], None, 36).into(),
        kept: Clock(e.kept).to_string().into(),
        whole: Clock(e.duration).to_string().into(),
        fraction: if e.duration > 0.0 {
            (e.kept / e.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        },
        when: when.into(),
        state: match e.state {
            EditState::Editing => 0,
            EditState::Exported => 1,
            EditState::Archived => 2,
        },
        missing: !l.exists,
        has_thumb: cover.is_some(),
        thumb: cover.unwrap_or_default(),
    }
}

/// Tells the sidebar whether to show its "Video editing" entry.
pub(super) fn push_edit_flags(ui: &AppWindow) {
    let state = ui.global::<VideoEditsState>();
    state.set_available(video_edit_available());
    state.set_has_edits(edit_store().is_some_and(EditStore::has_any));
}

/// Makes the pictures of `videos` (path and length) on a worker thread, one after the other, the
/// way the folder pages do: the video's fingerprint names the picture in the cache, and the
/// moment is the one the user picked for the video, else a bit into it. The window is woken as
/// each is done.
fn make_covers(
    page: &PageState,
    videos: Vec<(PathBuf, f64)>,
    lib: Option<Arc<vuna_library::Library>>,
    ui: slint::Weak<AppWindow>,
) {
    let covers = page.covers.clone();
    let failed = page.failed.clone();
    let stamp = page.covers_stamp.clone();
    crate::spawn::named("vuna-edit-covers", move || {
        for (path, duration) in videos {
            let made = (!crate::volumes::is_released(&path))
                .then(|| {
                    let _reading = crate::volumes::read_guard(&path);
                    let media = vuna_library::fingerprint(&path).ok()?;
                    let chosen = lib
                        .as_ref()
                        .and_then(|l| l.thumbnail_time(&media).ok().flatten());
                    let time = crate::thumbs::pick_time(chosen, Some(duration));
                    crate::thumbs::path_for(&media, time)
                        .filter(|p| p.is_file())
                        .or_else(|| crate::thumbs::ensure(&media, &path, time))
                })
                .flatten();
            if made.is_none() {
                failed.locked().insert(path.clone(), Instant::now());
            }
            covers.locked().insert(path, made);
            // The page takes the picture in on the sync this wakes (`covers_arrived`).
            stamp.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            crate::app::notify::tick(&ui);
        }
    });
}

/// Puts `rows` in the page's model. When the same videos are listed in the same order only the
/// rows that changed are written, so the rows on screen keep their hover and their animations.
fn put_rows(state: &VideoEditsState<'_>, rows: Vec<VideoEditRow>, same_videos: bool) {
    let model = state.get_rows();
    if let Some(vec) = model.as_any().downcast_ref::<VecModel<VideoEditRow>>() {
        if same_videos && vec.row_count() == rows.len() {
            for (i, row) in rows.into_iter().enumerate() {
                if vec.row_data(i).as_ref() != Some(&row) {
                    vec.set_row_data(i, row);
                }
            }
        } else {
            vec.set_vec(rows);
        }
    } else {
        state.set_rows(ModelRc::new(VecModel::from(rows)));
    }
}

/// Reads the store's list on a worker (waiting saves written first, so it is up to date), and
/// wakes the window when it has it.
fn request_list(app: &App) {
    let Some(store) = edit_store() else { return };
    let page = &app.slot().page;
    {
        let mut l = page.listing.locked();
        if l.busy {
            l.again = true;
            return;
        }
        l.busy = true;
    }
    let (slot, ui) = (page.listing.clone(), app.ui.clone());
    crate::spawn::named("vuna-edit-list", move || {
        loop {
            store.flush();
            let list = store.list();
            let mut l = slot.locked();
            l.list = Some(list);
            l.stamp += 1;
            if !std::mem::take(&mut l.again) {
                l.busy = false;
                break;
            }
        }
        crate::app::notify::tick(&ui);
    });
}

/// Fills the "Video editing" page with the videos that have an edit (the store, not a search of
/// any folder). The list is read again on a worker; the rows shown meanwhile are the last read,
/// and the page is filled again when the new list is in (`page_news`).
pub(in crate::edit_host) fn sync_page(app: &App) {
    // A page under a playing video is not looked at: nothing is written or rebuilt for it, and
    // the rows are made when the page is shown again.
    if !app.showing_home {
        return;
    }
    request_list(app);
    show_page(app);
}

/// On every sync of the window: a new list from the worker, or pictures that came in, are shown
/// (the Home page's own rebuild does not know about them).
pub(super) fn page_news(app: &App) {
    if !app.showing_home || !matches!(app.page, crate::home::Page::VideoEdits) {
        return;
    }
    let page = &app.slot().page;
    let listed = page.listing.locked().stamp;
    let covers = page.covers_stamp.load(std::sync::atomic::Ordering::Acquire);
    if listed != page.listed_stamp.get() || covers != page.covers_seen.get() {
        show_page(app);
    }
}

/// Reads the list now, on this thread (after the user changed a row: what follows looks at
/// the new rows at once).
fn list_now(app: &App) {
    let Some(store) = edit_store() else { return };
    store.flush();
    let list = store.list();
    let mut l = app.slot().page.listing.locked();
    l.list = Some(list);
    l.stamp += 1;
}

/// Fills the page from the list read last.
fn show_page(app: &App) {
    let ui = app.ui();
    let state = ui.global::<VideoEditsState>();
    let page = &app.slot().page;
    page.covers_seen
        .set(page.covers_stamp.load(std::sync::atomic::Ordering::Acquire));
    let (listed, stamp) = {
        let l = page.listing.locked();
        (l.list.clone(), l.stamp)
    };
    page.listed_stamp.set(stamp);
    // Not read yet: the rows stay as they are until the worker has the list.
    let Some(listed) = listed else { return };
    if edit_store().is_none() {
        return;
    }
    let sort = EditSort::from_code(app.prefs.borrow().video_edits_sort);
    let arranged = arrange(listed, sort);
    let paths: Vec<PathBuf> = arranged.all().map(|l| l.entry.path.clone()).collect();
    // The question "discard the edit?" belongs to one row: if the rows moved under it, it goes.
    let same_videos = *app.slot().listed.locked() == paths;
    if !same_videos {
        state.set_confirm(-1);
    }
    *app.slot().listed.locked() = paths;
    push_edit_flags(&ui);

    // The pictures: those already made become images (once), the others are asked for; one
    // that could not be made is asked for again after a while.
    let mut want: Vec<(PathBuf, f64)> = Vec::new();
    let retry: Vec<PathBuf> = page
        .failed
        .locked()
        .iter()
        .filter(|(_, at)| at.elapsed() > COVER_RETRY)
        .map(|(p, _)| p.clone())
        .collect();
    for p in retry {
        page.failed.locked().remove(&p);
        page.covers.locked().remove(&p);
        page.asked.borrow_mut().remove(&p);
    }
    let rows: Vec<VideoEditRow> = arranged
        .all()
        .map(|l| {
            let path = &l.entry.path;
            let image = page.image_of(path);
            if image.is_none()
                && l.exists
                && !page.covers.locked().contains_key(path)
                && page.asked.borrow_mut().insert(path.clone())
            {
                want.push((path.clone(), l.entry.duration));
            }
            edit_row(l, image)
        })
        .collect();
    if !want.is_empty() {
        make_covers(page, want, app.library.clone(), app.ui.clone());
    }

    state.set_active_count(arranged.active.len() as i32);
    state.set_sort(sort.menu_index());
    put_rows(&state, rows, same_videos);
}

impl App {
    fn listed_edit(&self, row: i32) -> Option<PathBuf> {
        let row = usize::try_from(row).ok()?;
        self.slot().listed.locked().get(row).cloned()
    }

    /// The video of a row of the page, for a menu opened on it.
    pub(crate) fn video_edit_listed(&self, row: i32) -> Option<PathBuf> {
        self.listed_edit(row)
    }

    /// Whether the edit of `path` is archived (from the list the page shows; the store is read
    /// only when the page has none yet).
    pub(crate) fn video_edit_archived(&self, path: &Path) -> bool {
        let archived = |list: &[vuna_videoedit::Listed]| {
            list.iter()
                .any(|l| l.entry.path == path && l.entry.state == EditState::Archived)
        };
        if let Some(list) = &self.slot().page.listing.locked().list {
            return archived(list);
        }
        edit_store().is_some_and(|s| archived(&s.list()))
    }

    /// What a row's icon or menu item does, for the video `path`.
    pub(crate) fn video_edit_row_do(&mut self, action: EditRowAction, path: &Path) {
        match action {
            EditRowAction::Open => self.open_edit_of(path),
            EditRowAction::Archive => self.archive_edit_of(path),
            EditRowAction::Forget => self.forget_edit_of(path),
            EditRowAction::Discard => self.discard_edit_of(path),
        }
    }

    /// A row was clicked: the video opens in a tab of its own, and its editor with it.
    fn video_edits_open(&mut self, row: i32) {
        if let Some(path) = self.listed_edit(row) {
            self.open_edit_of(&path);
        }
    }

    /// Whether this window's editor exports `path`.
    pub(super) fn exporting_here(&self, path: &Path) -> bool {
        self.slot()
            .editor
            .as_ref()
            .is_some_and(|e| e.exporting() && e.path == path)
    }

    /// An export reads the edit's takes and writes its state when it ends: its edit is not
    /// archived, forgotten or discarded until then. `true` (and a note) when it is busy.
    fn refuse_while_exporting(&mut self, path: &Path) -> bool {
        if !self.exporting_anywhere(path) {
            return false;
        }
        let ui = self.ui();
        self.note(ui.global::<crate::Strings>().get_export_busy_edit());
        true
    }

    /// Whether an editor of any window exports `path`.
    fn exporting_anywhere(&self, path: &Path) -> bool {
        if self.exporting_here(path) {
            return true;
        }
        let busy = std::cell::Cell::new(false);
        crate::windows::each_other_app(|a| {
            if a.exporting_here(path) {
                busy.set(true);
            }
        });
        busy.get()
    }

    /// Whether another window has an editor open on `path` (one editor per video: two would
    /// write over each other's edit).
    pub(super) fn edited_elsewhere(&self, path: &Path) -> bool {
        let found = std::cell::Cell::new(false);
        let me = self.window;
        crate::windows::each_other_app(|a| {
            if a.window != me && a.slot().editor.as_ref().is_some_and(|e| e.path == path) {
                found.set(true);
            }
        });
        found.get()
    }

    /// Forgets the edit list this window keeps in memory for `path` (the edit was thrown away
    /// somewhere: it must not come back from here).
    pub(super) fn drop_kept(&mut self, path: &Path) {
        self.slot_mut().kept.retain(|(p, _)| p != path);
    }

    fn open_edit_of(&mut self, path: &Path) {
        if self.edited_elsewhere(&crate::folder::canonical(path)) || self.edited_elsewhere(path) {
            let ui = self.ui();
            self.note(ui.global::<crate::Strings>().get_edit_open_elsewhere());
            return;
        }
        self.slot_mut().want_edit = Some((crate::folder::canonical(path), Instant::now()));
        self.open_in_new_tab(path);
        self.video_edit_sync();
    }

    /// Opens the editor of a video opened from the page, once it plays in the tab in front.
    pub(super) fn open_wanted_editor(&mut self) {
        let Some((want, since)) = self.slot().want_edit.clone() else {
            return;
        };
        let in_front = self.has_media()
            && !self.photo_mode()
            && !self.showing_home
            && is_wanted(&want, self.tab().path.as_deref());
        if self.front_editor().is_some() {
            self.slot_mut().want_edit = None;
        } else if since.elapsed() > EDIT_WAIT {
            // Not silently: the row was clicked to edit.
            self.slot_mut().want_edit = None;
            let ui = self.ui();
            self.note(ui.global::<crate::Strings>().get_edit_wait_gave_up());
        } else if in_front && self.duration() > 0.0 {
            self.slot_mut().want_edit = None;
            self.video_edit_open();
        }
    }

    /// Archives the edit of a row, or brings an archived one back.
    fn video_edits_archive(&mut self, row: i32) {
        if let Some(path) = self.listed_edit(row) {
            self.archive_edit_of(&path);
        }
    }

    fn archive_edit_of(&mut self, path: &Path) {
        let Some(store) = edit_store() else { return };
        if self.refuse_while_exporting(path) {
            return;
        }
        let to = if !self.video_edit_archived(path) {
            EditState::Archived
        } else if sidecar::read(path)
            .ok()
            .flatten()
            .is_some_and(|sc| sc.exported.is_some())
        {
            EditState::Exported
        } else {
            EditState::Editing
        };
        store.set_state(path, to);
        // An editor open on this video keeps in step.
        if let Some(e) = self.slot_mut().editor.as_mut().filter(|e| e.path == path) {
            e.loaded = sidecar::read(path).ok().flatten();
            e.state = to;
        }
        self.video_edits_refresh();
        // The row is seen to move: the section it went to is opened for this visit, the row
        // is lit where it landed, and a note says where it went (it may be out of sight).
        let landed = self
            .slot()
            .listed
            .locked()
            .iter()
            .position(|p| p == path)
            .and_then(|i| i32::try_from(i).ok());
        let ui = self.ui();
        let state = ui.global::<VideoEditsState>();
        if to == EditState::Archived {
            state.set_archive_open(true);
        }
        if let Some(i) = landed {
            state.set_flash(i);
            // A second archive within the time lights its own row: the first one's timer must
            // not put that out early.
            let seq = FLASHES.with(|f| {
                f.set(f.get().wrapping_add(1));
                f.get()
            });
            let weak = self.ui.clone();
            slint::Timer::single_shot(FLASH_FOR, move || {
                if FLASHES.with(|f| f.get()) == seq
                    && let Some(ui) = weak.upgrade()
                {
                    ui.global::<VideoEditsState>().set_flash(-1);
                }
            });
        }
        let strings = ui.global::<crate::Strings>();
        self.note(if to == EditState::Archived {
            strings.get_edit_archived()
        } else {
            strings.get_edit_unarchived()
        });
    }

    /// Takes the video off the list. Its cuts stay next to it.
    fn video_edits_forget(&mut self, row: i32) {
        if let Some(path) = self.listed_edit(row) {
            self.forget_edit_of(&path);
        }
    }

    fn forget_edit_of(&mut self, path: &Path) {
        if self.refuse_while_exporting(path) {
            return;
        }
        if let Some(store) = edit_store() {
            store.forget(path);
            // Only a row went: said, with "undo" for a few seconds.
            self.offer_unforget(path.to_path_buf());
        }
        self.video_edits_refresh();
    }

    /// "Undo" after a row was taken off the page: it comes back as it was, when the edit is
    /// still saved next to the video.
    pub(crate) fn video_edits_unforget(&mut self, path: &Path) {
        if edit_store().is_some_and(|s| s.relist(path)) {
            self.video_edits_refresh();
        }
    }

    /// The trash of a row: the question "delete the edit (and its N recordings)?" opens on it.
    fn video_edits_ask_discard(&mut self, row: i32) {
        let Some(path) = self.listed_edit(row) else {
            return;
        };
        let takes = super::close_ask::take_count(&path);
        let ui = self.ui();
        let state = ui.global::<VideoEditsState>();
        state.set_confirm_takes(i32::try_from(takes).unwrap_or(i32::MAX));
        state.set_confirm(row);
    }

    /// Throws the cuts away: the sidecar goes and so does the row. An editor open on the video
    /// starts over from the whole video. The video itself is not touched.
    fn video_edits_discard(&mut self, row: i32) {
        if let Some(path) = self.listed_edit(row) {
            self.discard_edit_of(&path);
        }
    }

    pub(super) fn discard_edit_of(&mut self, path: &Path) {
        let Some(store) = edit_store() else { return };
        if self.refuse_while_exporting(path) {
            return;
        }
        self.discard_edit_in(store, path);
        self.video_edits_refresh();
        self.video_edit_sync();
    }

    /// The part of discarding that does not depend on the page: the sidecar and the entry go,
    /// the edit list kept in memory goes, and an editor open on the video is emptied.
    pub(super) fn discard_edit_in(&mut self, store: &EditStore, path: &Path) {
        // A take being recorded for it is thrown away first: finished, it would become a clip
        // and write the edit again.
        self.cancel_take_of(path);
        let discarded = store.discard(path);
        match &discarded {
            // The takes recorded for it go too (only the files vuna wrote), once the edit that
            // names them is gone.
            Ok(()) => {
                if let Err(e) = vuna_videoedit::sidecar::remove_takes(path) {
                    tracing::warn!("takes of {} not removed: {e}", path.display());
                }
            }
            Err(e) => tracing::warn!("edit of {} not discarded: {e}", path.display()),
        }
        // No window keeps the edit list in memory to bring it back.
        self.drop_kept(path);
        crate::windows::each_other_app(|a| a.drop_kept(path));
        if let Some(e) = self
            .slot_mut()
            .editor
            .as_mut()
            .filter(|e| e.path == path && !e.exporting())
        {
            e.start_over();
        }
    }

    /// Cancels the take this window's editor records for `path` (nothing of it is kept), and
    /// gives its player back what the take changed.
    fn cancel_take_of(&mut self, path: &Path) {
        let Some(e) = self.slot_mut().editor.as_mut().filter(|e| e.path == path) else {
            return;
        };
        let Some(mut r) = e.sound.record.take() else {
            return;
        };
        let steps = r.cancel();
        let tab = e.tab;
        super::sound::finish_take(e, super::record::Ended::Nothing);
        if let Some(t) = self.tabs.iter().find(|t| t.id == tab) {
            for step in steps {
                match step {
                    super::record::PlayerStep::Mute(m) => {
                        t.apply(vuna_core::PlayerCommand::SetMute(m))
                    }
                    super::record::PlayerStep::Pause => t.apply(vuna_core::PlayerCommand::Pause),
                    _ => {}
                }
            }
        }
    }

    fn video_edits_set_sort(&mut self, menu_index: i32) {
        let Some(picked) = EditSort::from_menu_index(menu_index) else {
            return;
        };
        let current = EditSort::from_code(self.prefs.borrow().video_edits_sort);
        let next = current.after_pick(picked);
        crate::prefs::update(&self.prefs, |p| p.video_edits_sort = next.code());
        show_page(self);
    }

    fn video_edits_archive_toggled(&mut self, open: bool) {
        crate::prefs::update(&self.prefs, |p| p.video_edits_archive_open = open);
    }

    pub(super) fn video_edits_refresh(&self) {
        self.ui().global::<VideoEditsState>().set_confirm(-1);
        // A row was changed by the user: the list is read now, so the rows (and where the row
        // landed) are the new ones at once.
        list_now(self);
        if self.showing_home {
            show_page(self);
        }
    }
}

impl Editor {
    /// The edit goes back to the whole video, as if it had just been opened on a video that
    /// has none.
    pub(super) fn start_over(&mut self) {
        self.edl = EditList::new(self.edl.duration());
        tail::adopt_setting(&mut self.edl, None, tail::setting());
        self.view = (0.0, self.edl.duration());
        self.loaded = None;
        self.state = EditState::Editing;
        self.touched = false;
        self.selected.clear();
        self.anchor = None;
        self.range = None;
        self.range_play = None;
        self.mark_in = None;
        self.previewing = false;
        // The masks go with their undo steps. The filter on the player is taken off by the
        // next sync, which sees no masks where the old filter is still applied.
        self.masks.reset();
        // The overlays went with the list; nothing of them stays chosen.
        self.overlays.deselect();
        self.overlays.touch();
        // The sound's choices and drags of the old edit.
        self.sound.forget_edit();
        self.tail = tail::Tail::default();
        self.version += 1;
        self.pushed = None;
    }
}

/// Whether the tab showing `tab_path` is the one a row asked for (`want` is the canonical path
/// the tab is looked up by: a tab's path is always canonical, whatever way the index spelled it).
fn is_wanted(want: &Path, tab_path: Option<&Path>) -> bool {
    tab_path == Some(want)
}

/// Connects the page's callbacks.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let pages = ui.global::<VideoEditsState>();
    push_edit_flags(ui);
    pages.set_archive_open(app.borrow().prefs.borrow().video_edits_archive_open);
    let a = app.clone();
    pages.on_open(move |row| a.borrow_mut().video_edits_open(row));
    let a = app.clone();
    pages.on_archive(move |row| a.borrow_mut().video_edits_archive(row));
    let a = app.clone();
    pages.on_forget(move |row| a.borrow_mut().video_edits_forget(row));
    let a = app.clone();
    pages.on_discard(move |row| a.borrow_mut().video_edits_discard(row));
    let a = app.clone();
    pages.on_ask_discard(move |row| a.borrow_mut().video_edits_ask_discard(row));
    let a = app.clone();
    pages.on_set_sort(move |index| a.borrow_mut().video_edits_set_sort(index));
    let a = app.clone();
    pages.on_archive_toggled(move |open| a.borrow_mut().video_edits_archive_toggled(open));
    let a = app.clone();
    pages.on_menu(move |row, x, y| {
        a.borrow_mut()
            .open_menu(crate::app::MenuKind::VideoEdit, row, 0, x, y)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every sentence of the page and of the question has Japanese under the component it is in
    /// (the catalogue is by component, so a text under another name would show in English).
    #[test]
    fn the_page_and_the_question_are_translated_under_their_own_components() {
        let po = include_str!("../../../../../locales/ja/LC_MESSAGES/vuna-app.po");
        let files = [
            include_str!("../../../ui/videoedits.slint"),
            include_str!("../../../ui/videoeditkeep.slint"),
        ];
        let mut seen = 0;
        for text in files {
            let mut component = String::new();
            for line in text.lines() {
                let t = line.strip_prefix("export ").unwrap_or(line);
                if let Some(rest) = t
                    .strip_prefix("component ")
                    .or_else(|| t.strip_prefix("global "))
                {
                    component = rest.split_whitespace().next().unwrap().to_owned();
                }
                let mut rest = line;
                while let Some(at) = rest.find("@tr(\"") {
                    rest = &rest[at + 5..];
                    let msgid = rest.split('"').next().unwrap();
                    let entry = format!("msgctxt \"{component}\"\nmsgid \"{msgid}\"\nmsgstr \"");
                    let at = po
                        .find(&entry)
                        .unwrap_or_else(|| panic!("no entry for {component} / {msgid}"));
                    let translated = &po[at + entry.len()..];
                    assert!(
                        !translated.starts_with('"'),
                        "{component} / {msgid} is not translated"
                    );
                    seen += 1;
                }
            }
        }
        assert!(seen > 20, "only {seen} texts found");
    }

    /// Regression: the page panicked ("already borrowed") when a picture made by the worker was
    /// first turned into an image, because the image map was still borrowed for reading.
    #[test]
    fn a_picture_the_worker_made_becomes_an_image_without_a_borrow_panic() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("cover.png");
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .unwrap()
                .write_image_data(&[255u8; 16])
                .unwrap();
        }
        std::fs::write(&png, bytes).unwrap();
        let page = PageState::default();
        let video = PathBuf::from("/nonexistent/環境02_1-Xcodeをインストールする.mp4");
        assert!(page.image_of(&video).is_none());
        page.covers.locked().insert(video.clone(), Some(png));
        assert!(page.image_of(&video).is_some());
        assert!(page.image_of(&video).is_some(), "second time from the map");
        // A cover that could not be made, or whose file is gone, is no picture, not a panic.
        let other = PathBuf::from("/nonexistent/b.mp4");
        page.covers.locked().insert(other.clone(), None);
        assert!(page.image_of(&other).is_none());
        let gone = PathBuf::from("/nonexistent/c.mp4");
        page.covers
            .locked()
            .insert(gone.clone(), Some(dir.path().join("gone.png")));
        assert!(page.image_of(&gone).is_none());
    }

    #[test]
    fn a_row_finds_its_tab_whatever_way_the_index_spelled_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("clip.mp4"), b"video").unwrap();
        // The index may hold a path through a link (or `/var` for `/private/var`); the tab
        // always has the canonical one, and the row looks the tab up by that.
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let indexed = link.join("clip.mp4");
            let tab = crate::folder::canonical(&real.join("clip.mp4"));
            assert_ne!(indexed, tab);
            assert!(is_wanted(&crate::folder::canonical(&indexed), Some(&tab)));
            assert!(!is_wanted(
                &crate::folder::canonical(&indexed),
                Some(&real.join("other.mp4"))
            ));
        }
        assert!(!is_wanted(&real.join("clip.mp4"), None));
    }
}
