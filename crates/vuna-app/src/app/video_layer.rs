//! A video opened from a page is the next page of the browse tab (D-193): the viewer floats over
//! the page, which stays as it is, and the tab's history gets an entry for it. Back closes it and
//! shows the page where it was left; Forward opens the same video again. The viewer is the
//! photo overlay, so a photo can be put on the same layer later; only videos are for now.

use super::*;
use crate::browse::Layer;
use crate::codes::Section;
use crate::home::Page;
use crate::viewer::opening::{self, PhotoOpening, Place};

/// How long a video moved to a tab to be edited is waited for.
const EDIT_WAIT: Duration = Duration::from_secs(15);

/// What decides whether the overlay still belongs to what is in front.
#[derive(Clone, Copy)]
pub(super) struct Over {
    /// A page (not a video or photo tab) is in front.
    pub page_in_front: bool,
    /// The browse tab in front is the one the overlay was opened over.
    pub same_tab: bool,
    /// The page showing is the one it was opened over.
    pub same_page: bool,
    /// The overlay is a layer of the tab's history.
    pub layered: bool,
    /// The entry of the history in front has a layer.
    pub layer_in_front: bool,
}

/// An overlay belongs to the page it was opened over, and one that is a layer of the history
/// also to the entry that holds it: Back leaves the entry for one with no layer, and the viewer
/// goes. A photo's overlay is not part of the history, so it is judged by the page alone (it
/// would close the moment it opened, as no entry holds it).
pub(super) fn overlay_is_stale(o: Over) -> bool {
    !o.page_in_front || !o.same_tab || !o.same_page || (o.layered && !o.layer_in_front)
}

/// What becomes of the overlay on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fate {
    Keep,
    /// Its tab is not in front: it is put out of sight, its video playing on (as a video tab in
    /// the background does, D-058), and comes back with the tab.
    Hide,
    /// It is put away, as Esc does.
    Close,
}

/// A layer whose tab went behind another (a video or photo tab, another browse tab) is hidden;
/// one whose own tab left it (Back, another page in the tab) closes. A photo's overlay is not
/// part of the history, so nothing would bring it back: it closes either way.
pub(super) fn overlay_fate(o: Over) -> Fate {
    if !overlay_is_stale(o) {
        Fate::Keep
    } else if o.layered && (!o.page_in_front || !o.same_tab) {
        Fate::Hide
    } else {
        Fate::Close
    }
}

/// Where the tab of a hidden layer is.
#[derive(Clone, Copy)]
pub(super) struct Away {
    /// The browse tab it was opened over is still open.
    pub host_open: bool,
    /// That tab is the one in front.
    pub host_in_front: bool,
    /// The page showing is the one it was opened over.
    pub same_page: bool,
    /// The entry of the history in front has a layer.
    pub layer_in_front: bool,
}

/// What becomes of a hidden layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Return {
    StayHidden,
    /// Its tab is in front again, on the entry it was left on: it shows where it is now.
    Show,
    /// Its tab was closed, or is in front on another entry: the video stops.
    Discard,
}

pub(super) fn hidden_fate(a: Away) -> Return {
    if !a.host_open {
        Return::Discard
    } else if !a.host_in_front {
        Return::StayHidden
    } else if a.same_page && a.layer_in_front {
        Return::Show
    } else {
        Return::Discard
    }
}

impl App {
    /// Settings, "How videos open": a plain click on a video opens it as the next page of the
    /// tab, or in a new tab.
    pub fn video_opening(&self) -> PhotoOpening {
        PhotoOpening::from_tab_pref(self.prefs.borrow().video_in_tab)
    }

    /// Settings: true opens a video in a new tab on a plain click, false as the next page of the
    /// tab. Every window follows (it is a setting of the app).
    pub fn set_video_in_tab(&mut self, in_tab: bool) {
        crate::prefs::update(&self.prefs, |p| p.video_in_tab = in_tab);
        crate::windows::each_ui(|ui| ui.set_video_in_tab(in_tab));
    }

