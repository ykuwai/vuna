//! The in-place rename of a card or row (right-click, Rename): which file it is for, where it
//! was started, and when it has to be given up.
//!
//! The edit belongs to a file, not to a position. The window shows the field on the card or row
//! whose `RecentItem.path` is the edit's path (and only in the list it was started from), so a
//! list that changes under the field (a download arriving, a re-sort) never moves it to
//! another file, and a commit always renames the file the edit was started for. The edit
//! belongs to the page it was started on: when the page, the tab or the window's front changes,
//! it is dropped (see [`InlineRename::fate`]).

use super::*;
use crate::CardEdit;
use crate::codes::Section;
use crate::home::{HomeData, Page};

/// What the window shows in front when an edit starts or is checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The browse tab in front, `None` while a video or photo tab is.
    pub browse_tab: Option<TabId>,
    pub page: Page,
    /// A photo viewer floats over the page.
    pub overlay: bool,
}

/// An edit in progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineRename {
    pub path: PathBuf,
    pub section: Section,
    pub place: Place,
}

/// What becomes of an edit when the window changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Keep,
    Cancel,
}

impl InlineRename {
    /// The edit goes on while the page it was started on is in front and still lists the file.
    /// (A list rebuilt for the same page, with the file moved, keeps it; `listed` is whether
    /// the page's lists hold the file now.)
    pub fn fate(&self, now: &Place, listed: bool) -> Fate {
        if self.place == *now && listed {
            Fate::Keep
        } else {
            Fate::Cancel
        }
    }

    /// A commit from the window is for this edit.
    pub fn is_for(&self, path: &Path) -> bool {
        self.path == path
    }
}

/// How a request to rename a file reaches the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The title of the card or row that was clicked turns into the field.
    Inline { section: Section, path: PathBuf },
    /// The menu opens a name field in place of its rows (the playing video, a tab, a photo
    /// tile: nothing to edit in place).
    MenuField(PathBuf),
}

/// Where a rename request for `target` goes, if the target is a file.
pub fn route(target: &super::menu::Target, path: Option<PathBuf>) -> Option<Route> {
    use super::menu::Target;
    let path = path?;
    Some(match target {
        Target::HomeVideo { section, .. } => Route::Inline {
            section: *section,
            path,
        },
        _ => Route::MenuField(path),
    })
}

/// Whether any list of the data holds a card for `path`.
fn listed(home: &HomeData, path: &Path) -> bool {
    home.recent
        .iter()
        .chain(&home.page_videos)
        .chain(&home.next_up)
        .chain(home.folders.iter().flat_map(|f| &f.videos))
        .any(|e| e.path == path)
}

impl App {
    /// Where the window is now, for [`InlineRename::place`].
    fn rename_place(&self) -> Place {
        Place {
            browse_tab: self
                .showing_home
                .then(|| self.browse.get(self.active_browse).map(|t| t.id))
                .flatten(),
            page: self.page.clone(),
            overlay: self.overlay_open(),
        }
    }

    /// The title of the card or row of `path` in `section` turns into a name field.
    pub(super) fn begin_inline_rename(&mut self, section: Section, path: PathBuf) {
        self.stop_preview();
        let edit = InlineRename {
            path,
            section,
            place: self.rename_place(),
        };
        let ui = self.ui();
        let card = ui.global::<CardEdit>();
        card.set_text(crate::folder::stem_title(&edit.path).into());
        card.set_error("".into());
        card.set_section(edit.section.to_i32());
        card.set_path(edit.path.to_string_lossy().as_ref().into());
        *self.inline_rename.borrow_mut() = Some(edit);
    }

    /// Enter in the field: renames the file the edit was started for. An error leaves the field
    /// open with the reason under it; the typed text stays.
    pub fn commit_inline_rename(&mut self, path: &Path, name: &str) {
        let Some(edit) = self.inline_rename.borrow().clone() else {
            return;
        };
        if !edit.is_for(path) {
            return;
        }
        match self.rename_file(&edit.path, name) {
            Ok(_) => {
                self.end_inline_rename();
                self.ui().invoke_focus_keys();
            }
            Err(e) => {
                let message = self.rename_error_text(&e);
                self.ui().global::<CardEdit>().set_error(message.into());
            }
        }
    }

    /// Esc, or the field lost the focus: nothing is renamed.
    pub fn cancel_inline_rename(&self) {
        self.end_inline_rename();
    }

    /// The edit is over (renamed, cancelled or given up).
    pub fn end_inline_rename(&self) {
        *self.inline_rename.borrow_mut() = None;
        let ui = self.ui();
        let card = ui.global::<CardEdit>();
        card.set_path("".into());
        card.set_error("".into());
    }

