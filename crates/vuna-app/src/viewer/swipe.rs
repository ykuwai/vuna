//! The pointer's way of changing photos: a swipe at fit zoom, and a click on the left or right
//! edge of the picture. The pointer itself is followed in the window (`ui/photoview.slint`, which
//! moves the picture with the finger and slides it on); what is decided here is pure, so the
//! rules are tested without a window: where a swipe ends up when it is let go, and whether a
//! click on an edge goes on or is the second half of a double click.

use std::time::{Duration, Instant};

/// A swipe that carries the picture this far across the viewer (a quarter of its width) goes on
/// to the next photo when it is let go.
pub const COMMIT_FRACTION: f32 = 0.25;

/// A flick faster than this (logical pixels per second) goes on whatever the distance.
pub const FLICK_SPEED: f32 = 600.0;

/// A flick must also have carried the picture this far (a twitch of the finger is not a swipe).
pub const FLICK_MIN_DISTANCE: f32 = 16.0;

/// A second click on the same edge within this long is the second half of a double click.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// Where a swipe goes when it is let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swipe {
    /// The picture slides back to where it was.
    Back,
    /// On to the next photo (the swipe went to the left).
    Next,
    /// Back to the previous photo (the swipe went to the right).
    Prev,
}

impl Swipe {
    /// The number the window is told: 1 next, -1 previous, 0 stays.
    pub fn code(self) -> i32 {
        match self {
            Swipe::Back => 0,
            Swipe::Next => 1,
            Swipe::Prev => -1,
        }
    }
}

/// What a swipe does when it is let go. `dx` is how far the picture was carried (negative to the
/// left, which brings the next photo in), `velocity` how fast it was moving at the end (logical
/// pixels per second, the same sign), `width` the viewer's width. Past a quarter of the width, or
/// at flick speed in the direction it was carried, it goes on; a flick back against the way it was
/// carried cancels it; and a photo that is not there (the first and the last) cannot be reached.
pub fn decide(dx: f32, velocity: f32, width: f32, can_prev: bool, can_next: bool) -> Swipe {
    if width.is_nan() || width <= 0.0 || !dx.is_finite() || dx == 0.0 {
        return Swipe::Back;
    }
    let velocity = if velocity.is_finite() { velocity } else { 0.0 };
    let carried = dx.abs();
    let flick = velocity.abs() >= FLICK_SPEED;
    // Let go while moving back the way it came: the finger changed its mind.
    if flick && velocity.signum() != dx.signum() {
        return Swipe::Back;
    }
    let goes_on = carried >= width * COMMIT_FRACTION || (flick && carried >= FLICK_MIN_DISTANCE);
    match (goes_on, dx < 0.0) {
        (false, _) => Swipe::Back,
        (true, true) if can_next => Swipe::Next,
        (true, false) if can_prev => Swipe::Prev,
        _ => Swipe::Back,
    }
}

/// The clicks on the edges of the viewer. A click on the right edge goes to the next photo and
/// one on the left edge to the previous one at once (no wait, so a run of clicks pages through
/// quickly); the second click of a double click on the picture itself, on the same edge, does not
/// go on a second time, and the double click zooms the picture the first click left, so the move
/// that click made is taken back (see [`EdgeClicks::take_back`]). A double click on the black
/// beside the picture does not zoom, so both its clicks go on.
#[derive(Debug, Default)]
pub struct EdgeClicks {
    last: Option<(i32, Instant)>,
    /// The edge a click on the picture went across just now, and when.
    moved: Option<(i32, Instant)>,
}

impl EdgeClicks {
    /// A click on edge `edge` (-1 the left one, 1 the right one) at `now`, `on_picture` when it
    /// landed on the picture itself. Returns whether it moves to the other photo.
    pub fn click(&mut self, edge: i32, on_picture: bool, now: Instant) -> bool {
        if edge == 0 {
            self.last = None;
            return false;
        }
        if !on_picture {
            self.last = None;
            return true;
        }
        let second = self
            .last
            .is_some_and(|(e, t)| e == edge && now.saturating_duration_since(t) <= DOUBLE_CLICK);
        // The pair is used up: a third click starts a new one.
        self.last = (!second).then_some((edge, now));
        !second
    }

    /// The click that [`Self::click`] let go on really moved to the other photo.
    pub fn moved(&mut self, edge: i32, now: Instant) {
        self.moved = Some((edge, now));
    }

    /// A double click on the picture is zooming at `now`: the edge the first click moved across
    /// when it did so just before, which the picture goes back across so that the zoom lands on
    /// the photo that was clicked.
    pub fn take_back(&mut self, now: Instant) -> Option<i32> {
        let (edge, at) = self.moved.take()?;
        (now.saturating_duration_since(at) <= DOUBLE_CLICK).then_some(edge)
    }

