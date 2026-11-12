//! The fade that shows a Shuffle on a page of cards (History, a playlist, the results, the
//! favorites pages, the mix lists). The folder page lays its tiles out in Rust and fades them with
//! `photo::glide`; these pages are plain grids of the window's own, so the old cards are kept as
//! copies and drawn over the new ones (`ui/shuffle.slint`), thinned out one by one from the top
//! left, and each new card comes in where its old one stood once that one is gone, so the two
//! names are never seen over each other. The steps are the folder page's (`glide::FADE_OUT`,
//! `FADE_IN`, `FADE_STEP`), and the clock is kept here, frame by frame, with a frame that comes
//! late counted as no more than `glide::STALL`, so a stall of the window cannot swallow the rest
//! of the fade (D-168).
//! Nothing runs while no fade does.

use crate::app::App;
use crate::photo::glide::{self, FADE_IN, FADE_OUT, FADE_STEP, STALL};
use crate::{AppWindow, PlaylistTile, RecentItem, ShuffleFade};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How often the fade is moved on.
const FRAME: Duration = Duration::from_millis(16);
/// How long after the press the new order may still arrive (the page is read on a worker) and
/// be shown as a fade.
const CUE_LIFE: Duration = Duration::from_secs(3);
/// The longest a card waits for its turn: the cards after the first few go together. A card's new
/// one comes in where the old one stood, so each takes its turn once for both.
pub const SPREAD: Duration = Duration::from_millis(160);
/// The whole fade: the last card starts after [`SPREAD`], goes out and comes in.
pub const TOTAL: Duration = SPREAD.saturating_add(FADE_OUT).saturating_add(FADE_IN);

/// Time counted frame by frame, a frame taking no more than [`STALL`].
pub struct Clock {
    last: Instant,
    elapsed: Duration,
}

impl Clock {
    pub fn new(now: Instant) -> Self {
        Clock {
            last: now,
            elapsed: Duration::ZERO,
        }
    }

    /// Moves on to `now` and returns how far the fade has run.
    pub fn step(&mut self, now: Instant) -> Duration {
        self.elapsed += now.saturating_duration_since(self.last).min(STALL);
        self.last = now;
        self.elapsed
    }

    pub fn done(&self) -> bool {
        self.elapsed >= TOTAL
    }
}

/// The timer that runs the fade, held by the view.
#[derive(Default)]
pub struct Fade {
    timer: Rc<slint::Timer>,
}

impl Fade {
    fn run(&self, ui: &AppWindow) {
        let weak = ui.as_weak();
        let timer = Rc::downgrade(&self.timer);
        let mut clock = Clock::new(Instant::now());
        self.timer
            .start(slint::TimerMode::Repeated, FRAME, move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let fade = ui.global::<ShuffleFade>();
                let now = Instant::now();
                let elapsed = clock.step(now);
                tracing::debug!(
                    target: "shuffle",
                    ms = elapsed.as_millis() as u64,
                    "list fade frame"
                );
                fade.set_ms(elapsed.as_millis() as i32);
                if clock.done() {
                    clear(&ui);
                    if let Some(timer) = timer.upgrade() {
                        timer.stop();
                    }
                }
            });
    }

    /// The fade is off at once (another page came up).
    pub fn stop(&self, ui: &AppWindow) {
        if self.timer.running() {
            self.timer.stop();
            clear(ui);
        }
    }
}

fn clear(ui: &AppWindow) {
    tracing::debug!(target: "shuffle", "list fade ends");
    let fade = ui.global::<ShuffleFade>();
    fade.set_cards(ModelRc::default());
    fade.set_tiles(ModelRc::default());
    fade.set_ms(0);
}

/// Gives the window the timing of the folder page's fade.
pub fn set_timing(ui: &AppWindow) {
    let fade = ui.global::<ShuffleFade>();
    fade.set_fade_out(FADE_OUT.as_millis() as i32);
    fade.set_fade_in(FADE_IN.as_millis() as i32);
    fade.set_step(FADE_STEP.as_millis() as i32);
    fade.set_spread(SPREAD.as_millis() as i32);
}

