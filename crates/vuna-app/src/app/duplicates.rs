//! The duplicates page and the cleanup, on the window's side (D-069). The scan and its results
//! are in `crate::dupes` and shared by all windows; here are what one window shows and asks: the
//! copy chosen to keep in each group, the order, the group picked with the keys, and the
//! confirmation before the extra copies go to the trash.

use super::App;
use crate::dupes::{self, GroupView, Status};
use crate::home::Page;
use crate::{DupeCopyItem, DupeGroupItem, DupeState, Strings};
use slint::platform::Key;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::Clock;
use vuna_library::{CleanupOutcome, CleanupPlan, Library, Phase, Refusal};

/// The confirmation's "Move to the trash" ignores presses for this long after it opens, so a
/// double click or a key held down cannot land on it.
const ARM_AFTER: Duration = Duration::from_millis(450);
/// Folders in the list are shortened to about this many characters.
const FOLDER_WIDTH: usize = 64;
/// Groups whose copies are checked for what took the scan a moment: the first scan of a
/// session starts this long after the window opens, out of the way of the first video.
pub const FIRST_SCAN_AFTER: Duration = Duration::from_secs(6);

/// A confirmation waiting for an answer.
struct Confirm {
    hash: String,
    plan: CleanupPlan,
    opened: Instant,
}

/// A cleanup that ended, waiting for the UI thread.
struct Done {
    plan: CleanupPlan,
    outcome: CleanupOutcome,
}

/// What one window keeps for the duplicates page.
#[derive(Default)]
pub struct State {
    /// The copy chosen to keep, by group (the hash), where the user changed the proposal.
    keep: HashMap<String, PathBuf>,
    /// 0 by what can be freed, 1 by name.
    sort: u8,
    /// The group picked with the keys.
    selected: Option<String>,
    /// The hashes of the groups in the order they are shown, so a row number means a group.
    order: RefCell<Vec<String>>,
    /// What the lists were last built from: the groups' identity and `rev`.
    applied: Cell<(usize, u64)>,
    /// Grows with every change the user makes here (a copy chosen, the order).
    rev: Cell<u64>,
    confirm: Option<Confirm>,
    done: Arc<Mutex<Vec<Done>>>,
    /// The open tabs and whether one plays, as last told to `crate::dupes`.
    reported: RefCell<(Vec<PathBuf>, bool)>,
}

/// What the scan tells the windows: progress and pictures now and then, and, when it ends, every
/// window rebuilds its lists (a card shows "in 2 places").
pub fn notify() -> dupes::Notify {
    Arc::new(|finished| {
        let _ = slint::invoke_from_event_loop(move || {
            crate::windows::each_ui(|ui| ui.invoke_sync_tick());
            if finished {
                crate::windows::each_other_app(|a| a.refresh_history());
            }
        });
    })
}

/// Starts the scan (or asks a running one to go round again). Returns at once.
pub fn start_scan(library: Option<Arc<Library>>) {
    if let Some(lib) = library {
        dupes::get().request(lib, notify());
    }
}