    /// Where a plain click on a video card opens it: over the page as a layer, or in a tab.
    pub(super) fn video_click_place(&self) -> Place {
        opening::place_for_click(
            self.video_opening(),
            self.background_click(),
            self.showing_home && self.browse.get(self.active_browse).is_some(),
        )
    }

    /// A layer of the tab's history is on screen and takes input.
    pub fn video_layer_open(&self) -> bool {
        self.showing_home && self.live_overlay().is_some_and(|o| o.layered)
    }

    /// The videos (and photos) of the section a card was clicked in, in its order: the items the
    /// viewer goes through from there.
    pub(super) fn section_media_list(&self, section: Section) -> Arc<Vec<PathBuf>> {
        if section == Section::PageGrid {
            return self.page_media_list();
        }
        // A folder's row shows a few of its videos; what plays after one is the whole folder, in
        // the order the side panel lists it (D-209).
        if let Section::Folder(n) = section
            && let Some(list) = self.folder_row_list(n)
        {
            return Arc::new(list);
        }
        let list = match section {
            Section::Queue => self.queue.iter().cloned().collect(),
            _ => self.with_home(|h| {
                let entries = match section {
                    Section::Recent => &h.recent,
                    Section::NextUp => &h.next_up,
                    Section::Folder(n) => match h.folders.get(n) {
                        Some(f) => &f.videos,
                        None => return Vec::new(),
                    },
                    _ => return Vec::new(),
                };
                entries.iter().map(|e| e.path.clone()).collect()
            }),
        };
        Arc::new(list)
    }

    /// The videos of the folder of Home's row `n`, as the side panel lists them. `None` when the
    /// folder is on a volume that is out or has none.
    fn folder_row_list(&self, n: usize) -> Option<Vec<PathBuf>> {
        let dir = self.with_home(|h| h.folders.get(n).map(|f| f.path.clone()))?;
        if crate::volumes::is_released(&dir) {
            return None;
        }
        let sort = self.prefs.borrow().panel_sort(&dir);
        let list = crate::folder::list_folder(self.library.as_deref(), &dir, sort, None);
        (!list.files.is_empty()).then_some(list.files)
    }

    /// E or the edit button while a video plays over a page: it moves to a tab of its own, from
    /// where it is, and the editor opens there once the tab has the video. False when no video
    /// plays over a page.
    #[cfg_attr(not(feature = "edit"), allow(dead_code))]
    pub(crate) fn edit_over_page_video(&mut self) -> bool {
        if !self.overlay_video_live() || !self.viewer_play_video() {
            return false;
        }
        self.edit_after_open = self.tabs.get(self.active).map(|t| (t.id, Instant::now()));
        true
    }

    /// In every sync: the editor a promoted video waited for opens once the video is loaded in
    /// its tab. It is dropped when the user went elsewhere or the video never came.
    pub(super) fn open_pending_editor(&mut self) {
        let Some((id, since)) = self.edit_after_open else {
            return;
        };
        let front = self.tabs.get(self.active).filter(|t| t.id == id);
        let gone = self.showing_home || front.is_none() || since.elapsed() > EDIT_WAIT;
        if gone {
            self.edit_after_open = None;
            return;
        }
        if front.is_some_and(|t| {
            t.opening.is_none() && t.state_is_current() && t.state.duration() > 0.0
        }) {
            self.edit_after_open = None;
            if !self.video_editing() {
                self.video_edit_toggle();
            }
        }
    }

    /// A card's "Play": the same as a click on it.
    pub(super) fn open_video_tile(&mut self, section: Section, path: &Path) {
        let index = self.with_home(|h| {
            let list = match section {
                Section::Recent => &h.recent,
                Section::PageGrid => &h.page_videos,
                Section::NextUp => &h.next_up,
                Section::Folder(n) => &h.folders.get(n)?.videos,
                _ => return None,
            };
            list.iter().position(|e| e.path == path)
        });
        match index {
            Some(index) => self.open_card(section, index),
            None => self.open_in_new_tab(path),
        }
    }

