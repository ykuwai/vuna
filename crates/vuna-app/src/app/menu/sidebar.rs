//! The sidebar's arrangement: the menu of a page in the sidebar (move it under "More" or back,
//! reset the arrangement) and the changes themselves, which every window follows.

use super::target::{after_line, item};
use super::{MenuAction, Target};
use crate::ContextItem;
use crate::app::App;
use crate::sidebar_layout::{self, Layout, NavId};

impl App {
    /// The arrangement the user kept (the default until they change it).
    pub(crate) fn sidebar_layout(&self) -> Layout {
        self.prefs
            .borrow()
            .sidebar_layout
            .as_ref()
            .map(Layout::from_stored)
            .unwrap_or_default()
    }

    /// Keeps `layout` and shows it in every window. The default is kept as nothing at all.
    fn set_sidebar_layout(&mut self, layout: Layout) {
        crate::prefs::update(&self.prefs, |p| {
            p.sidebar_layout = (!layout.is_default()).then(|| layout.to_stored());
        });
        crate::windows::each_ui(|ui| sidebar_layout::apply(ui, &layout));
    }

    /// A page was dropped in the sidebar (`index` is the insertion point in the list).
    pub fn sidebar_move(&mut self, id: i32, to_more: bool, index: i32) {
        let Some(id) = NavId::from_code(id) else {
            return;
        };
        let mut layout = self.sidebar_layout();
        let index = usize::try_from(index).unwrap_or(0);
        if layout.move_to(id, to_more, index) {
            self.set_sidebar_layout(layout);
        }
    }

    pub(super) fn sidebar_nav_target(&self, id: i32) -> Option<Target> {
        // -1 is the "More" row: only the reset applies to it.
        match id {
            -1 => Some(Target::SidebarNav(None)),
            _ => NavId::from_code(id).map(|id| Target::SidebarNav(Some(id))),
        }
    }

    pub(super) fn sidebar_nav_items(&self, id: Option<NavId>) -> Vec<ContextItem> {
        let layout = self.sidebar_layout();
        let mut items = Vec::new();
        if let Some(id) = id {
            items.push(item(if layout.in_more(id) {
                MenuAction::SidebarToBar
            } else {
                MenuAction::SidebarToMore
            }));
        }
        if !layout.is_default() {
            items.push(if items.is_empty() {
                item(MenuAction::SidebarReset)
            } else {
                after_line(MenuAction::SidebarReset)
            });
        }
        items
    }

    pub(super) fn sidebar_nav_action(&mut self, action: MenuAction, id: Option<NavId>) {
        let mut layout = self.sidebar_layout();
        match (action, id) {
            (MenuAction::SidebarToMore, Some(id)) if !layout.in_more(id) => layout.send_across(id),
            (MenuAction::SidebarToBar, Some(id)) if layout.in_more(id) => layout.send_across(id),
            (MenuAction::SidebarReset, _) => layout.reset(),
            _ => return,
        }
        self.set_sidebar_layout(layout);
    }
}