fn phase_index(phase: Phase) -> i32 {
    match phase {
        Phase::Listing => 0,
        Phase::Sampling => 1,
        Phase::Hashing => 2,
        Phase::Probing => 3,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl App {
    /// Tells the scan which files are open in this window's tabs (nothing open may be trashed)
    /// and whether one plays (the scan waits). Only when something changed.
    pub(super) fn report_open_tabs(&self) {
        let paths: Vec<PathBuf> = self.tabs.iter().filter_map(|t| t.path.clone()).collect();
        let playing = self
            .tabs
            .iter()
            .any(|t| t.path.is_some() && !t.state.paused && !t.state.eof);
        let mut last = self.dupes.reported.borrow_mut();
        if last.0 != paths || last.1 != playing {
            dupes::get().set_open(self.window, &paths, playing);
            *last = (paths, playing);
        }
    }

    /// The page in front is the duplicates page.
    fn on_dupes_page(&self) -> bool {
        self.showing_home && self.page == Page::Duplicates
    }

    /// A visit to the page: look again if the last look is old.
    pub(super) fn dupes_page_shown(&self) {
        if dupes::get().stale() {
            start_scan(self.library.clone());
        }
    }

    fn group_at(&self, index: usize) -> Option<GroupView> {
        let hash = self.dupes.order.borrow().get(index)?.clone();
        self.group_named(&hash)
    }

    fn group_named(&self, hash: &str) -> Option<GroupView> {
        dupes::get()
            .snapshot()
            .groups
            .iter()
            .find(|g| g.group.hash == hash)
            .cloned()
    }

    /// The copy that stays in `g`: the one the user picked, else the proposal.
    fn keep_of(&self, g: &GroupView) -> PathBuf {
        self.dupes
            .keep
            .get(&g.group.hash)
            .filter(|p| g.group.copies.iter().any(|c| c.path == **p))
            .cloned()
            .unwrap_or_else(|| g.group.copies[0].path.clone())
    }

    /// Fills the page's lists and progress (from `view::sync`). The groups are rebuilt only when
    /// they or the user's choices changed.
    pub(super) fn sync_dupes(&self) {
        if !self.on_dupes_page() {
            self.dupes.applied.set((usize::MAX, 0));
            return;
        }
        // Just arrived: look again if the last look is old.
        if matches!(self.dupes.applied.get(), (0 | usize::MAX, 0)) {
            self.dupes_page_shown();
        }
        let ui = self.ui();
        let state = ui.global::<DupeState>();
        let snap = dupes::get().snapshot();
        match snap.status {
            Status::Scanning(p) => {
                state.set_scanning(true);
                state.set_phase(phase_index(p.phase));
                state.set_done(p.done as i32);
                state.set_of(p.total as i32);
                state.set_paused(dupes::get().is_paused());
            }
            Status::Idle | Status::Ready => {
                state.set_scanning(false);
                state.set_paused(false);
            }
        }
        // Without a library nothing is ever scanned: say there is nothing, not "looking".
        state.set_ready(self.library.is_none() || !matches!(snap.status, Status::Idle));

        let key = (Arc::as_ptr(&snap.groups) as usize, self.dupes.rev.get());
        if self.dupes.applied.get() == key {
            return;
        }
        self.dupes.applied.set(key);
        let mut views: Vec<&GroupView> = snap.groups.iter().collect();
        if self.dupes.sort == 1 {
            views.sort_by(|a, b| {
                crate::folder::natural_cmp(
                    &file_name(&self.keep_of(a)),
                    &file_name(&self.keep_of(b)),
                )
            });
        }
        *self.dupes.order.borrow_mut() = views.iter().map(|g| g.group.hash.clone()).collect();
        let home = directories::UserDirs::new().map(|d| d.home_dir().to_path_buf());
        // The folders in the sidebar, as the scan spells them.
        let roots: Vec<PathBuf> = self
            .home
            .lock()
            .unwrap()
            .saved
            .iter()
            .map(|(p, _)| dunce::canonicalize(p).unwrap_or_else(|_| p.clone()))
            .collect();
        let mut images = self.thumb_images.borrow_mut();
        // What would go to the trash with the copies as they are kept now.
        let mut freed = 0u64;
        let mut items = Vec::with_capacity(views.len());
        for g in &views {
            let keep = self.keep_of(g);
            let suggested = keep == g.group.copies[0].path;
            let mut victims = 0;
            let mut reclaim = 0;
            let copies: Vec<DupeCopyItem> = g
                .group
                .copies
                .iter()
                .map(|c| {
                    let kept = c.path == keep;
                    if !kept && !c.linked() {
                        victims += 1;
                        reclaim += c.size;
                    }
                    DupeCopyItem {
                        name: file_name(&c.path).into(),
                        folder: dupes::short_folder(&c.path, &roots, home.as_deref(), FOLDER_WIDTH)
                            .into(),
                        meta: dupes::describe(c).into(),
                        kept,
                        suggested: kept && suggested,
                        linked: c.linked(),
                    }
                })
                .collect();
            freed += reclaim;
            let thumb = g.thumb.as_ref().and_then(|p| {
                if let Some(img) = images.get(p) {
                    return Some(img.clone());
                }
                let img = slint::Image::load_from_path(p).ok()?;
                images.insert(p.clone(), img.clone());
                Some(img)
            });
            items.push(DupeGroupItem {
                title: file_name(&keep).into(),
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                duration: g.group.copies[0]
                    .info
                    .duration
                    .map(|d| Clock(d).to_string())
                    .unwrap_or_default()
                    .into(),
                copies: ModelRc::new(VecModel::from(copies)),
                victims,
                reclaim: dupes::format_size(reclaim).into(),
                can_trash: victims > 0,
                selected: self.dupes.selected.as_deref() == Some(g.group.hash.as_str()),
            });
        }
        state.set_group_count(items.len() as i32);
        state.set_total(dupes::format_size(freed).into());
        state.set_sort(i32::from(self.dupes.sort));
        // Updated in place, so a group keeps its hover and the page keeps its place while the
        // list changes (a picked copy, a picture arriving, a group gone).
        match state
            .get_groups()
            .as_any()
            .downcast_ref::<VecModel<DupeGroupItem>>()
        {
            Some(model) => {
                for (i, item) in items.iter().cloned().enumerate() {
                    if i >= model.row_count() {
                        model.push(item);
                    } else if model.row_data(i).as_ref() != Some(&item) {
                        model.set_row_data(i, item);
                    }
                }
                while model.row_count() > items.len() {
                    model.remove(model.row_count() - 1);
                }
            }
            None => state.set_groups(ModelRc::new(VecModel::from(items))),
        }
    }

    fn bump_dupes(&self) {
        self.dupes.rev.set(self.dupes.rev.get() + 1);
    }

    /// The sort chips.
    pub fn dupe_set_sort(&mut self, sort: i32) {
        self.dupes.sort = u8::from(sort == 1);
        self.bump_dupes();
        self.sync();
    }

    /// A copy was clicked: keep this one.
    pub fn dupe_choose(&mut self, group: usize, copy: usize) {
        let Some(g) = self.group_at(group) else {
            return;
        };
        let Some(c) = g.group.copies.get(copy) else {
            return;
        };
        self.dupes.keep.insert(g.group.hash.clone(), c.path.clone());
        self.dupes.selected = Some(g.group.hash);
        self.bump_dupes();
        self.sync();
    }

    /// The picture: play the copy that stays.
    pub fn dupe_open(&mut self, group: usize) {
        if let Some(g) = self.group_at(group) {
            let keep = self.keep_of(&g);
            self.open(&keep);
        }
    }

    /// The path of a copy, for the right-click menu.
    pub(super) fn dupe_copy_path(&self, group: usize, copy: usize) -> Option<PathBuf> {
        self.group_at(group)?
            .group
            .copies
            .get(copy)
            .map(|c| c.path.clone())
    }

    /// The button under a group: work out what would go, and ask.
    pub fn dupe_ask_trash(&mut self, group: usize) {
        let Some(g) = self.group_at(group) else {
            return;
        };
        self.report_open_tabs();
        let keep = self.keep_of(&g);
        let victims: Vec<PathBuf> = g
            .group
            .copies
            .iter()
            .filter(|c| c.path != keep && !c.linked())
            .map(|c| c.path.clone())
            .collect();
        let open = |p: &Path| dupes::get().is_open(p);
        match vuna_library::plan_cleanup(&g.group, &keep, &victims, &open) {
            Ok(plan) => {
                let ui = self.ui();
                let state = ui.global::<DupeState>();
                state.set_confirm_count(plan.victims.len() as i32);
                state.set_confirm_keep(plan.keep.display().to_string().into());
                let paths: Vec<SharedString> = plan
                    .victims
                    .iter()
                    .map(|p| p.display().to_string().into())
                    .collect();
                state.set_confirm_paths(ModelRc::new(VecModel::from(paths)));
                state.set_confirm_size(dupes::format_size(plan.bytes).into());
                // Cancel has the focus: Enter alone can never trash anything.
                state.set_confirm_focus(0);
                state.set_confirm_open(true);
                self.dupes.confirm = Some(Confirm {
                    hash: g.group.hash,
                    plan,
                    opened: Instant::now(),
                });
            }
            Err(refusal) => self.dupe_refused(&refusal),
        }
    }

    pub fn dupe_confirm_open(&self) -> bool {
        self.dupes.confirm.is_some()
    }

    fn close_confirm(&mut self) {
        self.dupes.confirm = None;
        self.ui().global::<DupeState>().set_confirm_open(false);
    }

    /// Cancel, Esc, or a click outside the dialog.
    pub fn dupe_confirm_no(&mut self) {
        self.close_confirm();
    }

    /// "Move to the trash" was pressed. Checks the choice again against the newest data, then
    /// hands the work to a thread: it reads the files, which can take a while.
    pub fn dupe_confirm_yes(&mut self) {
        let Some(c) = &self.dupes.confirm else {
            return;
        };
        if c.opened.elapsed() < ARM_AFTER {
            return;
        }
        let Some(c) = self.dupes.confirm.take() else {
            return;
        };
        self.ui().global::<DupeState>().set_confirm_open(false);
        let (Some(lib), Some(g)) = (self.library.clone(), self.group_named(&c.hash)) else {
            return;
        };
        self.report_open_tabs();
        let open = |p: &Path| dupes::get().is_open(p);
        let plan = match vuna_library::plan_cleanup(&g.group, &c.plan.keep, &c.plan.victims, &open)
        {
            Ok(plan) => plan,
            Err(refusal) => return self.dupe_refused(&refusal),
        };
        let (done, ui, group) = (self.dupes.done.clone(), self.ui.clone(), g.group.clone());
        std::thread::spawn(move || {
            let outcome = vuna_library::execute_cleanup(
                &lib,
                &group,
                &plan,
                &dupes::TrashCan,
                &|p| dupes::get().is_open(p),
                &AtomicBool::new(false),
            );
            done.lock().unwrap().push(Done { plan, outcome });
            super::tick(&ui);
        });
    }

    /// A note for a choice that was refused, before anything was touched.
    fn dupe_refused(&self, refusal: &Refusal) {
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        self.note(match refusal {
            Refusal::Playing(_) => strings.get_dupes_playing(),
            Refusal::Linked(_) => strings.get_dupes_linked(),
            Refusal::NothingChosen | Refusal::WouldRemoveLastCopy => strings.get_dupes_nothing(),
            _ => strings.get_dupes_changed(),
        });
    }

    /// Cleanups that ended (from `App::sync`): tell the user, and bring the page and the cards
    /// up to date without waiting for another scan.
    pub(super) fn finish_dupe_cleanups(&mut self) {
        let done: Vec<Done> = std::mem::take(&mut *self.dupes.done.lock().unwrap());
        for d in done {
            let ui = self.ui();
            let strings = ui.global::<Strings>();
            let Done { plan, outcome } = d;
            let mut look_again = false;
            if !outcome.trashed.is_empty() {
                dupes::get().remove(&outcome.trashed);
            }
            let text = if let Some((_, why)) = outcome.refused.first() {
                look_again = !matches!(why, Refusal::Playing(_) | Refusal::Linked(_));
                match why {
                    Refusal::Playing(_) => strings.get_dupes_playing(),
                    Refusal::Linked(_) => strings.get_dupes_linked(),
                    _ => strings.get_dupes_changed(),
                }
            } else if !outcome.failed.is_empty() {
                tracing::warn!("trash: {:?}", outcome.failed);
                strings.get_dupes_failed()
            } else {
                let bytes = plan.bytes;
                strings.invoke_dupes_moved(
                    outcome.trashed.len() as i32,
                    dupes::format_size(bytes).into(),
                )
            };
            self.note(text);
            if look_again {
                // What the page showed was out of date: find out what is true.
                start_scan(self.library.clone());
            }
            self.bump_dupes();
            self.refresh_history();
            crate::windows::each_other_app(|a| {
                a.bump_dupes();
                a.refresh_history();
            });
        }
    }

    /// Keys on the duplicates page and in its dialog. `text` is the key as Slint names it; no
    /// modifier is held. True when the key was used.
    pub fn dupe_key(&mut self, text: &str) -> bool {
        if !self.on_dupes_page() {
            return false;
        }
        let is = |k: Key| text == SharedString::from(k).as_str();
        let ui = self.ui();
        let state = ui.global::<DupeState>();
        if state.get_confirm_open() {
            // The dialog has the keyboard. Left, Right and Tab move between its two buttons;
            // Enter presses the one with the ring, which starts as Cancel.
            if is(Key::LeftArrow) || is(Key::RightArrow) || is(Key::Tab) || is(Key::Backtab) {
                state.set_confirm_focus(1 - state.get_confirm_focus());
            } else if is(Key::Return) {
                if state.get_confirm_focus() == 1 {
                    self.dupe_confirm_yes();
                } else {
                    self.dupe_confirm_no();
                }
            }
            return true;
        }
        let count = self.dupes.order.borrow().len();
        if count == 0 {
            return false;
        }
        let selected = self
            .dupes
            .selected
            .as_ref()
            .and_then(|h| self.dupes.order.borrow().iter().position(|o| o == h));
        if is(Key::DownArrow) || is(Key::UpArrow) {
            let next = match (selected, is(Key::DownArrow)) {
                (None, _) => 0,
                (Some(i), true) => (i + 1).min(count - 1),
                (Some(i), false) => i.saturating_sub(1),
            };
            self.dupes.selected = self.dupes.order.borrow().get(next).cloned();
            self.bump_dupes();
            self.sync();
            return true;
        }
        let Some(at) = selected else {
            return false;
        };
        if is(Key::LeftArrow) || is(Key::RightArrow) {
            if let Some(g) = self.group_at(at) {
                let keep = self.keep_of(&g);
                let now = g
                    .group
                    .copies
                    .iter()
                    .position(|c| c.path == keep)
                    .unwrap_or(0);
                let n = g.group.copies.len();
                let next = if is(Key::RightArrow) {
                    (now + 1) % n
                } else {
                    (now + n - 1) % n
                };
                self.dupe_choose(at, next);
            }
            return true;
        }
        if is(Key::Return) {
            self.dupe_ask_trash(at);
            return true;
        }
        false
    }
}
