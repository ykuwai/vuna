//! The keyboard focus on the cards of a listing: the arrow keys walk over the cards, Space picks
//! the one the focus is on, Enter opens it, Delete moves it to the trash. The focus is one file
//! (kept by path, so a list that is sorted again, refreshed or gliding keeps it) and is let go
//! when the page changes, when its file leaves the page and with Esc.
//!
//! The folder page's rows are laid out by Rust (`photo::glide`), so a walk over them reads the
//! layout, never a widget, and a card far outside the window is as easy to reach as one in it.
//! The card pages (History, Favorites, a playlist) are placed by the window itself in a fixed
//! number of columns, which the grid says (`TileFocus.columns`). The pure part is `tilenav`.
//! Which keys reach here is the keymap's business (`tile-*` actions); the search results keep
//! their own keyboard row (D-059).

use super::App;
use super::scroll::{ScrollKind, ScrollTarget};
use crate::codes::Section;
use crate::home::Page;
use crate::sync::MutexExt;
use crate::tilenav::{self, Columns, Dir, Grid, Justified};
use crate::view::photo_grid::key_of;
use crate::{CardEdit, FilterState, TileFocus};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// The focused card.
#[derive(Clone, Debug, PartialEq)]
struct Focus {
    path: PathBuf,
    /// Where an up or down walk started in x, kept so a walk down a ragged column does not drift.
    goal_x: Option<f32>,
}

/// The window's keyboard focus on cards.
#[derive(Default)]
pub struct State {
    focus: RefCell<Option<Focus>>,
    /// The subfolder tile the keyboard is on (its place among the page's subfolders), instead of
    /// a card: Tab and the arrow keys walk over the folders first, then the cards.
    folder: std::cell::Cell<Option<usize>>,
    /// The card opened last on this page: the focus starts there when an arrow key is pressed
    /// with nothing focused.
    last_opened: RefCell<Option<PathBuf>>,
    /// The page's data version the focus was last checked against.
    version: std::cell::Cell<u64>,
}

/// How the cards of the page in front are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The folder page: justified rows laid out by Rust.
    Justified,
    /// History, Favorites, a playlist: columns the window places.
    Cards,
}

/// A walk.
#[derive(Clone, Copy, Debug)]
enum Op {
    Step(Dir),
    First,
    Last,
    /// A page up or down of the focus (the page itself scrolls by the scroll keys).
    Page(bool),
}

/// Where a walk ends.
struct Landing {
    /// The card it lands on, as a row of the page's list.
    row: usize,
    path: PathBuf,
    goal_x: Option<f32>,
    /// The card the walk left, when there was one.
    from: Option<usize>,
    /// Where the card is in the folder page's grid (top, height), for scrolling it into view.
    rect: Option<(f32, f32)>,
}

/// How far a page key scrolls, as a share of the view (as `ScrollKeys.page-share`).
const PAGE_SHARE: f32 = 0.9;
/// The height of what is above the cards of a card page, which is not known here: about the
/// page's heading and its padding, to tell which row is the first in view.
const CARDS_TOP: f32 = 70.0;

impl App {
    /// The cards of the page in front can take the keyboard focus, and no sheet, menu or text
    /// field is in the way.
    fn tiles_kind(&self) -> Option<Kind> {
        if !self.showing_home || self.overlay_exists() {
            return None;
        }
        let ui = self.ui();
        if ScrollTarget::front(ui.get_prefs_open(), ui.get_shortcuts_open()) != ScrollTarget::Page
            || ui.get_menu_open()
            || ui.global::<CardEdit>().get_path() != ""
            || ui.global::<FilterState>().get_open()
            || ui.global::<FilterState>().get_sort_open()
            || ui.global::<FilterState>().get_folder_sort_open()
        {
            return None;
        }
        match self.page {
            // The list view is a single column of rows, walked as a column of cards.
            Page::Folder(_) if self.folder_list_view() => Some(Kind::Cards),
            Page::Folder(_) => Some(Kind::Justified),
            Page::History
            | Page::Favorites
            | Page::FavoriteVideos
            | Page::FavoriteScenes
            | Page::Playlist(_)
            | Page::MixDetail(_) => Some(Kind::Cards),
            _ => None,
        }
    }

    /// The card the focus is on, as a row of the page's list.
    fn tile_row(&self) -> Option<usize> {
        let path = self.tiles.focus.borrow().as_ref()?.path.clone();
        let home = self.home.locked();
        if home.page != self.page {
            return None;
        }
        home.page_videos.iter().position(|e| e.path == path)
    }

