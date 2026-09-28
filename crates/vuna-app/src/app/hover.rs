//! Hover previews on Home cards (see `crate::preview`), and opening a card where its preview is.

use super::App;
use crate::PreviewState;
use crate::preview::Preview;
use slint::ComponentHandle;
use std::sync::atomic::Ordering;

impl App {
    /// The pointer rested on card `index` of `section` (as in [`App::home_video`]); its
    /// thumbnail is `width`×`height` logical pixels.
    pub fn start_preview(&mut self, section: i32, index: usize, width: f32, height: f32) {
        let Some(entry) = self.home_entry(section, index) else {
            return;
        };
        if self.preview.is_none() {
            let ui = self.ui.clone();
            let dirty = self.dirty.clone();
            match Preview::new(move || {
                if !dirty.swap(true, Ordering::AcqRel) {
                    let ui = ui.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = ui.upgrade() {
                            ui.invoke_sync_tick();
                        }
                    });
                }
            }) {
                Ok(p) => self.preview = Some(p),
                Err(e) => {
                    tracing::warn!("preview player: {e}");
                    return;
                }
            }
        }
        let ui = self.ui();
        let scale = ui.window().scale_factor();
        let key = format!("{section}:{index}");
        // From where you left off, like YouTube; otherwise from the start.
        let start = entry.resume.unwrap_or(0.0);
        if let Some(p) = self.preview.as_mut() {
            p.start(
                key.clone(),
                entry.path,
                start,
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            );
        }
        let state = ui.global::<PreviewState>();
        state.set_ready(false);
        state.set_key(key.into());
        ui.window().request_redraw();
    }

    pub fn stop_preview(&mut self) {
        if let Some(p) = self.preview.as_mut() {
            p.stop();
        }
        let ui = self.ui();
        let state = ui.global::<PreviewState>();
        state.set_ready(false);
        state.set_key("".into());
    }

    pub fn scrub_preview(&self, fraction: f32) {
        if let Some(p) = &self.preview {
            p.scrub(fraction);
        }
    }

    /// In `sync`: show the preview once its first frames are drawn.
    pub(super) fn sync_preview(&mut self) {
        let Some(p) = self.preview.as_mut().filter(|p| p.key.is_some()) else {
            return;
        };
        let ready = p.check_ready();
        let ui = self.ui();
        let state = ui.global::<PreviewState>();
        if ready && !state.get_ready() {
            state.set_ready(true);
        }
        // A new frame: redraw the card (see PreviewState.tick).
        state.set_tick(state.get_tick().wrapping_add(1));
    }

    /// Opens a Home card. If it was being previewed, the video continues from the preview's
    /// spot (YouTube does the same).
    pub fn open_card(&mut self, section: i32, index: usize) {
        let Some(path) = self.home_video(section, index) else {
            return;
        };
        let key = format!("{section}:{index}");
        let at = self
            .preview
            .as_ref()
            .filter(|p| p.key.as_deref() == Some(key.as_str()) && p.shown)
            .and_then(|p| p.position());
        self.stop_preview();
        self.open_in_new_tab(&path);
        if let Some(position) = at {
            let wanted = std::fs::canonicalize(&path).unwrap_or(path);
            if let Some(tab) = self.tabs.get(self.active)
                && tab.opening.as_deref() == Some(wanted.as_path())
            {
                self.pending_start = Some((tab.id, position));
            }
        }
    }
}
