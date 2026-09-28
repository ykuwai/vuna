//! Window-level state: the open tabs and everything about the controls that isn't per video.

use crate::tab::Tab;
use crate::{AppWindow, view};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, Image, SharedString};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vuna_core::{Clock, PlayerCommand, PlayerState, TabId};

/// Controls stay up this long after the last pointer or key activity while playing.
pub const CONTROLS_TIMEOUT: Duration = Duration::from_secs(3);

/// Height of the controls over the video, used to lift subtitles above them.
const CONTROLS_HEIGHT: f32 = 72.0;

pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "sup"];

/// A folder and the videos in it.
type FolderListing = (PathBuf, Vec<PathBuf>);

pub struct App {
    pub ui: slint::Weak<AppWindow>,
    /// Always at least one tab.
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: TabId,
    /// Shared "a player changed" flag, see `Tab::new`.
    dirty: Arc<AtomicBool>,

    pub last_activity: Instant,
    pub last_key: Instant,
    pub pointer_inside: bool,
    pub last_click: Option<Instant>,
    /// Clicks are ignored until then, right after a double click: the window switching to
    /// full screen can deliver one more release event.
    pub ignore_clicks_until: Instant,
    last_scrub: Instant,
    subtitles_lifted: bool,
    /// Videos in the current video's folder (listed on a worker thread).
    pub folder: Arc<Mutex<Option<FolderListing>>>,
}

impl App {
    pub fn new(ui: &AppWindow, dirty: Arc<AtomicBool>) -> Result<Self, String> {
        let first = Tab::new(1, ui.as_weak(), dirty.clone())?;
        Ok(App {
            ui: ui.as_weak(),
            tabs: vec![first],
            active: 0,
            next_tab_id: 2,
            dirty,
            last_activity: Instant::now(),
            last_key: Instant::now() - CONTROLS_TIMEOUT,
            pointer_inside: false,
            last_click: None,
            ignore_clicks_until: Instant::now(),
            last_scrub: Instant::now(),
            subtitles_lifted: false,
            folder: Arc::default(),
        })
    }

    pub fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("window alive")
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    pub fn tabs_mut(&mut self) -> &mut [Tab] {
        &mut self.tabs
    }

    /// State of the visible tab.
    pub fn state(&self) -> &PlayerState {
        &self.tab().state
    }

    pub fn duration(&self) -> f64 {
        self.tab().duration()
    }

    pub fn apply(&self, cmd: PlayerCommand) {
        self.tab().apply(cmd);
    }

    /// Refresh every tab's state snapshot and the window (after `sync-tick`).
    pub fn sync(&mut self) {
        self.dirty
            .store(false, std::sync::atomic::Ordering::Release);
        for tab in &mut self.tabs {
            tab.state = tab.player.state();
        }
        self.refresh_folder();
        view::sync(self);
    }