    /// Whether a card has the focus on a page that shows them (what Space and the page keys ask
    /// before they do more than they did before the focus existed).
    pub fn tile_focused(&self) -> bool {
        self.tiles_kind().is_some() && self.tile_row().is_some()
    }

    /// Works out where `op` leads from the focus. `None` when the page has no cards.
    fn tile_plan(&self, kind: Kind, op: Op) -> Option<Landing> {
        let home = self.home.locked();
        if home.page != self.page || home.page_videos.is_empty() {
            return None;
        }
        let list = &home.page_videos;
        let focus = self.tiles.focus.borrow().clone();
        let opened = self.tiles.last_opened.borrow().clone();
        let goal = focus.as_ref().and_then(|f| f.goal_x);
        match kind {
            Kind::Justified => {
                let photos = self.view.photos.borrow();
                let (layout, items) = photos.section.grid();
                let cards = photos.section.cards();
                let grid = Justified { layout, items };
                if grid.len() == 0 {
                    return None;
                }
                let index_of = |p: &Path| photos.section.index_of(&key_of(p));
                let (_, above, view_h) = photos.section.view();
                let from = focus.as_ref().and_then(|f| index_of(&f.path));
                let start = || {
                    opened
                        .as_deref()
                        .and_then(index_of)
                        .or_else(|| tilenav::first_in_view(&grid, above))
                };
                let (to, goal_x) = match (op, from) {
                    (Op::First, _) => (0, None),
                    (Op::Last, _) => (grid.len() - 1, None),
                    (Op::Step(dir), Some(f)) => tilenav::step(&grid, f, dir, goal),
                    (Op::Page(down), Some(f)) => {
                        let by = view_h * PAGE_SHARE * if down { 1.0 } else { -1.0 };
                        let top = (above + by).clamp(0.0, (layout.height - view_h).max(0.0));
                        let to =
                            tilenav::follow_page(&grid, f, above, top, view_h, goal).unwrap_or(f);
                        (to, goal)
                    }
                    (_, None) => (start()?, None),
                };
                let model = cards.get(to)?.model;
                Some(Landing {
                    row: model,
                    path: list.get(model)?.path.clone(),
                    goal_x,
                    from: from.and_then(|f| cards.get(f)).map(|c| c.model),
                    rect: grid.cell(to).map(|c| (c.y, c.h)),
                })
            }
            Kind::Cards => {
                let ui = self.ui();
                let g = ui.global::<TileFocus>();
                let columns = usize::try_from(g.get_columns()).unwrap_or(1).max(1);
                let pitch = g.get_row_pitch().max(1.0);
                let grid = Columns {
                    len: list.len(),
                    columns,
                    cell_w: 1.0,
                    cell_h: pitch,
                };
                let from = focus
                    .as_ref()
                    .and_then(|f| list.iter().position(|e| e.path == f.path));
                // The window's height stands in for the page's view: about what the page shows.
                let win_h = ui.window().size().height as f32 / ui.window().scale_factor();
                let view_h = (win_h - 120.0).max(pitch);
                let start = || {
                    opened
                        .as_deref()
                        .and_then(|p| list.iter().position(|e| e.path == p))
                        .or_else(|| {
                            // The first row that is fully in view, estimated from the scroll.
                            let top = (-ui.get_home_scroll() - CARDS_TOP).max(0.0);
                            let row = (top / pitch).ceil() as usize;
                            Some((row * columns).min(list.len() - 1))
                        })
                };
                let (to, goal_x) = match (op, from) {
                    (Op::First, _) => (0, None),
                    (Op::Last, _) => (list.len() - 1, None),
                    (Op::Step(dir), Some(f)) => tilenav::step(&grid, f, dir, goal),
                    (Op::Page(down), Some(f)) => {
                        let rows = ((view_h * PAGE_SHARE / pitch) as usize).max(1);
                        let by = rows * columns;
                        let to = if down {
                            (f + by).min(list.len() - 1)
                        } else {
                            f.saturating_sub(by)
                        };
                        (to, goal)
                    }
                    (_, None) => (start()?, None),
                };
                Some(Landing {
                    row: to,
                    path: list.get(to)?.path.clone(),
                    goal_x,
                    from,
                    rect: None,
                })
            }
        }
    }

