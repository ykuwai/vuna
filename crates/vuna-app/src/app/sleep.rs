//! Keeping memory in check with many tabs (D-024): only the few most recently shown tabs keep
//! their mpv open. The others sleep (see `tab::sleep`) and wake when shown again.

use super::App;
use crate::tab::{SleepCandidate, tabs_to_sleep};
use slint::ComponentHandle;

/// Tabs whose mpv stays open, the visible one included. A 1080p tab takes about 200 MB and a
/// 4K one about 500 MB with software decoding, so this keeps a window of tabs near 1-2 GB,
/// while switching among the last few stays instant.
pub const AWAKE_TABS: usize = 4;

impl App {
    /// The visible tab always has its player (it may have slept in the background).
    pub(super) fn wake_active(&mut self) {
        let tab = &mut self.tabs[self.active];
        if !tab.asleep() {
            return;
        }
        match tab.wake() {
            Ok(()) => tracing::info!(
                "tab {} woke up at {:.1}s{}",
                tab.id,
                tab.state.position,
                if tab.state.eof { " (ended)" } else { "" }
            ),
            Err(e) => tracing::warn!("tab {} could not wake: {e}", tab.id),
        }
    }

    /// Puts the longest unseen background tabs to sleep while more than `AWAKE_TABS` are awake.
    pub(super) fn rest_tabs(&mut self) {
        let candidates: Vec<SleepCandidate> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| SleepCandidate {
                awake: t.loaded && !t.asleep(),
                may_sleep: i != self.active && t.may_sleep(),
                last_shown: t.last_shown,
            })
            .collect();
        for i in tabs_to_sleep(&candidates, AWAKE_TABS) {
            let tab = &mut self.tabs[i];
            if let Some(remains) = tab.sleep() {
                tracing::info!(
                    "tab {} asleep at {:.1}s (its mpv closed to save memory)",
                    tab.id,
                    tab.state.position
                );
                self.retired.push(remains);
            }
        }
        if !self.retired.is_empty() {
            // The renderers are freed on the next frame.
            self.ui().window().request_redraw();
        }
    }

    /// Marks the visible tab as just seen.
    pub(super) fn mark_shown(&mut self) {
        self.shown_clock += 1;
        self.tabs[self.active].last_shown = self.shown_clock;
    }
}
