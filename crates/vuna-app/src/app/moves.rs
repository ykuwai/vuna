//! Tabs leaving this window for a new one, arriving from another, and the window closing
//! (D-062). A tab's player draws into its own window's GL context, so a tab can't be handed to
//! another window as it is: it closes here and the same video opens there, where it was.

use super::App;
use crate::browse::TabRef;
use crate::home::Page;
use crate::tabdrag;
use crate::windows::{self, Moved, MovedVideo, Placement, Start, WindowId};
use slint::ComponentHandle;
use vuna_core::{PlayerCommand, TabId};

impl App {
    /// Ctrl+N, the palette: a new window on Home, a little below and to the right of this one.
    pub fn new_window(&self) {
        windows::request_open(Start::Home, Placement::Cascade(self.window));
    }

    /// A window that has no tab at all (files opened for it all failed) gets a Home (D-088).
    pub fn ensure_not_empty(&mut self) {
        if self.browse.is_empty() && self.open_tab_indices().is_empty() {
            self.go_home();
        }
    }

    /// Ctrl+Shift+W, the palette: closes this window (the last one quits the app).
    pub fn close_this_window(&self) {
        windows::request_close(self.window);
    }

    /// The tab menu's "Move to a new window" (and a tab dragged out of the strip, `at` the
    /// screen position in physical pixels where it was let go): the tab closes here and opens
    /// in a new window as it was (D-062).
    pub fn move_tab_to_new_window(&mut self, id: TabId, at: Option<(i32, i32)>) {
        // The only tab of a window has nowhere to go, and closing it here would quit the app
        // before the new window opened.
        if !tabdrag::can_open_new_window(self.strip_order().len()) {
            return;
        }
        let start = if let Some(video) = self.take_video_tab(id) {
            Start::Video(Box::new(video))
        } else if let Some(page) = self.take_browse_tab(id) {
            Start::Page(page)
        } else {
            return;
        };
        let placement = match at {
            Some((x, y)) => Placement::At {
                from: self.window,
                x,
                y,
            },
            None => Placement::Cascade(self.window),
        };
        windows::request_open(start, placement);
    }

    /// The tab menu's "Move to another window" and a tab let go over another window's strip
    /// (D-089): the tab closes here and opens in window `target` as it was, at place `index` of
    /// its strip (the end when `None`), and that window comes to the front. Unlike a new
    /// window, the only tab of a window may go: the window then closes with it.
    pub fn move_tab_to_window(&mut self, id: TabId, target: WindowId, index: Option<usize>) {
        if target == self.window || !windows::is_open(target) {
            return;
        }
        let moved = if let Some(video) = self.take_video_tab(id) {
            Moved::Video(Box::new(video))
        } else if let Some(page) = self.take_browse_tab(id) {
            Moved::Page(page)
        } else {
            return;
        };
        windows::request_merge(target, moved, index, self.window);
    }

    /// A tab dragged to place `to` of its own strip and let go there (D-090).
    pub fn reorder_tab(&mut self, id: TabId, to: usize) {
        let Some(tab) = self.tab_ref_by_id(id) else {
            return;
        };
        self.place_in_strip(tab, to);
        self.sync();
    }

    /// Takes the video tab `id` out of this window, for another: what it shows and how, and the
    /// tab closes here (it doesn't count as a closed tab for Ctrl+Shift+T).
    pub fn take_video_tab(&mut self, id: TabId) -> Option<MovedVideo> {
        let index = self.open_tab_by_id(id)?;
        // Its export belongs to this window's editor: the tab stays until the export is over.
        if self.video_edit_exporting(id) {
            self.note(self.ui().global::<crate::Strings>().get_export_busy_move());
            return None;
        }
        let tab = &self.tabs[index];
        let path = tab.path.clone()?;
        let st = &tab.state;
        let known = tab.state_is_current() && tab.opening.is_none();
        let moved = MovedVideo {
            path: path.clone(),
            position: if let Some(at) = tab.waiting_at {
                Some(at)
            } else if known && !st.eof {
                Some(st.position)
            } else {
                None
            },
            paused: !known || st.paused || st.eof || tab.waiting_at.is_some() || tab.asleep(),
            volume: st.volume,
            // Muted only for a take of the editor: the tab goes with its own mute.
            muted: self.video_edit_true_mute(id).unwrap_or(st.muted),
            context: tab.context.clone(),
            detour: tab.detour.clone(),
            photos: tab.photo.as_ref().map(|s| s.list.clone()),
        };
        let remembered = self.closed_tabs.len();
        self.close_tab_at(index);
        // The last tab closes the window instead and is not remembered: only drop what this
        // call added.
        if self.closed_tabs.len() > remembered
            && self.closed_tabs.last().is_some_and(|(p, _)| *p == path)
        {
            self.closed_tabs.pop();
        }
        Some(moved)
    }