    /// Puts the focus on the card `plan` landed on and tells the window; `reveal` asks the page
    /// to scroll it into view.
    fn tile_apply(&self, kind: Kind, plan: &Landing, reveal: bool) {
        *self.tiles.focus.borrow_mut() = Some(Focus {
            path: plan.path.clone(),
            goal_x: plan.goal_x,
        });
        self.tiles.folder.set(None);
        let ui = self.ui();
        let g = ui.global::<TileFocus>();
        g.set_folder(-1);
        g.set_path(plan.path.to_string_lossy().as_ref().into());
        g.set_index(plan.row as i32);
        g.set_cards(kind == Kind::Cards);
        if let Some((y, h)) = plan.rect {
            g.set_rect_y(y);
            g.set_rect_h(h);
        } else {
            g.set_rect_h(0.0);
        }
        if reveal {
            g.set_serial(g.get_serial().wrapping_add(1));
        }
        // The listing has the keyboard now, not a search box.
        ui.invoke_focus_keys();
        self.update_panel();
    }

    /// An arrow key. Returns false when the page has no cards for it (or a sheet is in front),
    /// and the key does what it did before the focus existed. With `extend` (Shift) the cards
    /// the focus passes over are picked as a span from the anchor.
    pub fn tile_key(&mut self, dir: Dir, extend: bool) -> bool {
        let Some(kind) = self.tiles_kind() else {
            return false;
        };
        if let Some(at) = self.tiles.folder.get() {
            return self.folder_key(kind, at, dir);
        }
        let Some(plan) = self.tile_plan(kind, Op::Step(dir)) else {
            return false;
        };
        // Up (or left) from the first card goes on to the folders above.
        if plan.from == Some(plan.row)
            && matches!(dir, Dir::Up | Dir::Left)
            && !extend
            && self.folder_count() > 0
        {
            self.focus_folder(self.folder_count() - 1);
            return true;
        }
        if extend && let Some(from) = plan.from {
            self.pick_span_from(from, plan.row);
        }
        self.tile_apply(kind, &plan, true);
        true
    }

    /// How many subfolder tiles the page in front shows (0 off the folder page).
    fn folder_count(&self) -> usize {
        if self.tiles_kind().is_none() || !matches!(self.page, Page::Folder(_)) {
            return 0;
        }
        self.view.tile_paths.borrow().len()
    }

    /// Puts the keyboard on subfolder tile `at`, and asks the page to bring it into view.
    fn focus_folder(&self, at: usize) {
        *self.tiles.focus.borrow_mut() = None;
        self.tiles.folder.set(Some(at));
        let ui = self.ui();
        let g = ui.global::<TileFocus>();
        g.set_path("".into());
        g.set_index(-1);
        g.set_rect_h(0.0);
        g.set_folder(at as i32);
        g.set_folder_serial(g.get_folder_serial().wrapping_add(1));
        ui.invoke_focus_keys();
        self.update_panel();
    }

    /// An arrow key with the keyboard on subfolder tile `at`: left and right to the neighbour,
    /// up and down by a row of the grid; down from the last row goes on to the first card.
    fn folder_key(&mut self, kind: Kind, at: usize, dir: Dir) -> bool {
        let count = self.folder_count();
        if count == 0 {
            return false;
        }
        let columns = usize::try_from(self.ui().global::<TileFocus>().get_folder_columns())
            .unwrap_or(1)
            .max(1);
        let to = match dir {
            Dir::Left => at.checked_sub(1),
            Dir::Right => (at + 1 < count).then_some(at + 1),
            Dir::Up => at.checked_sub(columns),
            Dir::Down => (at + columns < count).then_some(at + columns),
        };
        match to {
            Some(to) => self.focus_folder(to),
            // Past the last row: onto the cards, when there are some.
            None if matches!(dir, Dir::Down | Dir::Right)
                && (at + columns >= count || dir == Dir::Right) =>
            {
                if let Some(plan) = self.landing_for_row(kind, 0) {
                    self.tile_apply(kind, &plan, true);
                }
            }
            None => {}
        }
        true
    }

    /// Where the card of `row` of the page's list is, for putting the focus on it.
    fn landing_for_row(&self, kind: Kind, row: usize) -> Option<Landing> {
        let home = self.home.locked();
        if home.page != self.page {
            return None;
        }
        let path = home.page_videos.get(row)?.path.clone();
        let rect = match kind {
            Kind::Justified => {
                let photos = self.view.photos.borrow();
                let (layout, items) = photos.section.grid();
                let at = photos.section.index_of(&key_of(&path))?;
                Justified { layout, items }.cell(at).map(|c| (c.y, c.h))
            }
            Kind::Cards => None,
        };
        Some(Landing {
            row,
            path,
            goal_x: None,
            from: None,
            rect,
        })
    }

