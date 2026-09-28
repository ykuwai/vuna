//! Right-click menus: what was clicked, which actions apply to it, and running the chosen one.
//! The labels and icons are in `context.slint` (translated there); Rust only picks actions.

use super::App;
use crate::home::Page;
use crate::{ContextItem, Icons, Strings};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::time::Duration;
use vuna_core::{Clock, MediaId, PlayerCommand, SeekTarget};

/// What a menu was opened on.
#[derive(Clone, Debug)]
pub enum Target {
    /// The playing video, at the moment that was right-clicked.
    Video {
        time: f64,
    },
    /// A card or row on Home: `section` as in [`App::home_video`].
    HomeVideo {
        section: i32,
        index: usize,
    },
    /// A folder section on Home.
    HomeFolder(usize),
    /// Side panel rows: a file in the same folder, a chapter, a queued video.
    PanelFile(usize),
    Chapter(usize),
    Queued(usize),
    /// Index into `App::tabs`.
    Tab(usize),
    /// A row of the sidebar folder tree.
    Tree(usize),
}

fn item(action: &str) -> ContextItem {
    ContextItem {
        action: action.into(),
        ..Default::default()
    }
}

/// An item with a divider above it.
fn after_line(action: &str) -> ContextItem {
    ContextItem {
        separator: true,
        ..item(action)
    }
}

impl App {
    /// Called when an element asks for its menu (`kind` and `a`/`b` as sent by the UI). `x`, `y`
    /// are window coordinates of the click.
    pub fn open_menu(&mut self, kind: &str, a: i32, b: i32, x: f32, y: f32) {
        let index = usize::try_from(b).unwrap_or(usize::MAX);
        let first = usize::try_from(a).unwrap_or(usize::MAX);
        let target = match kind {
            "video" => Target::Video {
                time: self.state().position,
            },
            "item" => Target::HomeVideo { section: a, index },
            "home-folder" => Target::HomeFolder(first),
            "panel" => match a {
                0 => Target::PanelFile(index),
                1 => Target::Chapter(index),
                _ => Target::Queued(index),
            },
            "tab" => match self.open_tab_indices().get(first) {
                Some(&i) => Target::Tab(i),
                None => return,
            },
            "tree" => Target::Tree(first),
            _ => return,
        };
        let items = self.menu_items(&target);
        if items.is_empty() {
            return;
        }
        let ui = self.ui();
        ui.set_menu_items(ModelRc::new(VecModel::from(items)));
        ui.set_menu_x(x);
        ui.set_menu_y(y);
        ui.set_menu_open(true);
        self.menu_target = Some(target);
    }

    /// The file a target refers to, if any.
    fn target_path(&self, target: &Target) -> Option<PathBuf> {
        match *target {
            Target::Video { .. } => self.current_path(),
            Target::HomeVideo { section, index } => self.home_video(section, index),
            Target::HomeFolder(s) => self
                .home
                .lock()
                .unwrap()
                .folders
                .get(s)
                .map(|f| f.path.clone()),
            Target::PanelFile(i) => self.siblings().0.get(i).cloned(),
            Target::Chapter(_) => None,
            Target::Queued(i) => self.queue.get(i).cloned(),
            Target::Tab(i) => self.tabs.get(i).and_then(|t| t.path.clone()),
            Target::Tree(row) => self.tree_rows.borrow().get(row).cloned(),
        }
    }

    /// The fingerprint of a file, from what we already know or computed now (a few reads).
    fn media_of(&self, path: &std::path::Path) -> Option<MediaId> {
        if let Some(t) = self
            .tabs
            .iter()
            .find(|t| t.path.as_deref() == Some(path) && t.media.is_some())
        {
            return t.media.clone();
        }
        {
            let mut home = self.home.lock().unwrap();
            if let Some(e) = home
                .all_entries_mut()
                .find(|e| e.path == path && e.media.is_some())
            {
                return e.media.clone();
            }
        }
        if let Some(e) = self.sibling_thumbs.lock().unwrap().get(path)
            && e.media.is_some()
        {
            return e.media.clone();
        }
        vuna_library::fingerprint(path).ok()
    }

    fn is_favorite(&self, path: &std::path::Path) -> bool {
        match (&self.library, self.media_of(path)) {
            (Some(lib), Some(id)) => lib.is_favorite(&id).unwrap_or(false),
            _ => false,
        }
    }

    /// Anything is playing (or paused) in a tab, so a queue makes sense.
    fn has_player(&self) -> bool {
        !self.open_tab_indices().is_empty()
    }

    /// Actions for a video file: play, queue, favorite, then path actions.
    fn video_items(&self, path: &std::path::Path, play: &[&str]) -> Vec<ContextItem> {
        let mut items: Vec<ContextItem> = play.iter().map(|a| item(a)).collect();
        if self.has_player() && self.current_path().as_deref() != Some(path) {
            items.push(after_line("play-next"));
            items.push(item("queue"));
        }
        items.push(after_line(if self.is_favorite(path) {
            "unfavorite"
        } else {
            "favorite"
        }));
        items.push(after_line("copy-path"));
        items.push(item("reveal"));
        items
    }

