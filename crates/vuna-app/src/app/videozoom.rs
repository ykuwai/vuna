//! The mouse wheel zooms the picture of a video, and a drag moves it (D-216). The zoom is mpv's
//! (`video-zoom`, `video-pan-x`, `video-pan-y`): the window keeps what it asked for per tab, and
//! asks again for a new value when the wheel or the pointer moves.

use super::*;
use crate::{VideoView, windows};

/// The most a video is zoomed.
const MAX_ZOOM: f64 = 8.0;
/// One notch of the wheel (120 units) is this much more or less.
const STEP: f64 = 1.15;

/// What fraction of the room the picture takes in each direction when it fits (1 is all of it),
/// for a window of `w` by `h` and a video of `aspect`.
fn fitted(aspect: f64, w: f64, h: f64) -> (f64, f64) {
    let room = w / h;
    if aspect >= room {
        (1.0, room / aspect)
    } else {
        (aspect / room, 1.0)
    }
}

/// The zoom and the move after the wheel turned by `delta` (units of 120 to a notch) with the
/// pointer at (`x`, `y`) in a room of `w` by `h`, so that the point of the picture under the
/// pointer stays where it is.
pub(super) fn after_wheel(
    now: (f64, f64, f64),
    delta: f64,
    point: (f64, f64),
    room: (f64, f64),
    aspect: f64,
) -> (f64, f64, f64) {
    after_zoom(
        now,
        STEP.powf((delta / 120.0).clamp(-4.0, 4.0)),
        point,
        room,
        aspect,
    )
}

/// The zoom and the move after the picture was made `factor` times larger (a pinch) about the
/// point (`x`, `y`) of a room of `w` by `h`, which stays where it is.
pub(super) fn after_zoom(
    now: (f64, f64, f64),
    factor: f64,
    point: (f64, f64),
    room: (f64, f64),
    aspect: f64,
) -> (f64, f64, f64) {
    let (z0, px, py) = now;
    if !factor.is_finite() || factor <= 0.0 {
        return now;
    }
    let mut z1 = (z0 * factor).clamp(1.0, MAX_ZOOM);
    if z1 < 1.02 {
        z1 = 1.0;
    }
    if z1 == 1.0 {
        return (1.0, 0.0, 0.0);
    }
    let (kx, ky) = fitted(aspect, room.0, room.1);
    let (u, v) = (point.0 / room.0 - 0.5, point.1 / room.1 - 0.5);
    let k = 1.0 / z1 - 1.0 / z0;
    (z1, px + u / kx * k, py + v / ky * k)
}

/// The move after the pointer was dragged by (`dx`, `dy`) pixels while the picture is zoomed.
pub(super) fn after_drag(
    now: (f64, f64, f64),
    drag: (f64, f64),
    room: (f64, f64),
    aspect: f64,
) -> (f64, f64, f64) {
    let (z, px, py) = now;
    if z <= 1.0 {
        return now;
    }
    let (kx, ky) = fitted(aspect, room.0, room.1);
    (
        z,
        px + drag.0 / (room.0 * z * kx),
        py + drag.1 / (room.1 * z * ky),
    )
}

/// The zoom as the picture says it: "150%".
fn zoom_text(zoom: f64) -> String {
    format!("{:.0}%", zoom * 100.0)
}

impl App {
    /// Settings, Playback, "Zoom a video with the mouse wheel".
    pub fn video_zoom_enabled(&self) -> bool {
        !self.prefs.borrow().video_zoom_off
    }

    pub fn set_video_zoom_enabled(&mut self, on: bool) {
        if self.video_zoom_enabled() == on {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.video_zoom_off = !on);
        windows::each_ui(|ui| ui.set_video_zoom(on));
        if !on {
            for tab in &self.tabs {
                if tab.view_zoom.get().0 > 1.0 {
                    tab.view_zoom.set((1.0, 0.0, 0.0));
                    tab.apply_local(PlayerCommand::SetViewZoom {
                        zoom: 1.0,
                        pan_x: 0.0,
                        pan_y: 0.0,
                    });
                }
            }
            self.apply_view_zoom((1.0, 0.0, 0.0), false);
        }
    }

    /// In every sync: the window knows whether the picture in front is zoomed (a new video, another
    /// tab or a cast has put it back to whole without telling the drag).
    pub(super) fn sync_zoomed(&self) {
        let zoomed = self
            .front_video()
            .is_some_and(|t| t.view_zoom.get().0 > 1.0);
        let ui = self.ui();
        let video = ui.global::<VideoView>();
        if video.get_zoomed() != zoomed {
            video.set_zoomed(zoomed);
        }
    }

    /// The video in front, when the wheel and the drag may move its picture.
    fn zoomable(&self) -> Option<(f64, &Tab)> {
        if !self.video_zoom_enabled() || self.pip_active() {
            return None;
        }
        let tab = self.front_video()?;
        if tab.cast.is_on() || tab.photo.is_some() {
            return None;
        }
        let aspect = tab
            .state
            .media
            .as_ref()
            .and_then(|m| m.width.zip(m.height))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .map_or(16.0 / 9.0, |(w, h)| f64::from(w) / f64::from(h));
        Some((aspect, tab))
    }

    /// `said`: the user changed the zoom (the wheel, a pinch), which the picture says for a
    /// moment ("150%", and "100%" when it is back to fit).
    fn apply_view_zoom(&self, to: (f64, f64, f64), said: bool) {
        let Some(tab) = self.front_video() else {
            return;
        };
        let before = tab.view_zoom.get().0;
        tab.view_zoom.set(to);
        tab.apply_local(PlayerCommand::SetViewZoom {
            zoom: to.0,
            pan_x: to.1,
            pan_y: to.2,
        });
        let ui = self.ui();
        let video = ui.global::<VideoView>();
        video.set_zoomed(to.0 > 1.0);
        if said && (to.0 - before).abs() > 1e-6 {
            video.set_zoom_text(zoom_text(to.0).into());
            video.set_zoom_seq(video.get_zoom_seq().wrapping_add(1));
        }
    }