    /// How many things the page in front has for Tab to walk over: its subfolders and cards.
    pub fn page_stop_count(&self) -> usize {
        let Some(_) = self.tiles_kind() else {
            return 0;
        };
        let cards = {
            let home = self.home.locked();
            if home.page == self.page {
                home.page_videos.len()
            } else {
                0
            }
        };
        self.folder_count() + cards
    }

    /// Puts the keyboard on item `at` of the page: a subfolder, then a card. False when there
    /// is no such item (a card that is hidden is not in the grid).
    fn tab_to(&mut self, kind: Kind, at: usize) -> bool {
        let folders = self.folder_count();
        if at < folders {
            self.focus_folder(at);
            return true;
        }
        match self.landing_for_row(kind, at - folders) {
            Some(plan) => {
                self.tile_apply(kind, &plan, true);
                true
            }
            None => false,
        }
    }

    /// Tab (or Shift+Tab with `forward` false) with the keyboard on the page: it goes to the
    /// next item, the subfolders first and then the cards. At the last (or the first) it lets
    /// go and returns false, and Tab goes on to the next control of the window. With no item
    /// chosen yet Tab takes the first one, and Shift+Tab goes on to the previous control.
    pub fn tab_step(&mut self, forward: bool) -> bool {
        let Some(kind) = self.tiles_kind() else {
            return false;
        };
        let total = self.page_stop_count();
        if total == 0 {
            return false;
        }
        let folders = self.folder_count();
        let here = match self.tiles.folder.get() {
            Some(at) => Some(at),
            None => self.tile_row().map(|row| folders + row),
        };
        let mut next = match (here, forward) {
            (Some(at), true) => at + 1,
            (Some(at), false) => match at.checked_sub(1) {
                Some(prev) => prev,
                None => {
                    self.drop_tile_focus();
                    return false;
                }
            },
            (None, true) => 0,
            (None, false) => return false,
        };
        // A card the grid does not hold (one that is hidden) is passed over.
        while next < total {
            if self.tab_to(kind, next) {
                return true;
            }
            if forward {
                next += 1;
            } else if let Some(prev) = next.checked_sub(1) {
                next = prev;
            } else {
                break;
            }
        }
        self.drop_tile_focus();
        false
    }

    /// The keyboard came to the page by Tab (by Shift+Tab with `back`): it starts at the first
    /// item, or at the last.
    pub fn tab_enter(&mut self, back: bool) {
        let Some(kind) = self.tiles_kind() else {
            return;
        };
        let total = self.page_stop_count();
        if total == 0 {
            return;
        }
        let order: Vec<usize> = if back {
            (0..total).rev().collect()
        } else {
            (0..total).collect()
        };
        for at in order {
            if self.tab_to(kind, at) {
                return;
            }
        }
    }

    /// Home and End with a card focused: the focus goes to the first or the last card (the page
    /// scrolls by itself). Nothing when no card is focused.
    pub fn tile_edge(&mut self, last: bool) {
        if !self.tile_focused() {
            return;
        }
        let Some(kind) = self.tiles_kind() else {
            return;
        };
        let op = if last { Op::Last } else { Op::First };
        if let Some(plan) = self.tile_plan(kind, op) {
            self.tile_apply(kind, &plan, false);
        }
    }

    /// Page Up and Page Down with a card focused: the focus moves by about the page's height,
    /// into the part of the window the page scrolls to.
    pub fn tile_page(&mut self, down: bool) {
        if !self.tile_focused() {
            return;
        }
        let Some(kind) = self.tiles_kind() else {
            return;
        };
        if let Some(plan) = self.tile_plan(kind, Op::Page(down)) {
            self.tile_apply(kind, &plan, false);
        }
    }

    /// Space (or Shift+Space for the span) on the focused card. False when no card is focused:
    /// the key then scrolls the page as it did before.
    pub fn tile_toggle(&mut self, span: bool) -> bool {
        if self.tiles_kind().is_none() {
            return false;
        }
        let Some(row) = self.tile_row() else {
            return false;
        };
        self.pick_card(Section::PageGrid.to_i32(), row as i32, i32::from(span));
        true
    }

    /// Enter on the focused card: it opens as a click opens it (a video in a tab, a photo over
    /// the page).
    pub fn tile_enter(&mut self) -> bool {
        if self.tiles_kind().is_none() {
            return false;
        }
        if let Some(at) = self.tiles.folder.get() {
            self.open_subfolder(at);
            return true;
        }
        let Some(row) = self.tile_row() else {
            return false;
        };
        self.open_card(Section::PageGrid, row);
        true
    }