    fn menu_items(&self, target: &Target) -> Vec<ContextItem> {
        let path = self.target_path(target);
        match *target {
            Target::Video { time } => {
                let Some(path) = path else { return Vec::new() };
                let at = Clock(time).to_string();
                vec![
                    item("thumbnail"),
                    ContextItem {
                        hint: at.clone().into(),
                        ..item("chapter")
                    },
                    ContextItem {
                        hint: at.into(),
                        ..item("copy-time")
                    },
                    after_line(if self.is_favorite(&path) {
                        "unfavorite"
                    } else {
                        "favorite"
                    }),
                    ContextItem {
                        hint: "Ctrl+Shift+C".into(),
                        ..after_line("copy-path")
                    },
                    item("reveal"),
                ]
            }
            Target::HomeVideo { section, .. } => {
                let Some(path) = path else { return Vec::new() };
                let mut items = self.video_items(&path, &["play"]);
                let history = section == -1 || (section == -2 && self.page == Page::History);
                if history {
                    items.push(after_line("remove-history"));
                }
                items
            }
            Target::PanelFile(_) => {
                let Some(path) = path else { return Vec::new() };
                let mut items = if self.current_path().as_deref() == Some(path.as_path()) {
                    self.video_items(&path, &[])
                } else {
                    self.video_items(&path, &["play", "play-new-tab"])
                };
                items.push(after_line("rename"));
                if let Some(first) = items.first_mut() {
                    first.separator = false;
                }
                items
            }
            Target::Queued(_) => {
                let Some(path) = path else { return Vec::new() };
                vec![
                    item("play"),
                    item("unqueue"),
                    after_line(if self.is_favorite(&path) {
                        "unfavorite"
                    } else {
                        "favorite"
                    }),
                    after_line("copy-path"),
                    item("reveal"),
                ]
            }
            Target::Chapter(i) => {
                let Some(m) = self.tab().markers().get(i).cloned() else {
                    return Vec::new();
                };
                let mut items = vec![ContextItem {
                    hint: Clock(m.time).to_string().into(),
                    ..item("jump")
                }];
                // Chapters from the file itself can't be changed.
                if m.bookmark.is_some() {
                    items.push(item("rename"));
                    items.push(after_line("remove-chapter"));
                }
                items
            }
            Target::Tab(i) => {
                let mut items = vec![item("close-tab")];
                if self.open_tab_indices().len() > 1 {
                    items.push(item("close-others"));
                }
                if !self.closed_tabs.is_empty() {
                    items.push(item("reopen-tab"));
                }
                if self.tabs.get(i).is_some_and(|t| t.path.is_some()) {
                    items.push(after_line("copy-path"));
                    items.push(item("reveal"));
                }
                items
            }
            Target::HomeFolder(_) => {
                let Some(dir) = path else { return Vec::new() };
                let saved = self
                    .home
                    .lock()
                    .unwrap()
                    .saved
                    .iter()
                    .any(|(p, _)| *p == dir);
                let mut items = vec![item("open-folder")];
                if !saved {
                    items.push(item("save-folder"));
                }
                items.push(item("hide-folder"));
                items.push(after_line("copy-path"));
                items.push(item("reveal"));
                items
            }
            Target::Tree(_) => {
                let Some(dir) = path else { return Vec::new() };
                let saved = self
                    .home
                    .lock()
                    .unwrap()
                    .saved
                    .iter()
                    .any(|(p, _)| *p == dir);
                let mut items = vec![item("open-folder")];
                if saved {
                    items.push(item("unsave-folder"));
                } else {
                    items.push(item("save-folder"));
                }
                items.push(after_line("copy-path"));
                items.push(item("reveal"));
                items
            }
        }
    }