    /// Lists the current video's folder on a worker thread when the folder changes.
    fn refresh_folder(&mut self) {
        let Some(dir) = self
            .current_path()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        else {
            return;
        };
        if self
            .folder
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(d, _)| *d == dir)
        {
            return;
        }
        // Mark as in progress so we don't list twice.
        *self.folder.lock().unwrap() = Some((dir.clone(), Vec::new()));
        let folder = self.folder.clone();
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let files = crate::folder::videos_in(&dir);
            {
                let mut slot = folder.lock().unwrap();
                if slot.as_ref().is_some_and(|(d, _)| *d == dir) {
                    *slot = Some((dir, files));
                }
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui.upgrade() {
                    ui.invoke_sync_tick();
                }
            });
        });
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.state()
            .media
            .as_ref()
            .map(|m| m.path.clone())
            .filter(|p| !p.as_os_str().is_empty())
    }

    /// Videos in the current folder and the index of the current one.
    pub fn siblings(&self) -> (Vec<PathBuf>, Option<usize>) {
        let files = self
            .folder
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, f)| f.clone())
            .unwrap_or_default();
        let index = self
            .current_path()
            .and_then(|c| files.iter().position(|f| *f == c));
        (files, index)
    }

    /// Shift+N / Shift+P: the next or previous video in the same folder.
    pub fn open_sibling(&mut self, step: isize) -> bool {
        let (files, index) = self.siblings();
        let Some(index) = index else { return false };
        let target = index as isize + step;
        match usize::try_from(target).ok().and_then(|i| files.get(i)) {
            Some(path) => {
                let path = path.clone();
                self.open(&path);
                true
            }
            None => false,
        }
    }

    /// Opens a video in the visible tab (or adds a subtitle file to it).
    pub fn open(&mut self, path: &Path) {
        if has_extension(path, SUBTITLE_EXTENSIONS) {
            self.tab().player.add_subtitle(path);
            return;
        }
        let tab = self.tab_mut();
        tab.reset_thumbnails();
        tab.apply(PlayerCommand::Open {
            path: path.to_path_buf(),
            start: None,
        });
        self.ui().set_has_media(true);
        self.poke();
    }

    /// Ctrl+W / ⌘W, like a browser: closes the visible tab. The last tab goes back to the start
    /// screen instead; on the start screen it closes the window.
    pub fn close_tab(&mut self) {
        let ui = self.ui();
        if self.tabs.len() > 1 {
            self.tabs.remove(self.active);
            self.active = self.active.min(self.tabs.len() - 1);
            self.sync();
        } else if ui.get_has_media() {
            self.tab_mut().reset_thumbnails();
            self.apply(PlayerCommand::Stop);
            ui.set_has_media(false);
            if ui.window().is_fullscreen() {
                self.toggle_fullscreen();
            }
        } else {
            let _ = ui.hide();
        }
    }

    #[allow(dead_code)] // used once tabs land
    pub fn new_tab(&mut self) -> Result<TabId, String> {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs
            .push(Tab::new(id, self.ui.clone(), self.dirty.clone())?);
        Ok(id)
    }

    /// Something happened that should show the controls.
    pub fn poke(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn toggle_fullscreen(&mut self) {
        let ui = self.ui();
        let fs = !ui.window().is_fullscreen();
        ui.window().set_fullscreen(fs);
        ui.set_fullscreen(fs);
        self.poke();
    }

    pub fn flash(&self, icon: Image, text: impl Into<SharedString>) {
        let ui = self.ui();
        ui.set_bezel_icon(icon);
        ui.set_bezel_text(text.into());
        ui.set_bezel_seq(ui.get_bezel_seq().wrapping_add(1));
    }

    pub fn update_controls(&mut self) {
        let ui = self.ui();
        let fullscreen = ui.window().is_fullscreen();
        if ui.get_fullscreen() != fullscreen {
            ui.set_fullscreen(fullscreen);
        }
        let paused = self.state().paused;
        let recent = self.last_activity.elapsed() < CONTROLS_TIMEOUT;
        let from_key = self.last_key.elapsed() < CONTROLS_TIMEOUT;
        let visible = ui.get_has_media()
            && (paused
                || ui.get_pointer_over_controls()
                || ui.get_scrubbing()
                || (recent && (self.pointer_inside || fullscreen))
                || from_key);
        if ui.get_controls_visible() != visible {
            ui.set_controls_visible(visible);
        }
        // Lift subtitles above the controls while they are up.
        if visible != self.subtitles_lifted {
            self.subtitles_lifted = visible;
            let height = ui
                .window()
                .size()
                .to_logical(ui.window().scale_factor())
                .height;
            let covered = if visible {
                (CONTROLS_HEIGHT / height.max(1.0)) as f64
            } else {
                0.0
            };
            self.tab().player.set_bottom_inset(covered);
        }
        // Only hide the cursor in full screen (like YouTube). In a window the cursor always stays.
        let cursor_hidden = fullscreen && !visible && !paused;
        if ui.get_cursor_hidden() != cursor_hidden {
            ui.set_cursor_hidden(cursor_hidden);
            // Slint only applies a new cursor on the next pointer event; tell the window directly.
            ui.window().with_winit_window(|w: &winit::window::Window| {
                w.set_cursor_visible(!cursor_hidden);
            });
        }
    }

    pub fn seek_hover(&mut self, fraction: f32) {
        let duration = self.duration();
        if duration <= 0.0 {
            return;
        }
        let ui = self.ui.clone();
        self.tab_mut()
            .request_thumbnail(fraction as f64 * duration, &ui);
    }

    pub fn scrub(&mut self, fraction: f32) {
        self.seek_hover(fraction);
        // mpv coalesces seeks, but there is no point in sending more than ~30 per second.
        if self.last_scrub.elapsed() >= Duration::from_millis(30) {
            self.last_scrub = Instant::now();
            self.tab().player.scrub(fraction as f64 * self.duration());
        }
    }

    /// "0:34 · Middle part"
    pub fn describe(&self, fraction: f32) -> SharedString {
        let t = fraction as f64 * self.duration();
        let clock = Clock(t).to_string();
        match view::chapter_at(self.state(), t) {
            Some(title) => format!("{clock} · {title}").into(),
            None => clock.into(),
        }
    }
}

pub fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| list.iter().any(|x| x.eq_ignore_ascii_case(e)))
}