/// What the page is about to show, for [`begin`]: its cards, or the tiles of the mix lists.
pub enum Shown<'a> {
    Cards(&'a [RecentItem]),
    Mixes(&'a [PlaylistTile]),
}

/// Called with the page's new list before the window's model is replaced by it. If the user asked
/// for a Shuffle and this is the same cards in another order, the old ones are handed to the
/// window to fade out over the new ones.
pub fn begin(app: &App, ui: &AppWindow, shown: Shown<'_>) {
    let Some(asked) = app.view.list_cue.get() else {
        return;
    };
    if asked.elapsed() > CUE_LIFE || !app.list_shuffled() {
        app.view.list_cue.set(None);
        return;
    }
    let (old_cards, old_tiles, same_page) = match shown {
        Shown::Cards(new) => {
            let old: Vec<RecentItem> = ui.get_page_videos().iter().collect();
            let change = glide::diff(&paths(&old), &paths(new));
            (old, Vec::new(), settled(&change))
        }
        Shown::Mixes(new) => {
            let old: Vec<PlaylistTile> = ui.get_home_mixes().iter().collect();
            let change = glide::diff(&names(&old), &names(new));
            (Vec::new(), old, settled(&change))
        }
    };
    let Some(reorders) = same_page else {
        return;
    };
    app.view.list_cue.set(None);
    if !reorders {
        return;
    }
    tracing::debug!(
        target: "shuffle",
        cards = old_cards.len().max(old_tiles.len()),
        "list fade begins"
    );
    let fade = ui.global::<ShuffleFade>();
    fade.set_cards(ModelRc::new(VecModel::from(old_cards)));
    fade.set_tiles(ModelRc::new(VecModel::from(old_tiles)));
    fade.set_ms(0);
    app.view.list_fade.run(ui);
}

/// `None` while the new list is not the same cards in another order (it is still the old one,
/// or another one): the press is still waiting. Otherwise whether the order really changed.
fn settled(change: &glide::Diff) -> Option<bool> {
    if !change.born.is_empty() || !change.gone.is_empty() || change.in_order {
        return None;
    }
    Some(glide::reorders(change))
}

fn paths(cards: &[RecentItem]) -> Vec<String> {
    cards.iter().map(|c| c.path.to_string()).collect()
}

fn names(tiles: &[PlaylistTile]) -> Vec<String> {
    tiles.iter().map(|t| t.name.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_frame_counts_for_no_more_than_the_stall_and_the_fade_ends_after_the_total() {
        let start = Instant::now();
        let mut clock = Clock::new(start);
        // The window stood still for a second: one stall's worth of the fade has run.
        assert_eq!(clock.step(start + Duration::from_secs(1)), STALL);
        assert!(!clock.done());
        let mut now = start + Duration::from_secs(1);
        let mut frames = 0;
        while !clock.done() {
            now += Duration::from_millis(16);
            clock.step(now);
            frames += 1;
        }
        // A fade of about half a second at 16 ms a frame, less the stall, takes many frames.
        assert!(TOTAL <= Duration::from_millis(500));
        assert!(frames > 15, "{frames}");
        assert!(clock.step(now) >= TOTAL);
    }

    #[test]
    fn only_the_same_cards_in_another_order_are_a_shuffle() {
        let old = ["a", "b", "c", "d", "e"];
        let moved = glide::diff(&old, &["c", "e", "a", "d", "b"]);
        assert_eq!(settled(&moved), Some(true));
        // The list as it was: the new order has not come yet.
        assert_eq!(settled(&glide::diff(&old, &old)), None);
        // Another list (a new page, a card gone): not a shuffle either.
        assert_eq!(settled(&glide::diff(&old, &["a", "b", "c"])), None);
    }
}
