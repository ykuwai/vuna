//! Keyboard scrolling of pages and lists: the keymap's scroll actions, handed to whichever area
//! of the window the keys are for (`ui/scrollkeys.slint`).

use super::App;
use crate::ScrollKeys;
use slint::ComponentHandle;

/// What a scroll key asks for. The numbers are the ones `ScrollKeys.kind` uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollKind {
    PageUp = 0,
    PageDown = 1,
    Top = 2,
    Bottom = 3,
    LineUp = 4,
    LineDown = 5,
}

/// The area the keys are for: the page, or the sheet in front of it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScrollTarget {
    Page = 0,
    Settings = 1,
    Shortcuts = 2,
}

impl ScrollTarget {
    /// Settings are drawn over the shortcut sheet, which is over the page.
    pub fn front(settings_open: bool, shortcuts_open: bool) -> Self {
        if settings_open {
            ScrollTarget::Settings
        } else if shortcuts_open {
            ScrollTarget::Shortcuts
        } else {
            ScrollTarget::Page
        }
    }
}

impl App {
    pub fn scroll_key(&self, kind: ScrollKind) {
        let ui = self.ui();
        let keys = ui.global::<ScrollKeys>();
        keys.set_target(ScrollTarget::front(ui.get_prefs_open(), ui.get_shortcuts_open()) as i32);
        keys.set_kind(kind as i32);
        keys.set_serial(keys.get_serial().wrapping_add(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sheet_in_front_gets_the_keys() {
        assert_eq!(ScrollTarget::front(false, false), ScrollTarget::Page);
        assert_eq!(ScrollTarget::front(false, true), ScrollTarget::Shortcuts);
        assert_eq!(ScrollTarget::front(true, true), ScrollTarget::Settings);
        assert_eq!(ScrollTarget::front(true, false), ScrollTarget::Settings);
    }
}