    /// Called whenever the window is refreshed: an edit that belongs to another page, or to a
    /// file the page no longer lists, is dropped, so a field never turns up where it was not
    /// asked for and never holds the keyboard for a card that is gone.
    pub fn drop_stale_inline_rename(&self) {
        let Some(edit) = self.inline_rename.borrow().clone() else {
            return;
        };
        let here = self.with_home(|home| listed(home, &edit.path));
        if edit.fate(&self.rename_place(), here) == Fate::Cancel {
            self.end_inline_rename();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::menu::Target;
    use crate::home::VideoEntry;

    fn place(tab: Option<TabId>, page: Page) -> Place {
        Place {
            browse_tab: tab,
            page,
            overlay: false,
        }
    }

    fn edit(page: Page) -> InlineRename {
        InlineRename {
            path: PathBuf::from("/v/a.mp4"),
            section: Section::PageGrid,
            place: place(Some(1), page),
        }
    }

    #[test]
    fn a_home_card_is_renamed_in_place_and_everything_else_in_the_menu() {
        let card = Target::HomeVideo {
            section: Section::Folder(2),
            path: PathBuf::from("/v/a.mp4"),
        };
        assert_eq!(
            route(&card, Some("/v/a.mp4".into())),
            Some(Route::Inline {
                section: Section::Folder(2),
                path: "/v/a.mp4".into(),
            })
        );
        for target in [
            Target::Video {
                time: 3.0,
                path: Some("/x/y.mp4".into()),
                overlay: false,
            },
            Target::Video {
                time: 3.0,
                path: Some("/x/y.mp4".into()),
                overlay: true,
            },
            Target::HomePhoto {
                section: Section::PageGrid,
                path: "/p/a.jpg".into(),
            },
            Target::Tab(7),
        ] {
            assert_eq!(
                route(&target, Some("/x/y.mp4".into())),
                Some(Route::MenuField("/x/y.mp4".into())),
                "{target:?}"
            );
        }
        // Nothing to rename when the target has no file any more.
        assert_eq!(route(&card, None), None);
    }

    #[test]
    fn the_edit_stays_on_the_page_it_was_started_on() {
        let e = edit(Page::Search("clip".into(), Default::default()));
        let same = place(Some(1), Page::Search("clip".into(), Default::default()));
        assert_eq!(e.fate(&same, true), Fate::Keep);
    }

    #[test]
    fn another_page_tab_or_front_cancels_the_edit() {
        let e = edit(Page::History);
        // The symptom this guards: search results to a folder page.
        assert_eq!(
            e.fate(&place(Some(1), Page::Folder("/d".into())), true),
            Fate::Cancel
        );
        // Another browse tab showing the same page.
        assert_eq!(e.fate(&place(Some(2), Page::History), true), Fate::Cancel);
        // A video tab in front.
        assert_eq!(e.fate(&place(None, Page::History), true), Fate::Cancel);
        // A photo overlay over it.
        let over = Place {
            overlay: true,
            ..place(Some(1), Page::History)
        };
        assert_eq!(e.fate(&over, true), Fate::Cancel);
        // A search that was refined is another page.
        let s = edit(Page::Search("a".into(), Default::default()));
        assert_eq!(
            s.fate(
                &place(Some(1), Page::Search("ab".into(), Default::default())),
                true
            ),
            Fate::Cancel
        );
    }

    #[test]
    fn a_file_that_left_the_page_cancels_the_edit() {
        let e = edit(Page::History);
        assert_eq!(e.fate(&place(Some(1), Page::History), false), Fate::Cancel);
    }

    #[test]
    fn a_commit_is_for_the_file_of_the_edit_not_for_a_position() {
        let e = edit(Page::History);
        assert!(e.is_for(Path::new("/v/a.mp4")));
        // The card at the same place in the list after a re-sort is another file.
        assert!(!e.is_for(Path::new("/v/aaa.mp4")));
    }

    #[test]
    fn listing_looks_in_every_list_of_the_page() {
        let mut home = HomeData::default();
        let entry = |p: &str| VideoEntry::bare(Path::new(p));
        home.page_videos = vec![entry("/v/a.mp4")];
        home.recent = vec![entry("/v/b.mp4")];
        home.next_up = vec![entry("/v/c.mp4")];
        for p in ["/v/a.mp4", "/v/b.mp4", "/v/c.mp4"] {
            assert!(listed(&home, Path::new(p)), "{p}");
        }
        assert!(!listed(&home, Path::new("/v/d.mp4")));
    }
}
