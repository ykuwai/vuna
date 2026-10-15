//! The "Video editing" page: the videos that have an edit remembered, and what its rows do.

use super::*;

/// A row of the "Video editing" page.
fn edit_row(l: &vuna_videoedit::Listed) -> VideoEditRow {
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
                .format("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_default();
    VideoEditRow {
        name: name.into(),
        folder: crate::dupes::short_folder(&e.path, &[], None, 36).into(),
        length: format!("{} / {}", Clock(e.kept), Clock(e.duration)).into(),
        when: when.into(),
        state: match e.state {
            EditState::Editing => 0,
            EditState::Exported => 1,
            EditState::Archived => 2,
        },
        missing: !l.exists,
    }
}

/// Tells the sidebar whether to show its "Video editing" entry.
pub(super) fn push_edit_flags(ui: &AppWindow) {
    let state = ui.global::<VideoEditsState>();
    state.set_available(video_edit_available());
    state.set_has_edits(edit_store().is_some_and(EditStore::has_any));
}

/// Fills the "Video editing" page with the videos that have an edit (the store, not a search of
/// any folder). Waiting saves are written first so the page is up to date.
pub(in crate::edit_host) fn sync_page(app: &App) {
    let ui = app.ui();
    let state = ui.global::<VideoEditsState>();
    let listed = match edit_store() {
        Some(store) => {
            store.flush();
            store.list()
        }
        None => Vec::new(),
    };
    // The question "discard the edit?" belongs to one row: if the rows moved under it, it goes.
    let paths: Vec<PathBuf> = listed.iter().map(|l| l.entry.path.clone()).collect();
    if *app.slot().listed.locked() != paths {
        state.set_confirm(-1);
    }
    *app.slot().listed.locked() = paths;
    push_edit_flags(&ui);
    let rows: Vec<VideoEditRow> = listed.iter().map(edit_row).collect();
    state.set_rows(ModelRc::new(VecModel::from(rows)));
}

impl App {
    fn listed_edit(&self, row: i32) -> Option<PathBuf> {
        let row = usize::try_from(row).ok()?;
        self.slot().listed.locked().get(row).cloned()
    }

    /// A row was clicked: the video opens in a tab of its own, and its editor with it.
    fn video_edits_open(&mut self, row: i32) {
        let Some(path) = self.listed_edit(row) else {
            return;
        };
        self.slot_mut().want_edit = Some((crate::folder::canonical(&path), Instant::now()));
        self.open_in_new_tab(&path);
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
            && self.tab().path.as_deref() == Some(want.as_path());
        if since.elapsed() > EDIT_WAIT || self.front_editor().is_some() {
            self.slot_mut().want_edit = None;
        } else if in_front && self.duration() > 0.0 {
            self.slot_mut().want_edit = None;
            self.video_edit_open();
        }
    }

    /// Archives the edit of a row, or brings an archived one back.
    fn video_edits_archive(&mut self, row: i32) {
        let (Some(path), Some(store)) = (self.listed_edit(row), edit_store()) else {
            return;
        };
        let archived = store
            .list()
            .iter()
            .any(|l| l.entry.path == path && l.entry.state == EditState::Archived);
        let to = if !archived {
            EditState::Archived
        } else if sidecar::read(&path)
            .ok()
            .flatten()
            .is_some_and(|sc| sc.exported.is_some())
        {
            EditState::Exported
        } else {
            EditState::Editing
        };
        store.set_state(&path, to);
        // An editor open on this video keeps in step.
        if let Some(e) = self.slot_mut().editor.as_mut().filter(|e| e.path == path) {
            e.loaded = sidecar::read(&path).ok().flatten();
            e.state = to;
        }
        self.video_edits_refresh();
    }

    /// Takes the video off the list. Its cuts stay next to it.
    fn video_edits_forget(&mut self, row: i32) {
        if let (Some(path), Some(store)) = (self.listed_edit(row), edit_store()) {
            store.forget(&path);
        }
        self.video_edits_refresh();
    }

    /// Throws the cuts away: the sidecar goes and so does the row. An editor open on the video
    /// starts over from the whole video. The video itself is not touched.
    fn video_edits_discard(&mut self, row: i32) {
        let (Some(path), Some(store)) = (self.listed_edit(row), edit_store()) else {
            return;
        };
        if let Err(e) = store.discard(&path) {
            tracing::warn!("edit of {} not discarded: {e}", path.display());
        }
        let slot = self.slot_mut();
        slot.kept.retain(|(p, _)| *p != path);
        if let Some(e) = slot
            .editor
            .as_mut()
            .filter(|e| e.path == path && !e.exporting())
        {
            e.edl = EditList::new(e.edl.duration());
            e.view = (0.0, e.edl.duration());
            e.loaded = None;
            e.state = EditState::Editing;
            e.selected.clear();
            e.anchor = None;
            e.range = None;
            e.mark_in = None;
            e.version += 1;
            e.pushed = None;
        }
        self.video_edits_refresh();
        self.video_edit_sync();
    }

    fn video_edits_refresh(&self) {
        self.ui().global::<VideoEditsState>().set_confirm(-1);
        sync_page(self);
    }
}

/// Connects the page's callbacks.
pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let pages = ui.global::<VideoEditsState>();
    push_edit_flags(ui);
    let a = app.clone();
    pages.on_open(move |row| a.borrow_mut().video_edits_open(row));
    let a = app.clone();
    pages.on_archive(move |row| a.borrow_mut().video_edits_archive(row));
    let a = app.clone();
    pages.on_forget(move |row| a.borrow_mut().video_edits_forget(row));
    let a = app.clone();
    pages.on_discard(move |row| a.borrow_mut().video_edits_discard(row));
}
