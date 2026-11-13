//! Which pages the sidebar lists and in what order: the main list under Home, and the
//! "More" list that folds away. The user moves pages between the two lists and reorders them
//! (drag, or the right-click menu); Home stays first and is not part of the layout.
//!
//! This is the pure model. It is kept in `settings.json` by page key, so a page this build
//! does not know is dropped and a page a newer build adds shows up where it is by default.

use serde::{Deserialize, Serialize};

/// A page the sidebar can list (Home is fixed and not one of them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavId {
    Library,
    Photos,
    Favorites,
    VideoEditing,
    Mixes,
    History,
    Duplicates,
    /// The music and spoken audio of the sidebar folders (D-083).
    Music,
    /// Every tag of the user's files.
    Tags,
}

impl NavId {
    /// Every page, by the number `sidebar.slint` knows it by: a page added later comes last
    /// here, so the numbers of the others stay.
    pub const ALL: [NavId; 9] = [
        NavId::Library,
        NavId::Photos,
        NavId::Favorites,
        NavId::VideoEditing,
        NavId::Mixes,
        NavId::History,
        NavId::Duplicates,
        NavId::Music,
        NavId::Tags,
    ];

    /// Every page in the order of the default layout (main list, then More).
    pub const DEFAULT: [NavId; 9] = [
        NavId::Library,
        NavId::Photos,
        NavId::Music,
        NavId::Favorites,
        NavId::Tags,
        NavId::VideoEditing,
        NavId::Mixes,
        NavId::History,
        NavId::Duplicates,
    ];

    /// The number `sidebar.slint` knows the page by.
    pub fn code(self) -> i32 {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0) as i32
    }

    pub fn from_code(code: i32) -> Option<NavId> {
        Self::ALL.get(usize::try_from(code).ok()?).copied()
    }

    /// The name kept in the settings file; never changes once released.
    pub fn key(self) -> &'static str {
        match self {
            NavId::Library => "library",
            NavId::Photos => "photos",
            NavId::Favorites => "favorites",
            NavId::VideoEditing => "video-editing",
            NavId::Mixes => "mixes",
            NavId::History => "history",
            NavId::Duplicates => "duplicates",
            NavId::Music => "music",
            NavId::Tags => "tags",
        }
    }

    pub fn from_key(key: &str) -> Option<NavId> {
        Self::ALL.iter().copied().find(|p| p.key() == key)
    }

    /// The page a page added in a later build is put after, for a layout saved before it: Music
    /// sits beside Photos.
    pub fn default_after(self) -> Option<NavId> {
        match self {
            NavId::Music => Some(NavId::Photos),
            NavId::Tags => Some(NavId::Favorites),
            _ => None,
        }
    }

    /// Whether the page sits under "More" until the user moves it.
    pub fn default_more(self) -> bool {
        matches!(self, NavId::Mixes | NavId::History | NavId::Duplicates)
    }
}

/// What the settings file holds: the page keys of each list, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stored {
    pub main: Vec<String>,
    pub more: Vec<String>,
}

/// The two lists. Every page is in exactly one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    main: Vec<NavId>,
    more: Vec<NavId>,
}

impl Default for Layout {
    fn default() -> Self {
        Layout {
            main: NavId::DEFAULT
                .into_iter()
                .filter(|p| !p.default_more())
                .collect(),
            more: NavId::DEFAULT
                .into_iter()
                .filter(|p| p.default_more())
                .collect(),
        }
    }
}

/// One row of the sidebar's list of pages, as `sidebar.slint` draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// `NavId::code`, or -1 for the "More" row between the two lists.
    pub id: i32,
    /// The page is in the More list.
    pub more: bool,
    /// Its place in its own list (for the "More" row: the length of the main list).
    pub pos: i32,
}

impl Layout {
    #[cfg(test)]
    pub fn main(&self) -> &[NavId] {
        &self.main
    }

    #[cfg(test)]
    pub fn more(&self) -> &[NavId] {
        &self.more
    }

    pub fn in_more(&self, id: NavId) -> bool {
        self.more.contains(&id)
    }

    pub fn is_default(&self) -> bool {
        *self == Layout::default()
    }

    /// Reads the settings. Unknown and repeated keys are dropped; a page that is not named (new
    /// in this build) goes into the list it belongs to by default: after the page it follows
    /// by default ([`NavId::default_after`]) when that page is in the list, else at its end.
    pub fn from_stored(stored: &Stored) -> Layout {
        let mut layout = Layout {
            main: Vec::new(),
            more: Vec::new(),
        };
        let mut take = |keys: &[String], more: bool| {
            for key in keys {
                let Some(id) = NavId::from_key(key) else {
                    continue;
                };
                if layout.main.contains(&id) || layout.more.contains(&id) {
                    continue;
                }
                if more {
                    layout.more.push(id);
                } else {
                    layout.main.push(id);
                }
            }
        };
        take(&stored.main, false);
        take(&stored.more, true);
        for id in NavId::ALL {
            if layout.main.contains(&id) || layout.more.contains(&id) {
                continue;
            }
            let list = if id.default_more() {
                &mut layout.more
            } else {
                &mut layout.main
            };
            let after = id
                .default_after()
                .and_then(|p| list.iter().position(|q| *q == p));
            match after {
                Some(at) => list.insert(at + 1, id),
                None => list.push(id),
            }
        }
        layout
    }