    /// Delete on a focused card with nothing picked: it is picked alone and goes to the trash.
    pub fn tile_trash(&mut self) -> bool {
        if self.tiles_kind().is_none() || self.has_picked() {
            return false;
        }
        // The card with the keyboard, else the one whose preview is playing under the pointer.
        let hovered = self
            .preview
            .as_ref()
            .and_then(|p| p.key)
            .filter(|k| k.section == Section::PageGrid)
            .map(|k| k.index);
        let Some(row) = self.tile_row().or(hovered) else {
            return false;
        };
        if !self.pick_only_at(row) {
            return false;
        }
        self.trash_selection_now()
    }

    /// Esc, after the picked cards are let go: lets go of the focus. False when there was none.
    pub fn clear_tile_focus(&mut self) -> bool {
        if self.tiles.focus.borrow().is_none() && self.tiles.folder.get().is_none() {
            return false;
        }
        self.drop_tile_focus();
        true
    }

    /// The file of the card the keyboard is on, when the page in front shows it.
    pub(super) fn focused_tile_path(&self) -> Option<PathBuf> {
        self.tiles_kind()?;
        self.tile_row()?;
        self.tiles.focus.borrow().as_ref().map(|f| f.path.clone())
    }

    /// The page is laid out another way: the focus was placed by the old layout.
    pub(super) fn drop_tile_focus_for_view(&self) {
        self.drop_tile_focus();
    }

    fn drop_tile_focus(&self) {
        *self.tiles.focus.borrow_mut() = None;
        self.tiles.folder.set(None);
        let ui = self.ui();
        let g = ui.global::<TileFocus>();
        g.set_folder(-1);
        g.set_path("".into());
        g.set_index(-1);
        g.set_rect_h(0.0);
        self.update_panel();
    }

    /// A card of the page was opened (by a click or Enter): arrow keys start there next time.
    pub(super) fn tiles_opened(&self, index: usize) {
        let path = self.with_home(|h| h.page_videos.get(index).map(|e| e.path.clone()));
        if let Some(path) = path {
            *self.tiles.last_opened.borrow_mut() = Some(path);
        }
    }

    /// A card was picked or unpicked with the pointer: the keyboard carries on from it.
    pub(super) fn tiles_pointed_at(&self, index: usize) {
        let Some(kind) = self.tiles_kind() else {
            return;
        };
        let landing = self.with_home(|h| {
            let e = h.page_videos.get(index)?;
            Some((e.path.clone(), index))
        });
        let Some((path, row)) = landing else { return };
        let plan = Landing {
            row,
            path,
            goal_x: None,
            from: None,
            rect: None,
        };
        self.tile_apply(kind, &plan, false);
    }

    /// The page or the tab changed: the focus and the card opened last are forgotten.
    pub(super) fn tiles_page_changed(&self) {
        *self.tiles.last_opened.borrow_mut() = None;
        self.tiles.version.set(0);
        if self.tiles.focus.borrow().is_some() || self.tiles.folder.get().is_some() {
            self.drop_tile_focus();
        }
    }

    /// At every refresh: a focus whose file left the page is let go.
    pub(super) fn tiles_sync(&self) {
        // Tab visits the page's folders and cards only when it has some.
        let ui = self.ui();
        let items = self.page_stop_count() > 0;
        if ui.get_page_stops() != items {
            ui.set_page_stops(items);
        }
        if let Some(at) = self.tiles.folder.get() {
            if at >= self.folder_count() {
                self.drop_tile_focus();
            }
            return;
        }
        if self.tiles.focus.borrow().is_none() {
            return;
        }
        let version = self.with_home(|h| h.version);
        if version == self.tiles.version.get() {
            return;
        }
        self.tiles.version.set(version);
        if self.tile_row().is_none() {
            self.drop_tile_focus();
        }
    }

    /// What the scroll keys do for a page's focus after they scrolled: the focus follows into
    /// the window.
    pub fn scroll_follows_focus(&mut self, kind: ScrollKind) {
        match kind {
            ScrollKind::Top => self.tile_edge(false),
            ScrollKind::Bottom => self.tile_edge(true),
            ScrollKind::PageUp => self.tile_page(false),
            ScrollKind::PageDown => self.tile_page(true),
            ScrollKind::LineUp | ScrollKind::LineDown => {}
        }
    }
}