    /// Opens `path` as the next page of the browse tab in front: a new entry of its history
    /// holding the layer. `list` is what the viewer goes through; `start` is where the video
    /// begins when it is not its saved position.
    pub(super) fn open_video_layer(
        &mut self,
        path: &Path,
        list: Arc<Vec<PathBuf>>,
        name: String,
        start: Option<f64>,
    ) {
        if !self.showing_home || self.refuse_unopenable(path) {
            return;
        }
        if self.browse.get(self.active_browse).is_none() {
            return;
        }
        self.save_browse_scroll();
        let list = if list.iter().any(|p| p == path) {
            list
        } else {
            Arc::new(vec![path.to_path_buf()])
        };
        self.browse[self.active_browse].push_layer(Layer::Viewer {
            path: path.to_path_buf(),
            list: list.clone(),
            name: name.clone(),
        });
        self.open_overlay(path, Some(list), None, true);
        if let Some(o) = self.photo_overlay.as_mut() {
            o.list_name = name;
            if let Some(at) = start {
                o.start = Some((path.to_path_buf(), at));
            }
        }
        // The page under the layer is not read again: it is shown as it was when Back returns.
        self.sync();
    }

    /// The tab's history moved: the viewer matches the layer of the entry in front, opened for
    /// it (Forward, a jump from the list under Back) or put away when the entry has none.
    pub(super) fn sync_video_layer(&mut self) {
        // A hidden layer of this tab comes back as it is rather than with a new player.
        self.settle_hidden_overlay();
        let Some(tab) = self.browse.get(self.active_browse) else {
            return;
        };
        let (id, layer) = (tab.id, tab.layer().cloned());
        match layer {
            Some(Layer::Viewer { path, list, name }) => {
                let showing = self.live_overlay().is_some_and(|o| {
                    o.layered
                        && o.host == (id, self.page.clone())
                        && o.session.path() == Some(path.as_path())
                });
                if !showing {
                    self.open_overlay(&path, Some(list), None, true);
                    if let Some(o) = self.photo_overlay.as_mut() {
                        o.list_name = name;
                    }
                }
            }
            None => {
                if self.photo_overlay.as_ref().is_some_and(|o| o.layered) {
                    self.begin_close_overlay();
                }
            }
        }
    }

    /// In every photo sync: when the viewer went on to another item, the history gets an entry
    /// for it, so Back returns to the item before like a browser to the page before.
    pub(super) fn follow_video_layer(&mut self) {
        let Some(o) = self
            .photo_overlay
            .as_ref()
            .filter(|o| o.layered && o.life.accepts_input())
        else {
            return;
        };
        let (host, shown, list) = (
            o.host.0,
            o.session.path().map(Path::to_path_buf),
            o.session.list.clone(),
        );
        let Some(shown) = shown else { return };
        if let Some(tab) = self.browse.get_mut(self.active_browse)
            && tab.id == host
        {
            tab.advance_layer(&shown, &list);
        }
    }

    /// The viewer that is a layer is closing: where it was closed by something other than Back
    /// (Esc, the close button, another tab), the entry for the layer is stepped back from, as
    /// if Back had been pressed, so the history does not hold a layer that is not on screen and
    /// Forward can bring it back.
    pub(super) fn leave_video_layer(&mut self) {
        let Some(o) = self.photo_overlay.as_ref().filter(|o| o.layered) else {
            return;
        };
        let (host, page) = (o.host.0, o.host.1.clone());
        self.step_back_from_layer(host, &page);
    }