    pub fn to_stored(&self) -> Stored {
        let keys = |list: &[NavId]| list.iter().map(|p| p.key().to_string()).collect();
        Stored {
            main: keys(&self.main),
            more: keys(&self.more),
        }
    }

    /// Puts `id` at `index` of the main list or of More. `index` counts the rows of the list
    /// as they were shown, the moved page included when it is already in that list (an
    /// insertion point between rows); one past the end is the end. Returns whether anything
    /// changed.
    pub fn move_to(&mut self, id: NavId, to_more: bool, index: usize) -> bool {
        let before = self.clone();
        let from_more = self.in_more(id);
        let from = if from_more {
            &mut self.more
        } else {
            &mut self.main
        };
        let old = from.iter().position(|p| *p == id).unwrap_or(0);
        from.remove(old);
        let mut at = index;
        if from_more == to_more && old < at {
            at -= 1;
        }
        let to = if to_more {
            &mut self.more
        } else {
            &mut self.main
        };
        to.insert(at.min(to.len()), id);
        *self != before
    }

    /// The menu's "Move to More" / "Move to the sidebar": to the end of the other list.
    pub fn send_across(&mut self, id: NavId) {
        let to_more = !self.in_more(id);
        self.move_to(id, to_more, usize::MAX);
    }

    pub fn reset(&mut self) {
        *self = Layout::default();
    }

    /// The rows the sidebar draws under Home: the main list, the "More" row, the More list.
    pub fn slots(&self) -> Vec<Slot> {
        let mut slots: Vec<Slot> = self
            .main
            .iter()
            .enumerate()
            .map(|(i, p)| Slot {
                id: p.code(),
                more: false,
                pos: i as i32,
            })
            .collect();
        slots.push(Slot {
            id: -1,
            more: false,
            pos: self.main.len() as i32,
        });
        slots.extend(self.more.iter().enumerate().map(|(i, p)| Slot {
            id: p.code(),
            more: true,
            pos: i as i32,
        }));
        slots
    }

    /// For each page by `NavId::code`: whether it is under More.
    pub fn more_flags(&self) -> Vec<bool> {
        NavId::ALL.iter().map(|p| self.in_more(*p)).collect()
    }
}

use crate::{AppWindow, SidebarSlot};
use slint::{ModelRc, VecModel};

/// Gives a window's sidebar the layout.
pub fn apply(ui: &AppWindow, layout: &Layout) {
    let slots: Vec<SidebarSlot> = layout
        .slots()
        .into_iter()
        .map(|s| SidebarSlot {
            id: s.id,
            more: s.more,
            pos: s.pos,
        })
        .collect();
    ui.set_sidebar_slots(ModelRc::new(VecModel::from(slots)));
    ui.set_sidebar_in_more(ModelRc::new(VecModel::from(layout.more_flags())));
}

#[cfg(test)]
mod tests {
    use super::*;
    use NavId::*;

    #[test]
    fn codes_and_keys_round_trip() {
        for id in NavId::ALL {
            assert_eq!(NavId::from_code(id.code()), Some(id));
            assert_eq!(NavId::from_key(id.key()), Some(id));
        }
        assert_eq!(NavId::from_code(-1), None);
        assert_eq!(NavId::from_code(9), None);
        // The numbers the sidebar knows the pages by stay where they were.
        assert_eq!(NavId::Duplicates.code(), 6);
        assert_eq!(NavId::Music.code(), 7);
        assert_eq!(NavId::Tags.code(), 8);
        let mut sorted = NavId::DEFAULT.to_vec();
        sorted.sort_by_key(|p| p.code());
        assert_eq!(sorted, NavId::ALL);
        assert_eq!(NavId::from_key("home"), None);
    }

    #[test]
    fn a_page_moves_out_of_more_into_the_bar_at_the_place_dropped() {
        let mut l = Layout::default();
        assert!(l.move_to(Mixes, false, 1));
        assert_eq!(
            l.main(),
            [Library, Mixes, Photos, Music, Favorites, Tags, VideoEditing]
        );
        assert_eq!(l.more(), [History, Duplicates]);
    }

