//! The card under a tab the pointer rests on (D-058, see tabcard.slint), and the speaker mark's
//! mute toggle. For a video tab the picture is the frame at the place where the tab is: a
//! thumbnailer of its own decodes it, so a tab in the background (or asleep, or not loaded yet)
//! needs no player for it.

use super::App;
use crate::TabCard;
use crate::browse::TabRef;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use vuna_core::{Clock, PlayerCommand, TabId};
use vuna_player::{Thumbnail, Thumbnailer};

/// Width of the frame made for the card, in pixels (it is shown about 250 logical pixels wide).
const CARD_FRAME_WIDTH: u32 = 480;

/// What the open card holds.
pub struct CardFrame {
    /// Dropped (on a thread of its own: it joins its worker) when the card goes away.
    _thumbnailer: Thumbnailer,
}

impl App {
    /// The card asks for what to show for tab `id`. Nothing for the tab in front.
    pub fn tab_card_open(&mut self, id: TabId) {
        self.tab_card_release();
        let Some(tab) = self.tab_ref_by_id(id) else {
            return;
        };
        let ui = self.ui();
        let card = ui.global::<TabCard>();
        match tab {
            TabRef::Browse(i) => {
                if self.showing_home && i == self.active_browse {
                    return;
                }
                let page = self.browse[i].page().clone();
                card.set_kind(crate::browse::page_kind(&page));
                card.set_title(self.browse_title(&page).into());
                card.set_detail(match &page {
                    crate::home::Page::Folder(dir) => dir.display().to_string().into(),
                    _ => "".into(),
                });
                card.set_time("".into());
                card.set_has_thumb(false);
                card.set_ready(true);
            }
            TabRef::Video(i) => {
                if !self.showing_home && i == self.active {
                    return;
                }
                let tab = &self.tabs[i];
                let (position, duration) = if tab.state_is_current() {
                    (tab.state.position, tab.state.duration())
                } else {
                    // Not loaded yet (opened in the background) or loading again: where it waits.
                    (tab.waiting_at.unwrap_or(0.0), 0.0)
                };
                let position = if tab.state.eof && tab.state_is_current() {
                    duration
                } else {
                    position
                };
                let path = tab.path.clone();
                card.set_kind(0);
                card.set_title(tab.label().into());
                card.set_detail(
                    path.as_deref()
                        .and_then(std::path::Path::parent)
                        .map(crate::folder::file_name)
                        .unwrap_or_default()
                        .into(),
                );
                card.set_time(if duration > 0.0 {
                    format!("{} / {}", Clock(position), Clock(duration)).into()
                } else {
                    Clock(position).to_string().into()
                });
                card.set_has_thumb(false);
                card.set_ready(true);
                if let Some(path) = path {
                    self.tab_card_frame = self.frame_at(&path, position);
                }
            }
        }
    }

    /// The card went away or moved to another tab: what was made for it is let go.
    pub fn tab_card_release(&mut self) {
        self.tab_card_generation.fetch_add(1, Ordering::AcqRel);
        if let Some(frame) = self.tab_card_frame.take() {
            // A thumbnailer joins its thread when dropped, which may take a moment.
            let _ = std::thread::Builder::new()
                .name("vuna-card-close".into())
                .spawn(move || drop(frame));
        }
    }

    /// Decodes the frame of `path` at `position` and puts it on the card when it is there.
    fn frame_at(&self, path: &std::path::Path, position: f64) -> Option<CardFrame> {
        let generation = self.tab_card_generation.clone();
        let mine = generation.load(Ordering::Acquire);
        let ui = self.ui.clone();
        let make = move |thumb: Thumbnail| {
            let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &thumb.rgba,
                thumb.width,
                thumb.height,
            );
            let aspect = thumb.width as f32 / thumb.height.max(1) as f32;
            let (ui, generation) = (ui.clone(), generation.clone());
            let _ = slint::invoke_from_event_loop(move || {
                if generation.load(Ordering::Acquire) != mine {
                    return;
                }
                if let Some(ui) = ui.upgrade() {
                    let card = ui.global::<TabCard>();
                    card.set_thumb(Image::from_rgba8(buffer));
                    card.set_aspect(aspect);
                    card.set_has_thumb(true);
                }
            });
        };
        match Thumbnailer::new(path, CARD_FRAME_WIDTH, make) {
            Ok(thumbnailer) => {
                thumbnailer.request(position);
                Some(CardFrame {
                    _thumbnailer: thumbnailer,
                })
            }
            Err(e) => {
                tracing::warn!("tab card picture unavailable: {e}");
                None
            }
        }
    }

    /// The speaker mark of a tab: mutes it, or unmutes it. The tab keeps playing either way.
    pub fn toggle_tab_mute(&mut self, id: TabId) {
        if let Some(i) = self.open_tab_by_id(id) {
            self.tabs[i].apply(PlayerCommand::ToggleMute);
            self.poke();
        }
    }
}

/// Counter shared with the frames' callbacks: a frame for an earlier card is dropped.
pub fn new_generation() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(0))
}
