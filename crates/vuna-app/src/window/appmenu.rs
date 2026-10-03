//! The application menu under the logo: builds its rows when it opens, keeps the walk through
//! them (`menubar::popup`), and runs the item that is chosen.

use crate::app::App;
use crate::menubar::popup::{self, Entry, Nav, Outcome, Walk};
use crate::menubar::{self, model::Id};
use crate::{AppMenuRow, AppWindow, keymap, windows};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

fn row(entry: &Entry) -> AppMenuRow {
    let mut row = AppMenuRow {
        label: "".into(),
        hint: "".into(),
        enabled: true,
        checked: false,
        separator: false,
        submenu: false,
    };
    match entry {
        Entry::Item {
            label,
            hint,
            enabled,
            checked,
            ..
        } => {
            row.label = label.as_str().into();
            row.hint = hint.as_str().into();
            row.enabled = *enabled;
            row.checked = *checked;
        }
        Entry::Separator => row.separator = true,
        Entry::Submenu { label, .. } => {
            row.label = label.as_str().into();
            row.submenu = true;
        }
    }
    row
}

fn rows(entries: &[Entry]) -> ModelRc<AppMenuRow> {
    ModelRc::new(VecModel::from(
        entries.iter().map(row).collect::<Vec<AppMenuRow>>(),
    ))
}

/// What the window already has of the walk's rows. A model that is set again rebuilds its rows,
/// and a row rebuilt under the pointer between the press and the release never sees the click, so
/// the rows are only handed over when they are not the ones on show: the first level once, the
/// side list when another submenu is lit. Moving the highlight only sets the two numbers.
#[derive(Default)]
struct Shown {
    top: bool,
    side_of: Option<usize>,
}

/// Hands the window what the walk shows now.
fn show(ui: &AppWindow, walk: &Walk, shown: &mut Shown) {
    if !shown.top {
        ui.set_app_menu_top(rows(&walk.entries));
        shown.top = true;
    }
    if shown.side_of != walk.top {
        ui.set_app_menu_side(rows(walk.side()));
        shown.side_of = walk.top;
    }
    ui.set_app_menu_top_lit(walk.top.map_or(-1, |t| t as i32));
    ui.set_app_menu_side_lit(walk.sub.map_or(-1, |s| s as i32));
}

fn finish(ui: &AppWindow, outcome: Outcome) {
    match outcome {
        Outcome::Stay => {}
        Outcome::Close => ui.set_app_menu_open(false),
        Outcome::Run(id) => {
            ui.set_app_menu_open(false);
            run_later(id);
        }
    }
}

/// Not inside the window's callback: running an item borrows the window's `App`.
fn run_later(id: Id) {
    slint::Timer::single_shot(Duration::ZERO, move || menubar::run(id, None));
}

fn nav_of(code: i32) -> Option<Nav> {
    Some(match code {
        0 => Nav::Up,
        1 => Nav::Down,
        2 => Nav::Left,
        3 => Nav::Right,
        4 => Nav::Enter,
        5 => Nav::Escape,
        6 => Nav::Home,
        7 => Nav::End,
        _ => return None,
    })
}

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    // The menu bar of macOS has all of this; there the logo is only a mark.
    ui.set_logo_menu(!cfg!(target_os = "macos"));
    let walk = Rc::new(RefCell::new(Walk::new(Vec::new())));
    let shown = Rc::new(RefCell::new(Shown::default()));

    let (weak, w, a, sh) = (ui.as_weak(), walk.clone(), app.clone(), shown.clone());
    ui.on_app_menu_opened(move || {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(app) = a.try_borrow() else { return };
        let st = menubar::state_of(&app, &ui, windows::count());
        let entries = keymap::with(|map| popup::build(&st, map, &|key| menubar::text(&ui, key)));
        let fresh = Walk::new(entries);
        let mut now = Shown::default();
        show(&ui, &fresh, &mut now);
        *sh.borrow_mut() = now;
        *w.borrow_mut() = fresh;
    });

    let (weak, w, sh) = (ui.as_weak(), walk.clone(), shown.clone());
    ui.on_app_menu_hover(move |level, index| {
        let Some(ui) = weak.upgrade() else { return };
        let mut walk = w.borrow_mut();
        walk.hover(level as usize, index as usize);
        show(&ui, &walk, &mut sh.borrow_mut());
    });

    let (weak, w, sh) = (ui.as_weak(), walk.clone(), shown.clone());
    ui.on_app_menu_pick(move |level, index| {
        let Some(ui) = weak.upgrade() else { return };
        let outcome = {
            let mut walk = w.borrow_mut();
            let outcome = walk.click(level as usize, index as usize);
            show(&ui, &walk, &mut sh.borrow_mut());
            outcome
        };
        finish(&ui, outcome);
    });

    let (weak, w) = (ui.as_weak(), walk);
    ui.on_app_menu_nav(move |code| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(nav) = nav_of(code) else { return };
        let outcome = {
            let mut walk = w.borrow_mut();
            let outcome = walk.key(nav);
            show(&ui, &walk, &mut shown.borrow_mut());
            outcome
        };
        finish(&ui, outcome);
    });
}