    /// Runs the chosen menu action on the target the menu was opened for.
    pub fn menu_action(&mut self, action: &str, _arg: i32) {
        let Some(target) = self.menu_target.take() else {
            return;
        };
        let path = self.target_path(&target);
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let strings = ui.global::<Strings>();
        match (action, &target) {
            ("copy-path", _) => {
                if let Some(p) = path {
                    self.copy_path(&p);
                }
            }
            ("reveal", _) => {
                if let Some(p) = path {
                    self.reveal(&p);
                }
            }
            ("favorite" | "unfavorite", _) => {
                let on = action == "favorite";
                if let (Some(p), Some(lib)) = (path, self.library.clone())
                    && let Some(id) = self.media_of(&p)
                {
                    match lib.set_favorite(&id, on) {
                        Ok(()) => self.flash(
                            icons.get_star(),
                            if on {
                                strings.get_favorited()
                            } else {
                                strings.get_unfavorited()
                            },
                        ),
                        Err(e) => tracing::warn!("set_favorite: {e}"),
                    }
                }
            }
            ("play-next" | "queue", _) => {
                if let Some(p) = path {
                    self.queue.retain(|q| *q != p);
                    self.ensure_thumb(&p);
                    if action == "play-next" {
                        self.queue.push_front(p);
                        self.flash(icons.get_queue(), strings.get_playing_next());
                    } else {
                        self.queue.push_back(p);
                        self.flash(icons.get_add_queue(), strings.get_queued());
                    }
                    self.sync();
                }
            }
            ("unqueue", Target::Queued(i)) => {
                self.queue.remove(*i);
                self.sync();
            }
            ("play", Target::Queued(i)) => self.play_queued(*i),
            ("play", Target::PanelFile(_)) => {
                if let Some(p) = path {
                    self.open(&p);
                }
            }
            ("play" | "play-new-tab", _) => {
                if let Some(p) = path {
                    self.open_in_new_tab(&p);
                }
            }
            ("remove-history", Target::HomeVideo { section, index }) => {
                self.remove_recent(*section, *index);
            }
            ("rename", Target::PanelFile(i)) => self.edit_panel_row(0, *i),
            ("rename", Target::Chapter(i)) => self.edit_panel_row(1, *i),
            ("jump", Target::Chapter(i)) => {
                if let Some(m) = self.tab().markers().get(*i) {
                    self.apply(PlayerCommand::Seek(SeekTarget::Absolute(m.time)));
                }
            }
            ("remove-chapter", Target::Chapter(i)) => self.remove_marker(*i),
            ("thumbnail", Target::Video { time }) => {
                if self.set_thumbnail_at(*time) {
                    self.flash(icons.get_image(), strings.get_thumbnail_set());
                }
            }
            ("chapter", Target::Video { time }) => {
                if let Some(row) = self.add_chapter_at(*time) {
                    self.edit_panel_row(1, row);
                }
            }
            ("copy-time", Target::Video { time }) => {
                let name = self
                    .current_path()
                    .map(|p| crate::folder::file_name(&p))
                    .unwrap_or_default();
                let text = format!("{name} {}", Clock(*time));
                if arboard::Clipboard::new()
                    .and_then(|mut c| c.set_text(text))
                    .is_ok()
                {
                    self.flash(icons.get_copy(), strings.get_copied());
                }
            }
            ("close-tab", Target::Tab(i)) => self.close_tab_at(*i),
            ("close-others", Target::Tab(i)) => {
                let keep = self.tabs.get(*i).map(|t| t.id);
                // From the end, so indices stay valid.
                for j in self.open_tab_indices().into_iter().rev() {
                    if Some(self.tabs[j].id) != keep {
                        self.close_tab_at(j);
                    }
                }
                if let Some(k) = keep.and_then(|id| self.tabs.iter().position(|t| t.id == id)) {
                    self.activate_tab(k);
                }
            }
            ("reopen-tab", _) => self.reopen_closed_tab(),
            ("open-folder", _) => {
                if let Some(dir) = path {
                    self.show_page(Page::Folder(dir));
                }
            }
            ("save-folder", _) => {
                if let Some(dir) = path {
                    self.save_folder(&dir);
                }
            }
            ("unsave-folder", _) => {
                if let (Some(dir), Some(lib)) = (path, self.library.clone()) {
                    if let Err(e) = lib.remove_saved_folder(&dir) {
                        tracing::warn!("remove_saved_folder: {e}");
                    }
                    self.tree_expanded.remove(&dir);
                    self.refresh_history();
                }
            }
            ("hide-folder", Target::HomeFolder(s)) => self.hide_home_folder(*s),
            _ => tracing::debug!("menu action {action} does not apply to {target:?}"),
        }
    }

    /// Opens the side panel on `tab` (0 folder, 1 chapters) with `row` in rename mode.
    pub fn edit_panel_row(&self, tab: i32, row: usize) {
        let ui = self.ui();
        ui.set_panel_tab(tab);
        ui.set_panel_open(true);
        ui.set_panel_edit_index(row as i32);
        // Back to "none" so the next request triggers again.
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_panel_edit_index(-1);
            }
        });
    }

    /// Makes a thumbnail for a queued file from another folder (worker thread).
    fn ensure_thumb(&self, path: &std::path::Path) {
        if self.sibling_thumbs.lock().unwrap().contains_key(path) {
            return;
        }
        let Some(lib) = self.library.clone() else {
            return;
        };
        let thumbs = self.sibling_thumbs.clone();
        let ui = self.ui.clone();
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let mut entry = crate::home::VideoEntry::bare(&path);
            crate::home::complete_entry(&lib, &mut entry);
            thumbs.lock().unwrap().insert(path, entry);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        });
    }

    /// Plays queue entry `i` in the visible tab; the ones before it are dropped (YouTube).
    pub fn play_queued(&mut self, i: usize) {
        if i >= self.queue.len() {
            return;
        }
        self.queue.drain(..i);
        if let Some(next) = self.queue.pop_front() {
            if self.showing_home || !self.has_player() {
                self.open_in_new_tab(&next);
            } else {
                self.open(&next);
            }
        }
    }
}