    #[test]
    fn a_page_moves_from_the_bar_into_more() {
        let mut l = Layout::default();
        assert!(l.move_to(Photos, true, 0));
        assert_eq!(l.main(), [Library, Music, Favorites, Tags, VideoEditing]);
        assert_eq!(l.more(), [Photos, Mixes, History, Duplicates]);
        // Past the end is the end.
        assert!(l.move_to(Library, true, 99));
        assert_eq!(l.more().last(), Some(&Library));
        // Every page is in exactly one list.
        assert_eq!(l.main().len() + l.more().len(), NavId::ALL.len());
        // Nothing stored is the default.
        assert!(Layout::from_stored(&Stored::default()).is_default());
        let prefs: crate::prefs::Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.sidebar_layout, None);
    }

    #[test]
    fn reordering_inside_a_list_counts_the_insertion_point_between_rows() {
        let mut l = Layout::default();
        assert!(l.move_to(Music, true, 99));
        // Drop Library after Favorites: the point between Favorites and Tags is 3.
        assert!(l.move_to(Library, false, 3));
        assert_eq!(l.main(), [Photos, Favorites, Library, Tags, VideoEditing]);
        // Drop Video editing before Photos.
        assert!(l.move_to(VideoEditing, false, 0));
        assert_eq!(l.main(), [VideoEditing, Photos, Favorites, Library, Tags]);
        // Dropping a page on its own place (before or after itself) changes nothing.
        assert!(!l.move_to(Photos, false, 1));
        assert!(!l.move_to(Photos, false, 2));
        // The end of the list.
        assert!(l.move_to(VideoEditing, false, 5));
        assert_eq!(l.main(), [Photos, Favorites, Library, Tags, VideoEditing]);
        // Inside More as well.
        assert!(l.move_to(Duplicates, true, 0));
        assert_eq!(l.more(), [Duplicates, Mixes, History, Music]);
    }

    #[test]
    fn the_menu_sends_a_page_to_the_end_of_the_other_list_and_back() {
        let mut l = Layout::default();
        l.send_across(Photos);
        assert_eq!(l.more().last(), Some(&Photos));
        l.send_across(Photos);
        assert_eq!(l.main().last(), Some(&Photos));
    }

    #[test]
    fn the_rows_have_the_more_row_between_the_lists() {
        let mut l = Layout::default();
        l.move_to(Photos, true, 0);
        let slots = l.slots();
        let ids: Vec<i32> = slots.iter().map(|s| s.id).collect();
        assert_eq!(ids, [0, 7, 2, 8, 3, -1, 1, 4, 5, 6]);
        let marker = slots[5];
        assert_eq!((marker.more, marker.pos), (false, 5));
        assert!(slots[6].more && slots[6].pos == 0);
        assert!(slots[8].more && slots[8].pos == 2);
    }

    #[test]
    fn the_layout_survives_the_settings_file() {
        let mut l = Layout::default();
        l.move_to(Mixes, false, 0);
        l.move_to(Photos, true, 1);
        l.move_to(Favorites, false, 0);
        let json = serde_json::to_string(&crate::prefs::Prefs {
            sidebar_layout: Some(l.to_stored()),
            ..Default::default()
        })
        .unwrap();
        let back: crate::prefs::Prefs = serde_json::from_str(&json).unwrap();
        assert_eq!(Layout::from_stored(&back.sidebar_layout.unwrap()), l);
    }

    #[test]
    fn unknown_repeated_and_new_pages_are_handled() {
        let s = |v: &[&str]| v.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        // A page a newer build had ("radio"), a repeat, and pages this file does not name
        // (History, Duplicates, Video editing): those come back where they are by default.
        let stored = Stored {
            main: s(&["radio", "favorites", "library", "favorites"]),
            more: s(&["mixes", "library", "photos"]),
        };
        let l = Layout::from_stored(&stored);
        // Photos is in More here: Music goes to the end of the bar. Tags goes after Favorites.
        assert_eq!(l.main(), [Favorites, Tags, Library, VideoEditing, Music]);
        assert_eq!(l.more(), [Mixes, Photos, History, Duplicates]);
        assert_eq!(l.main().len() + l.more().len(), NavId::ALL.len());
    }

    #[test]
    fn music_comes_after_photos_for_a_layout_saved_before_it() {
        let s = |v: &[&str]| v.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let stored = Stored {
            main: s(&["favorites", "photos", "library", "video-editing"]),
            more: s(&["mixes", "history", "duplicates"]),
        };
        let l = Layout::from_stored(&stored);
        assert_eq!(
            l.main(),
            [Favorites, Tags, Photos, Music, Library, VideoEditing]
        );
        assert_eq!(Layout::default().main()[2], Music);
        assert_eq!(Layout::default().main()[4], Tags);
    }

    #[test]
    fn a_damaged_layout_costs_no_other_setting() {
        let prefs: crate::prefs::Prefs =
            serde_json::from_str(r#"{"sidebar_layout":{"main":7},"theme":"dark"}"#).unwrap();
        assert_eq!(prefs.sidebar_layout, None);
        assert_eq!(prefs.theme, vuna_core::Theme::Dark);
        let prefs: crate::prefs::Prefs =
            serde_json::from_str(r#"{"sidebar_layout":"x","theme":"dark"}"#).unwrap();
        assert_eq!(prefs.sidebar_layout, None);
    }
}
