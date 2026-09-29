//! Keeping memory in check with many tabs (D-024): only the few most recently shown tabs keep
//! their mpv open. The others sleep (see `tab::sleep`) and wake when shown again.

use super::App;
use crate::tab::{Remains, SleepCandidate, tabs_to_sleep};
use slint::ComponentHandle;
use std::time::Instant;

/// Tabs whose mpv stays open, the visible one included. A 1080p tab took about 200 MB and a
/// 4K one about 500 MB (Linux; other systems and GPUs differ), so four keeps a window near
/// 1-2 GB on any of them, while switching among the last few tabs stays instant.
pub const AWAKE_TABS: usize = 4;

impl App {
    /// The visible tab always has its player (it may have slept in the background).
    pub(super) fn wake_active(&mut self) {
        // Behind a browse tab nothing draws, so there is nothing to bring back yet.
        if self.showing_home {
            return;
        }
        let tab = &mut self.tabs[self.active];
        if !tab.asleep() {
            return;
        }
        let started = Instant::now();
        match tab.wake() {
            Ok(()) => tracing::info!(
                "tab {} woke up at {:.1}s{} ({:?})",
                tab.id,
                tab.state.position,
                if tab.state.eof { " (ended)" } else { "" },
                started.elapsed()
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

    /// Frees the renderers of tabs that fell asleep once their players have closed the file
    /// (must run while the window's GL context is current, in the rendering notifier) and
    /// closes those players on a worker thread.
    pub fn free_retired(&mut self) {
        if self.retired.is_empty() {
            return;
        }
        let (ready, waiting): (Vec<Remains>, Vec<Remains>) =
            self.retired.drain(..).partition(Remains::ready);
        self.retired = waiting;
        if !self.retired.is_empty() {
            // Look again shortly (a paused window may not draw by itself).
            let ui = self.ui.clone();
            slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
                if let Some(ui) = ui.upgrade() {
                    ui.window().request_redraw();
                }
            });
        }
        if ready.is_empty() {
            return;
        }
        let started = Instant::now();
        let players: Vec<_> = ready.into_iter().map(Remains::release).collect();
        let renderers = started.elapsed();
        let closing = std::thread::Builder::new()
            .name("close-players".into())
            .spawn(move || {
                let started = Instant::now();
                drop(players);
                let closed = started.elapsed();
                return_freed_memory();
                tracing::debug!(
                    "players closed in {closed:?}, memory returned in {:?}",
                    started.elapsed() - closed
                );
            });
        if let Err(e) = closing {
            tracing::warn!("closing players on the UI thread: {e}");
        }
        tracing::debug!("renderers freed in {renderers:?}");
    }

    /// Marks the visible tab as just seen.
    pub(super) fn mark_shown(&mut self) {
        self.shown_clock += 1;
        self.tabs[self.active].last_shown = self.shown_clock;
    }
}

/// Caps glibc's malloc arenas at 4 (unless `MALLOC_ARENA_MAX` says otherwise); call first thing
/// in `main`. By default every thread that allocates may get an arena of its own, up to 8 per
/// core, and mpv starts dozens of threads per player: memory freed when players close stayed
/// scattered over those arenas. Waking and putting tabs to sleep over and over (with seek-bar
/// thumbnails) grew to 3.7 GB that way; with 4 arenas it stayed at 2.2 GB (with all tabs
/// awake, as before this: 2.9 GB).
pub fn limit_malloc_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none() {
        unsafe extern "C" {
            fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        const M_ARENA_MAX: std::ffi::c_int = -8;
        // SAFETY: plain glibc call, made before any other thread exists.
        unsafe {
            mallopt(M_ARENA_MAX, 4);
        }
    }
}

/// Hands memory freed by a closed player back to the system. mpv decodes on many threads, and
/// glibc keeps what they freed in per-thread arenas: without this, putting tabs to sleep and
/// waking them again grew the process by ~30 MB each time (a 6-tab round of Ctrl+Tab went
/// from 1.5 to 2.4 GB) instead of saving memory.
fn return_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: glibc's malloc_trim only releases free memory; any thread may call it.
        unsafe {
            malloc_trim(0);
        }
    }
}
