//! What happens when a video reaches its end (D-060): the window's queue plays on in the tab
//! that is showing; otherwise, with autoplay on, the next video of the playlist the tab was
//! started from, or of the folder in the order the side panel shows. It works per tab, so a
//! video playing behind another tab moves on by itself as well.

use super::App;
use super::video_session::{EndAction, NextKind, end_action};
use crate::folder;
use crate::sync::MutexExt;
use crate::upnext;
use std::path::{Path, PathBuf};
use vuna_core::TabId;

/// A video autoplay chose to play after the one that ended in a tab.
pub struct Next {
    tab: TabId,
    /// The video that ended: the choice is dropped if the tab has left it since.
    from: PathBuf,
    /// `None` when `from` was the last one.
    next: Option<PathBuf>,
}

impl App {
    pub fn autoplay_on(&self) -> bool {
        !self.prefs.borrow().autoplay_off
    }

    /// The autoplay switch: the control bar, the settings and the command palette.
    pub fn set_autoplay(&mut self, on: bool) {
        if self.autoplay_on() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.autoplay_off = !on);
        // A setting of the app: every window's switch follows (D-062).
        crate::windows::each_ui(|ui| ui.set_autoplay(on));
    }

    /// Looks at every tab once per sync: a video that just ended plays the queued video (the
    /// visible tab only) or, with autoplay on, the next one in its context. Then plays what
    /// the workers have chosen.
    pub(super) fn play_queue_at_end(&mut self) {
        for i in 0..self.tabs.len() {
            let visible = i == self.active && !self.showing_home;
            // The queue belongs to the window: it waits until its tab is showing again.
            if i == self.active && self.showing_home && !self.queue.is_empty() {
                continue;
            }
            if !self.tabs[i].take_ended() {
                continue;
            }
            // A video held at its end by a seek never ends by itself (D-160): if mpv ran off
            // the end anyway it is put back, and neither the queue nor autoplay moves on.
            let held = super::endhold::recover_if_held(&self.tabs[i]);
            // The editor open on the tab keeps its video where it ended: a take recorded over
            // the end, and the edit, stay with it (mpv shows the last frame).
            let held = held || self.video_edit_holds(self.tabs[i].id);
            // The tab's next video is looked for on a worker, so only whether to look is
            // decided here.
            let action = end_action(
                self.autoplay_on(),
                held,
                self.tabs[i].sync.looping,
                false,
                visible && !self.queue.is_empty(),
                NextKind::Video,
            );
            match action {
                EndAction::Stay => {}
                EndAction::GoQueued => self.play_queued(0),
                EndAction::GoNext | EndAction::GoNextAndShow => self.choose_next(i),
            }
        }
        self.start_chosen();
    }

    /// Finds what follows the video that ended in tab `index`. The playlist is at hand; a
    /// folder is listed on a worker (the disk, and the library for the sort).
    fn choose_next(&mut self, index: usize) {
        let tab = &self.tabs[index];
        let (Some(from), id) = (tab.path.clone(), tab.id) else {
            return;
        };
        // Its volume is out: there is nothing to list, and nothing to move on to (D-084).
        if super::devices::is_gone_path(&from) || tab.source_gone.is_some() {
            return;
        }
        // The tab stays awake until the choice has been played (see `Tab::may_sleep`).
        self.tabs[index].autoplay_pending = true;
        let tab = &self.tabs[index];
        // The list goes on from the video it stands at: while a video from the queue plays,
        // that is the one the queue interrupted, and the list goes past what was taken (D-209).
        let base = tab.anchor().map_or_else(|| from.clone(), Path::to_path_buf);
        let played = tab
            .detour
            .as_ref()
            .map(|d| d.played.clone())
            .unwrap_or_default();
        let turned_down = |p: &Path| !(p.is_file() && !super::devices::is_gone_path(p));
        if let Some(ctx) = &tab.context
            && ctx.paths.contains(&base)
        {
            let next = upnext::next_in_list(&ctx.paths, &base, &played, turned_down);
            self.push_chosen(id, from, next);
            return;
        }
        let Some(dir) = base.parent().map(Path::to_path_buf) else {
            self.tabs[index].autoplay_pending = false;
            return;
        };
        let sort = self.prefs.borrow().panel_sort(&dir);
        let library = self.library.clone();
        let pending = self.pending_autoplay.clone();
        let ui = self.ui.clone();
        // A worker that cannot start would leave the tab waiting for a choice for ever.
        let spawned = crate::spawn::named("vuna-autoplay-next", move || {
            // The listing has already left out the videos marked not interested (D-034).
            let list = folder::list_folder(library.as_deref(), &dir, sort, Some(&base));
            let next = upnext::next_in_list(&list.files, &base, &played, turned_down);
            log_choice(&from, next.as_deref());
            pending.locked().push(Next {
                tab: id,
                from,
                next,
            });
            super::notify::tick(&ui);
        });
        if !spawned {
            self.tabs[index].autoplay_pending = false;
        }
    }

    fn push_chosen(&mut self, tab: TabId, from: PathBuf, next: Option<PathBuf>) {
        log_choice(&from, next.as_deref());
        self.pending_autoplay
            .locked()
            .push(Next { tab, from, next });
    }

    /// Opens the chosen videos in their tabs, in place of the ones that ended.
    fn start_chosen(&mut self) {
        let chosen: Vec<Next> = std::mem::take(&mut *self.pending_autoplay.locked());
        for Next { tab, from, next } in chosen {
            let Some(index) = self.tabs.iter().position(|t| t.id == tab) else {
                continue;
            };
            self.tabs[index].autoplay_pending = false;
            let t = &self.tabs[index];
            let Some(next) = next else {
                continue;
            };
            // The user may have moved on (another video, a seek back) while it was chosen.
            if t.path.as_deref() != Some(from.as_path())
                || !t.state.eof
                || t.opening.is_some()
                || t.asleep()
                || !self.autoplay_on()
                || self.video_edit_holds(tab)
                || super::devices::is_gone_path(&next)
            {
                continue;
            }
            let show = index == self.active && !self.showing_home;
            let context = self.tabs[index].context.take();
            self.open_at_tab(index, &next, None, show);
            self.tabs[index].context = context;
        }
    }
}

fn log_choice(from: &Path, next: Option<&Path>) {
    match next {
        Some(next) => tracing::info!("autoplay: {} -> {}", from.display(), next.display()),
        None => tracing::info!("autoplay: {} is the last one", from.display()),
    }
}