    /// Takes the browse tab `id` out of this window, for another: its page. Home moves like any
    /// other browse tab (D-088).
    pub fn take_browse_tab(&mut self, id: TabId) -> Option<Page> {
        let index = self.browse.iter().position(|t| t.id == id)?;
        let page = self.browse[index].page().clone();
        self.close_browse_at(index);
        Some(page)
    }

    /// A video tab moved here from another window: it opens in a new tab in front, at the same
    /// moment, playing or paused as it was. `at`: its place in the strip (the end if `None`).
    pub fn adopt_video(&mut self, video: MovedVideo, at: Option<usize>) {
        // A photo tab comes over as a photo tab, with the list it was going through.
        if crate::folder::is_photo_file(&video.path) {
            self.open_photo(&video.path, video.photos, super::photo_view::Target::New);
            if let Some(at) = at {
                self.place_in_strip(TabRef::Video(self.active), at);
                self.sync();
            }
            return;
        }
        let Some(index) = self.empty_or_new_tab() else {
            return;
        };
        if self.showing_home {
            self.save_browse_scroll();
        } else {
            self.save_position(true);
        }
        self.stop_preview();
        self.active = index;
        // Paused, it loads like a tab opened in the background (paused at that moment); playing,
        // like any open.
        self.start_open(index, &video.path, video.position, video.paused);
        if let Some(at) = at {
            self.place_in_strip(TabRef::Video(index), at);
        }
        let tab = &mut self.tabs[index];
        tab.context = video.context;
        tab.detour = video.detour;
        tab.apply(PlayerCommand::SetVolume(video.volume));
        tab.apply(PlayerCommand::SetMute(video.muted));
        self.showing_home = false;
        self.ui().set_has_media(true);
        self.after_tab_switch();
    }

    /// A browse tab moved here from another window: the Home this window started with shows its
    /// page.
    pub fn adopt_page(&mut self, page: Page) {
        self.replace_page(page);
        self.adopt_front_page();
        self.refresh_history();
        self.sync();
    }

    /// A browse tab moved here from another window: a new tab in front showing its page, at
    /// place `at` of the strip (the end if `None`).
    pub fn adopt_page_tab(&mut self, page: Page, at: Option<usize>) {
        self.open_browse_tab(page, true);
        if let Some(at) = at {
            self.place_in_strip(TabRef::Browse(self.browse.len() - 1), at);
            self.sync();
        }
    }

    /// Moves `tab` to place `at` among the others in the strip. The strip is ordered by the
    /// number each tab got when it opened, so it takes the number of the tab it pushes right
    /// and the tabs from there on move up by one.
    fn place_in_strip(&mut self, tab: TabRef, at: usize) {
        let others: Vec<u64> = self
            .strip_order()
            .into_iter()
            .filter(|t| *t != tab)
            .map(|t| self.strip_seq_of(t))
            .collect();
        let seq = tabdrag::seq_for_insert(&others, at, self.strip_seq);
        for (i, t) in self.browse.iter_mut().enumerate() {
            if TabRef::Browse(i) != tab && t.seq >= seq {
                t.seq += 1;
            }
        }
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if t.loaded && TabRef::Video(i) != tab && t.seq >= seq {
                t.seq += 1;
            }
        }
        match tab {
            TabRef::Browse(i) => self.browse[i].seq = seq,
            TabRef::Video(i) => self.tabs[i].seq = seq,
        }
        self.strip_seq += 1;
    }

    fn strip_seq_of(&self, tab: TabRef) -> u64 {
        match tab {
            TabRef::Browse(i) => self.browse[i].seq,
            TabRef::Video(i) => self.tabs[i].seq,
        }
    }

    /// The window is closing: every tab's position is saved, and every player and the hover
    /// preview stop, so the sound ends at once.
    pub fn close_window(&mut self) {
        // A running export stops now: the process may end right after this.
        self.video_edit_stop();
        crate::watch::forget_window(self.window);
        self.play_flush_memo();
        self.save_position(true);
        self.stop_preview();
        for tab in &self.tabs {
            tab.apply(PlayerCommand::Stop);
        }
    }

    /// After the window's GL resources are gone (`RenderingTeardown`): the players shut down on
    /// threads of their own, so the other windows don't freeze meanwhile.
    pub fn retire_all_tabs(&mut self) {
        for tab in self.tabs.drain(..) {
            tab.retire_after_teardown();
        }
        for (_, tab) in self.graveyard.drain(..) {
            tab.retire_after_teardown();
        }
    }
}
