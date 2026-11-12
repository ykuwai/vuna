//! Where a dragged end or bar stops: the playhead, the cuts, the ends of the video, the ends of
//! the range and of the bars and clips on the strip, when it comes within a few pixels of one.
//! The window asks for it while the pointer moves (`SnapState`), so the places are kept here in
//! a list the editor renews with each push, away from the app's borrow.

use super::Editor;
use crate::{AppWindow, SnapState};
use slint::ComponentHandle;
use std::cell::RefCell;
use vuna_videoedit::lane::OnLane;

/// How near, in pixels, an end comes to a place before it stops on it.
pub(super) const PIXELS: f64 = 8.0;

/// The kind of a bar whose own ends are no place for it.
pub(super) const MASK: i32 = 0;
pub(super) const OVERLAY: i32 = 1;
pub(super) const CLIP: i32 = 2;

#[derive(Clone, Copy)]
struct Place {
    t: f64,
    kind: i32,
    id: i64,
}

thread_local! {
    static PLACES: RefCell<Vec<Place>> = const { RefCell::new(Vec::new()) };
}

/// Renews the places from the editor's state; `playhead` is where the player is.
pub(super) fn refresh(e: &Editor, playhead: f64) {
    let mut out = vec![
        Place {
            t: playhead,
            kind: -1,
            id: -1,
        },
        Place {
            t: 0.0,
            kind: -1,
            id: -1,
        },
        Place {
            t: e.edl.duration(),
            kind: -1,
            id: -1,
        },
    ];
    out.extend(e.edl.cut_points().into_iter().map(|t| Place {
        t,
        kind: -1,
        id: -1,
    }));
    if let Some((a, b)) = e.parts.range {
        out.extend([a, b].map(|t| Place {
            t,
            kind: -1,
            id: -1,
        }));
    }
    let mut bars = |kind: i32, spans: Vec<(u64, f64, f64)>| {
        for (id, a, b) in spans {
            out.extend([a, b].map(|t| Place {
                t,
                kind,
                id: id as i64,
            }));
        }
    };
    bars(
        MASK,
        e.edl
            .masks()
            .iter()
            .map(|m| (m.id(), m.span().0, m.span().1))
            .collect(),
    );
    bars(
        OVERLAY,
        e.edl
            .overlays()
            .iter()
            .map(|o| (o.id(), o.span().0, o.span().1))
            .collect(),
    );
    bars(
        CLIP,
        e.edl
            .audio()
            .clips
            .iter()
            .map(|c| (c.id, c.at, c.end()))
            .collect(),
    );
    PLACES.with(|p| *p.borrow_mut() = out);
}

/// The place nearest `t` that lies within [`PIXELS`] (`secs_per_px` seconds to a pixel), apart
/// from the ends of the bar `(kind, id)`.
pub(super) fn near(t: f64, secs_per_px: f64, kind: i32, id: i64) -> Option<f64> {
    let reach = secs_per_px * PIXELS;
    PLACES.with(|p| {
        p.borrow()
            .iter()
            .filter(|pl| !(pl.kind == kind && pl.id == id && kind >= 0))
            .map(|pl| pl.t)
            .filter(|x| (x - t).abs() <= reach)
            .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
    })
}

/// How far to move a bar `[start, end)` more so that the nearer of its ends stops on a place
/// (0 when neither is near one).
pub(super) fn move_by(start: f64, end: f64, secs_per_px: f64, kind: i32, id: i64) -> f64 {
    let a = near(start, secs_per_px, kind, id).map(|p| p - start);
    let b = near(end, secs_per_px, kind, id).map(|p| p - end);
    match (a, b) {
        (Some(a), Some(b)) => {
            if a.abs() <= b.abs() {
                a
            } else {
                b
            }
        }
        (Some(d), None) | (None, Some(d)) => d,
        (None, None) => 0.0,
    }
}

/// Connects the window's questions.
pub(super) fn wire(ui: &AppWindow) {
    let st = ui.global::<SnapState>();
    // Alt held: nothing stops on anything.
    let weak = ui.as_weak();
    let off = move || {
        weak.upgrade()
            .is_some_and(|ui| ui.global::<SnapState>().get_off())
    };
    let is_off = off.clone();
    st.on_near(move |t, spp, kind, id| {
        let t = f64::from(t);
        if is_off() {
            return t as f32;
        }
        near(t, f64::from(spp), kind, i64::from(id)).unwrap_or(t) as f32
    });
    st.on_move_by(move |s, e, spp, kind, id| {
        if off() {
            return 0.0;
        }
        move_by(
            f64::from(s),
            f64::from(e),
            f64::from(spp),
            kind,
            i64::from(id),
        ) as f32
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(places: &[(f64, i32, i64)]) {
        PLACES.with(|p| {
            *p.borrow_mut() = places
                .iter()
                .map(|&(t, kind, id)| Place { t, kind, id })
                .collect();
        });
    }

    #[test]
    fn an_end_stops_on_the_nearest_place_within_reach() {
        set(&[(10.0, -1, -1), (10.05, -1, -1), (20.0, -1, -1)]);
        // 8 px at 0.01 s a pixel is 0.08 s.
        assert_eq!(near(10.04, 0.01, -1, -1), Some(10.05));
        assert_eq!(near(10.2, 0.01, -1, -1), None);
        assert_eq!(near(19.95, 0.01, -1, -1), Some(20.0));
    }

    #[test]
    fn a_bar_does_not_stop_on_its_own_ends() {
        set(&[(10.0, OVERLAY, 3), (12.0, OVERLAY, 3), (14.0, -1, -1)]);
        assert_eq!(near(10.02, 0.01, OVERLAY, 3), None);
        assert_eq!(near(10.02, 0.01, OVERLAY, 4), Some(10.0));
        // The other end, 2 s long: the end near 14 pulls the whole bar.
        let d = move_by(11.97, 13.97, 0.01, OVERLAY, 3);
        assert!((d - 0.03).abs() < 1e-9, "{d}");
        assert_eq!(move_by(30.0, 32.0, 0.01, OVERLAY, 3), 0.0);
    }
}