    /// A pinch over the video: `ratio` is how much larger since the last report, about the
    /// point (`x`, `y`) of a room of `w` by `h` pixels.
    pub fn video_pinch(&self, ratio: f32, x: f32, y: f32, w: f32, h: f32) {
        let Some((aspect, tab)) = self.zoomable() else {
            return;
        };
        crate::pinch::taken();
        if w < 1.0 || h < 1.0 {
            return;
        }
        let now = tab.view_zoom.get();
        let next = after_zoom(
            now,
            f64::from(ratio),
            (f64::from(x), f64::from(y)),
            (f64::from(w), f64::from(h)),
            aspect,
        );
        if next != now {
            self.apply_view_zoom(next, true);
        }
    }

    /// The wheel over the video: `delta` is the wheel's (positive away from the user), the pointer
    /// at (`x`, `y`) in a room of `w` by `h` pixels.
    pub fn video_wheel(&self, delta: f32, x: f32, y: f32, w: f32, h: f32) {
        let Some((aspect, tab)) = self.zoomable() else {
            return;
        };
        if w < 1.0 || h < 1.0 {
            return;
        }
        let now = tab.view_zoom.get();
        let next = after_wheel(
            now,
            f64::from(delta),
            (f64::from(x), f64::from(y)),
            (f64::from(w), f64::from(h)),
            aspect,
        );
        if next != now {
            self.apply_view_zoom(next, true);
        }
    }

    /// The pointer dragged by (`dx`, `dy`) pixels over a zoomed video.
    pub fn video_pan(&self, dx: f32, dy: f32, w: f32, h: f32) {
        let Some((aspect, tab)) = self.zoomable() else {
            return;
        };
        if w < 1.0 || h < 1.0 {
            return;
        }
        let now = tab.view_zoom.get();
        let next = after_drag(
            now,
            (f64::from(dx), f64::from(dy)),
            (f64::from(w), f64::from(h)),
            aspect,
        );
        if next != now {
            self.apply_view_zoom(next, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: (f64, f64) = (1600.0, 900.0);

    #[test]
    fn zooming_on_the_center_does_not_move_the_picture() {
        let (z, px, py) = after_wheel((1.0, 0.0, 0.0), 120.0, (800.0, 450.0), ROOM, 16.0 / 9.0);
        assert!(z > 1.0);
        assert!(px.abs() < 1e-9 && py.abs() < 1e-9);
    }

    #[test]
    fn the_point_under_the_pointer_stays_when_zooming() {
        // Where a point of the picture (a fraction of its width from its middle) lands in the
        // room: the middle is at 0.5 + pan * zoom, and the point is `t * zoom` from it.
        let at = |state: (f64, f64, f64), t: f64| 0.5 + state.1 * state.0 + t * state.0;
        let start = (1.0, 0.0, 0.0);
        let point = (1200.0, 300.0);
        // The point under the pointer at the start:
        let t = point.0 / ROOM.0 - 0.5;
        let once = after_wheel(start, 240.0, point, ROOM, 16.0 / 9.0);
        let twice = after_wheel(once, 120.0, point, ROOM, 16.0 / 9.0);
        assert!((at(once, t) - point.0 / ROOM.0).abs() < 1e-9);
        assert!((at(twice, t) - point.0 / ROOM.0).abs() < 1e-9);
    }

    #[test]
    fn the_zoom_is_held_between_the_whole_picture_and_a_limit_and_snaps_back() {
        let mut s = (1.0, 0.0, 0.0);
        for _ in 0..60 {
            s = after_wheel(s, 120.0, (100.0, 100.0), ROOM, 16.0 / 9.0);
        }
        assert_eq!(s.0, MAX_ZOOM);
        for _ in 0..80 {
            s = after_wheel(s, -120.0, (100.0, 100.0), ROOM, 16.0 / 9.0);
        }
        assert_eq!(s, (1.0, 0.0, 0.0));
    }

    #[test]
    fn a_drag_moves_a_zoomed_picture_and_nothing_else() {
        assert_eq!(
            after_drag((1.0, 0.0, 0.0), (50.0, 0.0), ROOM, 16.0 / 9.0),
            (1.0, 0.0, 0.0)
        );
        let moved = after_drag((2.0, 0.0, 0.0), (160.0, -90.0), ROOM, 16.0 / 9.0);
        assert!((moved.1 - 0.05).abs() < 1e-9 && (moved.2 + 0.05).abs() < 1e-9);
    }

    #[test]
    fn a_pinch_zooms_about_its_point_and_a_bad_ratio_changes_nothing() {
        let doubled = after_zoom((1.0, 0.0, 0.0), 2.0, (800.0, 450.0), ROOM, 16.0 / 9.0);
        assert_eq!(doubled, (2.0, 0.0, 0.0));
        let back = after_zoom(doubled, 0.5, (800.0, 450.0), ROOM, 16.0 / 9.0);
        assert_eq!(back, (1.0, 0.0, 0.0));
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                after_zoom(doubled, bad, (10.0, 10.0), ROOM, 16.0 / 9.0),
                doubled
            );
        }
    }

    #[test]
    fn the_zoom_is_said_in_percent() {
        assert_eq!(zoom_text(1.0), "100%");
        assert_eq!(zoom_text(1.5), "150%");
        assert_eq!(zoom_text(1.149_999), "115%");
    }
}