    /// The browse tab `host` steps back from the entry with the layer over `page`, if that entry
    /// is the one in front.
    pub(super) fn step_back_from_layer(&mut self, host: TabId, page: &Page) {
        if let Some(tab) = self.browse.iter_mut().find(|t| t.id == host)
            && tab.layer().is_some()
            && tab.page() == page
        {
            tab.go_back_to_page();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Over = Over {
        page_in_front: true,
        same_tab: true,
        same_page: true,
        layered: false,
        layer_in_front: false,
    };

    #[test]
    fn a_photo_overlay_lives_while_its_page_is_in_front() {
        // No entry holds it, and it must not close for that.
        assert!(!overlay_is_stale(HERE));
        assert!(overlay_is_stale(Over {
            page_in_front: false,
            ..HERE
        }));
        assert!(overlay_is_stale(Over {
            same_tab: false,
            ..HERE
        }));
        assert!(overlay_is_stale(Over {
            same_page: false,
            ..HERE
        }));
    }

    #[test]
    fn a_layer_lives_while_the_entry_in_front_holds_one() {
        let layered = Over {
            layered: true,
            layer_in_front: true,
            ..HERE
        };
        assert!(!overlay_is_stale(layered));
        // Back to the entry without a layer closes it.
        assert!(overlay_is_stale(Over {
            layer_in_front: false,
            ..layered
        }));
        // Another page of the tab closes it as well.
        assert!(overlay_is_stale(Over {
            same_page: false,
            ..layered
        }));
    }

    #[test]
    fn a_layer_is_hidden_while_another_tab_is_in_front() {
        let layered = Over {
            layered: true,
            layer_in_front: true,
            ..HERE
        };
        assert_eq!(overlay_fate(layered), Fate::Keep);
        // A video or photo tab, or another browse tab, in front: it plays on out of sight.
        assert_eq!(
            overlay_fate(Over {
                page_in_front: false,
                ..layered
            }),
            Fate::Hide
        );
        assert_eq!(
            overlay_fate(Over {
                same_tab: false,
                ..layered
            }),
            Fate::Hide
        );
        // Back in its own tab, or another page there, closes it as Esc does.
        assert_eq!(
            overlay_fate(Over {
                layer_in_front: false,
                ..layered
            }),
            Fate::Close
        );
        assert_eq!(
            overlay_fate(Over {
                same_page: false,
                ..layered
            }),
            Fate::Close
        );
    }

    #[test]
    fn a_photo_overlay_closes_when_another_tab_is_in_front() {
        // Nothing in the history would bring it back.
        assert_eq!(overlay_fate(HERE), Fate::Keep);
        for o in [
            Over {
                page_in_front: false,
                ..HERE
            },
            Over {
                same_tab: false,
                ..HERE
            },
        ] {
            assert_eq!(overlay_fate(o), Fate::Close);
        }
    }

    #[test]
    fn a_hidden_layer_comes_back_with_its_tab() {
        let away = Away {
            host_open: true,
            host_in_front: false,
            same_page: true,
            layer_in_front: true,
        };
        assert_eq!(hidden_fate(away), Return::StayHidden);
        // The tab in front again, on the entry it was left on: shown where the video is now.
        let back = Away {
            host_in_front: true,
            ..away
        };
        assert_eq!(hidden_fate(back), Return::Show);
        // In front on another page or an entry with no layer: the video stops.
        assert_eq!(
            hidden_fate(Away {
                same_page: false,
                ..back
            }),
            Return::Discard
        );
        assert_eq!(
            hidden_fate(Away {
                layer_in_front: false,
                ..back
            }),
            Return::Discard
        );
        // Its tab closed: the video stops, wherever the user is.
        assert_eq!(
            hidden_fate(Away {
                host_open: false,
                ..away
            }),
            Return::Discard
        );
    }

    #[test]
    fn a_photo_overlay_is_judged_by_its_page_even_when_the_entry_has_a_layer() {
        // The entry has a layer but the overlay is not one: it is not what the entry holds, and
        // its page is the same, so the rule for photos applies and it stays.
        assert!(!overlay_is_stale(Over {
            layer_in_front: true,
            ..HERE
        }));
    }
}