    pub fn reset(&mut self) {
        self.last = None;
        self.moved = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1000.0;

    #[test]
    fn a_short_slow_swipe_snaps_back() {
        assert_eq!(decide(-100.0, -50.0, W, true, true), Swipe::Back);
        assert_eq!(decide(100.0, 50.0, W, true, true), Swipe::Back);
        assert_eq!(decide(0.0, 0.0, W, true, true), Swipe::Back);
    }

    #[test]
    fn a_quarter_of_the_width_goes_on() {
        // To the left brings the next photo, to the right the previous one.
        assert_eq!(decide(-250.0, 0.0, W, true, true), Swipe::Next);
        assert_eq!(decide(250.0, 0.0, W, true, true), Swipe::Prev);
        assert_eq!(decide(-249.0, 0.0, W, true, true), Swipe::Back);
        assert_eq!(decide(-600.0, -10.0, W, true, true), Swipe::Next);
    }

    #[test]
    fn a_flick_goes_on_over_a_short_way() {
        assert_eq!(decide(-60.0, -900.0, W, true, true), Swipe::Next);
        assert_eq!(decide(60.0, 900.0, W, true, true), Swipe::Prev);
        // Just under the speed it is a slow swipe again.
        assert_eq!(
            decide(-60.0, -FLICK_SPEED + 1.0, W, true, true),
            Swipe::Back
        );
        // A twitch is no flick, however fast.
        assert_eq!(decide(-5.0, -3000.0, W, true, true), Swipe::Back);
    }

    #[test]
    fn a_flick_back_against_the_swipe_cancels_it() {
        assert_eq!(decide(-400.0, 900.0, W, true, true), Swipe::Back);
        assert_eq!(decide(400.0, -900.0, W, true, true), Swipe::Back);
        // A slower move back does not.
        assert_eq!(decide(-400.0, 100.0, W, true, true), Swipe::Next);
    }

    #[test]
    fn the_ends_of_the_folder_hold_the_picture() {
        // The first photo has no previous one, the last no next one.
        assert_eq!(decide(400.0, 0.0, W, false, true), Swipe::Back);
        assert_eq!(decide(-400.0, -900.0, W, true, false), Swipe::Back);
        assert_eq!(decide(-400.0, 0.0, W, false, true), Swipe::Next);
        assert_eq!(decide(400.0, 900.0, W, true, false), Swipe::Prev);
    }

    #[test]
    fn nonsense_does_not_move_anything() {
        assert_eq!(decide(-400.0, 0.0, 0.0, true, true), Swipe::Back);
        assert_eq!(decide(f32::NAN, 0.0, W, true, true), Swipe::Back);
        assert_eq!(decide(-400.0, f32::NAN, W, true, true), Swipe::Next);
        assert_eq!(Swipe::Next.code(), 1);
        assert_eq!(Swipe::Prev.code(), -1);
        assert_eq!(Swipe::Back.code(), 0);
    }

    #[test]
    fn an_edge_click_goes_on_at_once() {
        let t0 = Instant::now();
        let mut c = EdgeClicks::default();
        assert!(c.click(1, true, t0));
        // A click far enough after the first one is a new click.
        assert!(c.click(1, true, t0 + DOUBLE_CLICK + Duration::from_millis(1)));
        assert!(c.click(-1, true, t0 + Duration::from_secs(5)));
    }

    #[test]
    fn the_second_click_of_a_double_click_does_not_go_on_again() {
        let t0 = Instant::now();
        let mut c = EdgeClicks::default();
        assert!(c.click(1, true, t0));
        assert!(!c.click(1, true, t0 + Duration::from_millis(200)));
        // The pair is used up: the click after it counts again.
        assert!(c.click(1, true, t0 + Duration::from_millis(350)));
    }

    #[test]
    fn a_click_on_the_other_edge_or_in_the_middle_is_not_a_second_click() {
        let t0 = Instant::now();
        let mut c = EdgeClicks::default();
        assert!(c.click(1, true, t0));
        assert!(c.click(-1, true, t0 + Duration::from_millis(100)));
        assert!(!c.click(0, true, t0 + Duration::from_millis(150)));
        assert!(c.click(-1, true, t0 + Duration::from_millis(200)));
        c.reset();
        assert!(c.click(-1, true, t0 + Duration::from_millis(250)));
    }

    #[test]
    fn the_move_of_the_first_click_of_a_double_click_is_taken_back_once() {
        let t0 = Instant::now();
        let mut c = EdgeClicks::default();
        assert!(c.click(1, true, t0));
        c.moved(1, t0);
        assert!(!c.click(1, true, t0 + Duration::from_millis(200)));
        assert_eq!(c.take_back(t0 + Duration::from_millis(210)), Some(1));
        // Taken back already: a further double click has nothing to undo.
        assert_eq!(c.take_back(t0 + Duration::from_millis(220)), None);
    }

    #[test]
    fn a_move_long_ago_or_none_is_not_taken_back() {
        let t0 = Instant::now();
        let mut c = EdgeClicks::default();
        assert_eq!(c.take_back(t0), None);
        c.moved(-1, t0);
        assert_eq!(
            c.take_back(t0 + DOUBLE_CLICK + Duration::from_millis(1)),
            None
        );
        c.moved(-1, t0);
        c.reset();
        assert_eq!(c.take_back(t0), None);
    }

    #[test]
    fn a_double_click_beside_the_picture_goes_on_twice() {
        let t0 = Instant::now();
        let mut c = EdgeClicks::default();
        assert!(c.click(1, false, t0));
        assert!(c.click(1, false, t0 + Duration::from_millis(150)));
        assert!(c.click(1, false, t0 + Duration::from_millis(300)));
        // A click on the picture after one beside it starts a pair of its own.
        assert!(c.click(1, true, t0 + Duration::from_millis(400)));
        assert!(!c.click(1, true, t0 + Duration::from_millis(500)));
    }
}
