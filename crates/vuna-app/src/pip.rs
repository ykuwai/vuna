//! Picture in picture: where the small window goes and how big it is. Pure arithmetic with no
//! window in it, so every rule is covered by unit tests. `app/pip.rs` reads the screens and the
//! window, asks here, and applies the answer.
//!
//! Where the platform has no way to keep a window above the others (Wayland), the window is
//! only a small one: the request is made all the same and nothing here depends on it.
//!
//! Screen rectangles and window positions are physical pixels in the desktop's coordinates;
//! sizes the user thinks in (480 wide) are logical and scale with the screen they land on.

use serde::{Deserialize, Serialize};

/// The narrowest the window can be made, in logical pixels.
pub const MIN_WIDTH: f32 = 240.0;
/// The shortest the window can be made, in logical pixels.
pub const MIN_HEIGHT: f32 = 135.0;
/// The width of the window the first time, in logical pixels.
pub const FIRST_WIDTH: f32 = 480.0;
/// A tall video gets at most this height the first time, in logical pixels.
pub const FIRST_TALL_HEIGHT: f32 = 480.0;
/// How far the window keeps from the corner of the screen the first time, in logical pixels. The
/// system's task bar or dock is not known, so it is left room.
pub const MARGIN: f32 = 56.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.w)
    }

    fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.h)
    }

    fn contains(self, x: i64, y: i64) -> bool {
        x >= i64::from(self.x) && x < self.right() && y >= i64::from(self.y) && y < self.bottom()
    }
}

/// One monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub rect: Rect,
    pub scale: f64,
    /// What the system calls it, when it says.
    pub name: Option<String>,
}

impl Screen {
    /// What the saved place names it by: its name, or where it is when the system gives none.
    pub fn key(&self) -> String {
        self.name.clone().unwrap_or_else(|| {
            format!(
                "{}x{}+{}+{}",
                self.rect.w, self.rect.h, self.rect.x, self.rect.y
            )
        })
    }
}

/// Where the window was left, kept in the settings: its size in logical pixels, the screen it
/// was on and its place on that screen (physical pixels from the screen's top left).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Saved {
    pub width: f32,
    pub height: f32,
    pub screen: String,
    pub x: i32,
    pub y: i32,
}

/// The aspect ratio (width over height) of a video, 16:9 while it is not known.
pub fn aspect_of(width: Option<u32>, height: Option<u32>) -> f64 {
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => f64::from(w) / f64::from(h),
        _ => 16.0 / 9.0,
    }
}

/// The size of the window the first time, in logical pixels: 480 wide with the video's shape. A
/// tall video is held to 480 high instead, so it does not stand taller than a screen's half.
pub fn first_size(aspect: f64) -> (f32, f32) {
    let aspect = aspect.clamp(0.2, 5.0) as f32;
    let (mut w, mut h) = (FIRST_WIDTH, FIRST_WIDTH / aspect);
    if h > FIRST_TALL_HEIGHT {
        h = FIRST_TALL_HEIGHT;
        w = h * aspect;
    }
    (w.max(MIN_WIDTH), h.max(MIN_HEIGHT))
}

/// Which screen the window is on: the one holding the middle of it, else the first. `None` when
/// there are no screens to ask.
pub fn screen_of(window: Rect, screens: &[Screen]) -> Option<usize> {
    let cx = i64::from(window.x) + i64::from(window.w) / 2;
    let cy = i64::from(window.y) + i64::from(window.h) / 2;
    screens
        .iter()
        .position(|s| s.rect.contains(cx, cy))
        .or(if screens.is_empty() { None } else { Some(0) })
}

/// Pulls `window` inside `screen`: no larger than it, and not hanging over any edge.
pub fn fit(window: Rect, screen: Rect) -> Rect {
    let w = window.w.min(screen.w);
    let h = window.h.min(screen.h);
    let x = i64::from(window.x).clamp(i64::from(screen.x), screen.right() - i64::from(w));
    let y = i64::from(window.y).clamp(i64::from(screen.y), screen.bottom() - i64::from(h));
    Rect {
        x: x as i32,
        y: y as i32,
        w,
        h,
    }
}

fn physical(logical: f32, scale: f64) -> u32 {
    (f64::from(logical) * scale).round().max(1.0) as u32
}

/// The window's size in physical pixels for a logical size on a screen, never under the
/// smallest.
fn physical_size(width: f32, height: f32, scale: f64) -> (u32, u32) {
    (
        physical(width.max(MIN_WIDTH), scale),
        physical(height.max(MIN_HEIGHT), scale),
    )
}

/// Where the window goes and how big it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub size: (u32, u32),
    /// `None` where the position is not known (no screens to read, as on Wayland).
    pub position: Option<(i32, i32)>,
}

/// The place for the window when it turns into the small one. `saved` is where it was left last
/// time, `aspect` the video's shape, and `current` the screen the window is on now. `zoom` is what
/// the user's display size setting adds to the screen's own scale. A place saved on a screen that
/// is gone is not used for the position (the corner of the current screen is); the size is still
/// kept.
pub fn plan(
    saved: Option<&Saved>,
    aspect: f64,
    screens: &[Screen],
    current: Option<usize>,
    zoom: f64,
) -> Placement {
    let (first_w, first_h) = first_size(aspect);
    let (logical_w, logical_h) = match saved {
        Some(s) if s.width > 0.0 && s.height > 0.0 => (s.width, s.height),
        _ => (first_w, first_h),
    };
    let current = current.filter(|i| *i < screens.len());
    let home = saved
        .and_then(|s| screens.iter().position(|sc| sc.key() == s.screen))
        .filter(|_| saved.is_some_and(|s| s.width > 0.0 && s.height > 0.0));
    let target = home.or(current).and_then(|i| screens.get(i));
    let Some(screen) = target else {
        // No screen to place it on: only the size.
        return Placement {
            size: physical_size(logical_w, logical_h, zoom),
            position: None,
        };
    };
    let scale = screen.scale * zoom;
    let (w, h) = physical_size(logical_w, logical_h, scale);
    let size_only = Rect { x: 0, y: 0, w, h };
    let (x, y) = match (home, saved) {
        (Some(_), Some(s)) => (screen.rect.x + s.x, screen.rect.y + s.y),
        _ => {
            let margin = physical(MARGIN, scale) as i64;
            (
                (screen.rect.right() - i64::from(w) - margin) as i32,
                (screen.rect.bottom() - i64::from(h) - margin) as i32,
            )
        }
    };
    let placed = fit(Rect { x, y, ..size_only }, screen.rect);
    Placement {
        size: (placed.w, placed.h),
        position: Some((placed.x, placed.y)),
    }
}

/// What to keep when the window leaves the small form: its size in logical pixels at `scale`
/// and where it stood on the screen it was on. `None` when it is not on any screen.
pub fn remember(window: Rect, scale: f64, screens: &[Screen]) -> Option<Saved> {
    let screen = &screens[screen_of(window, screens)?];
    // A window that never really turned small (the window manager kept it large) is not a
    // place to come back to.
    if u64::from(window.w) * 2 > u64::from(screen.rect.w)
        || u64::from(window.h) * 2 > u64::from(screen.rect.h)
    {
        return None;
    }
    let scale = if scale > 0.0 { scale } else { 1.0 };
    Some(Saved {
        width: (f64::from(window.w) / scale) as f32,
        height: (f64::from(window.h) / scale) as f32,
        screen: screen.key(),
        x: window.x - screen.rect.x,
        y: window.y - screen.rect.y,
    })
}

/// What the window does besides turning small, decided from what it was: a window that is
/// full screen or maximized is first brought back to a normal one, and only then made small, so
/// the size and the place it returns to are the normal ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Before {
    /// Already a normal window: turn small now.
    Now,
    /// Leave full screen or the maximized state first, then turn small.
    Settle,
}

pub fn before(fullscreen: bool, maximized: bool) -> Before {
    if fullscreen || maximized {
        Before::Settle
    } else {
        Before::Now
    }
}

/// Whether an action may run while the window is the small one. Only the video's own keys, the
/// ones that get out of it (full screen, the key that toggles it, closing the window) and a
/// copy of the picture. Pages, tabs, search, the sidebar, settings and the editor are not
/// there to act on.
pub fn allows(action: crate::keymap::Action) -> bool {
    use crate::keymap::{Action as A, Scope};
    match action {
        A::PipToggle | A::Fullscreen | A::CloseWindow | A::CopyFrame => true,
        // The editor has no room in a window this small.
        A::EditToggle => false,
        a => a.scope() == Scope::Video,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_window_that_stayed_large_is_not_remembered() {
        let screen = Screen {
            rect: Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            scale: 1.0,
            name: None,
        };
        let large = Rect {
            x: 71,
            y: 30,
            w: 1849,
            h: 1040,
        };
        assert!(remember(large, 1.0, std::slice::from_ref(&screen)).is_none());
        let small = Rect {
            x: 1384,
            y: 754,
            w: 480,
            h: 270,
        };
        assert!(remember(small, 1.0, std::slice::from_ref(&screen)).is_some());
    }

    use super::*;
    use crate::keymap::Action;

    fn screen(x: i32, y: i32, w: u32, h: u32, scale: f64, name: Option<&str>) -> Screen {
        Screen {
            rect: Rect { x, y, w, h },
            scale,
            name: name.map(str::to_string),
        }
    }

    fn hd() -> Screen {
        screen(0, 0, 1920, 1080, 1.0, Some("A"))
    }

    #[test]
    fn the_first_size_is_480_wide_with_the_videos_shape() {
        assert_eq!(first_size(16.0 / 9.0), (480.0, 270.0));
        assert_eq!(first_size(4.0 / 3.0), (480.0, 360.0));
        // A square video would be 480 high: the limit for tall ones is that high.
        assert_eq!(first_size(1.0), (480.0, 480.0));
    }

    #[test]
    fn a_tall_video_is_held_to_480_high() {
        let (w, h) = first_size(9.0 / 16.0);
        assert_eq!(h, 480.0);
        assert!((w - 270.0).abs() < 0.01);
        // Very tall: the smallest width wins, and the height follows it.
        let (w, h) = first_size(0.25);
        assert_eq!(w, MIN_WIDTH);
        assert!(h >= 480.0 - 0.01);
    }

    #[test]
    fn a_very_wide_video_is_not_shorter_than_the_minimum() {
        let (w, h) = first_size(5.0);
        assert_eq!(w, 480.0);
        assert_eq!(h, MIN_HEIGHT);
    }

    #[test]
    fn an_unknown_shape_is_16_by_9() {
        assert_eq!(aspect_of(None, None), 16.0 / 9.0);
        assert_eq!(aspect_of(Some(0), Some(10)), 16.0 / 9.0);
        assert_eq!(aspect_of(Some(640), Some(480)), 4.0 / 3.0);
    }

    #[test]
    fn the_first_place_is_the_bottom_right_of_the_screen_the_window_is_on() {
        let p = plan(None, 16.0 / 9.0, &[hd()], Some(0), 1.0);
        assert_eq!(p.size, (480, 270));
        assert_eq!(p.position, Some((1920 - 480 - 56, 1080 - 270 - 56)));
    }

    #[test]
    fn the_first_place_follows_the_second_screen_and_its_scale() {
        let screens = [hd(), screen(1920, -200, 3840, 2160, 2.0, Some("B"))];
        let p = plan(None, 16.0 / 9.0, &screens, Some(1), 1.0);
        assert_eq!(p.size, (960, 540));
        assert_eq!(
            p.position,
            Some((1920 + 3840 - 960 - 112, -200 + 2160 - 540 - 112))
        );
    }

    #[test]
    fn the_display_size_setting_scales_the_window_and_its_margin() {
        // 150% on a screen of scale 1: 480 logical pixels are 720 physical ones.
        let p = plan(None, 16.0 / 9.0, &[hd()], Some(0), 1.5);
        assert_eq!(p.size, (720, 405));
        assert_eq!(p.position, Some((1920 - 720 - 84, 1080 - 405 - 84)));
        let p = plan(None, 16.0 / 9.0, &[], None, 1.5);
        assert_eq!(p.size, (720, 405));
    }

    #[test]
    fn a_saved_place_comes_back_on_its_screen() {
        let saved = Saved {
            width: 400.0,
            height: 225.0,
            screen: "B".into(),
            x: 100,
            y: 50,
        };
        let screens = [hd(), screen(1920, 0, 1920, 1080, 1.0, Some("B"))];
        // The window is on A now, but the place was left on B.
        let p = plan(Some(&saved), 16.0 / 9.0, &screens, Some(0), 1.0);
        assert_eq!(p.size, (400, 225));
        assert_eq!(p.position, Some((2020, 50)));
    }

    #[test]
    fn a_saved_place_on_a_screen_that_is_gone_goes_to_the_corner_of_this_one() {
        let saved = Saved {
            width: 400.0,
            height: 225.0,
            screen: "gone".into(),
            x: 100,
            y: 50,
        };
        let p = plan(Some(&saved), 16.0 / 9.0, &[hd()], Some(0), 1.0);
        assert_eq!(p.size, (400, 225));
        assert_eq!(p.position, Some((1920 - 400 - 56, 1080 - 225 - 56)));
    }

    #[test]
    fn a_saved_place_over_the_edge_is_pulled_back_in() {
        let saved = Saved {
            width: 480.0,
            height: 270.0,
            screen: "A".into(),
            x: 1800,
            y: -40,
        };
        let p = plan(Some(&saved), 16.0 / 9.0, &[hd()], Some(0), 1.0);
        assert_eq!(p.position, Some((1920 - 480, 0)));
    }

    #[test]
    fn a_saved_size_never_goes_under_the_minimum_or_over_the_screen() {
        let small = Saved {
            width: 100.0,
            height: 50.0,
            screen: "A".into(),
            x: 0,
            y: 0,
        };
        let p = plan(Some(&small), 16.0 / 9.0, &[hd()], Some(0), 1.0);
        assert_eq!(p.size, (240, 135));
        let huge = Saved {
            width: 5000.0,
            height: 4000.0,
            ..small
        };
        let p = plan(Some(&huge), 16.0 / 9.0, &[hd()], Some(0), 1.0);
        assert_eq!(p.size, (1920, 1080));
        assert_eq!(p.position, Some((0, 0)));
    }

    #[test]
    fn a_screen_without_a_name_is_known_by_where_it_is() {
        let a = screen(0, 0, 1920, 1080, 1.0, None);
        let b = screen(1920, 0, 1280, 720, 1.0, None);
        assert_ne!(a.key(), b.key());
        let saved = remember(
            Rect {
                x: 2000,
                y: 40,
                w: 400,
                h: 225,
            },
            1.0,
            &[a.clone(), b.clone()],
        )
        .unwrap();
        assert_eq!(saved.screen, b.key());
        let p = plan(Some(&saved), 16.0 / 9.0, &[a, b], Some(0), 1.0);
        assert_eq!(p.position, Some((2000, 40)));
    }

    #[test]
    fn without_screens_only_the_size_is_known() {
        let p = plan(None, 16.0 / 9.0, &[], None, 1.0);
        assert_eq!(p.size, (480, 270));
        assert_eq!(p.position, None);
        assert_eq!(
            remember(
                Rect {
                    x: 0,
                    y: 0,
                    w: 1,
                    h: 1
                },
                1.0,
                &[]
            ),
            None
        );
    }

    #[test]
    fn what_is_remembered_is_what_comes_back() {
        let screens = [hd(), screen(1920, 0, 3840, 2160, 2.0, Some("B"))];
        let window = Rect {
            x: 2500,
            y: 300,
            w: 800,
            h: 450,
        };
        let saved = remember(window, 2.0, &screens).unwrap();
        assert_eq!((saved.width, saved.height), (400.0, 225.0));
        assert_eq!((saved.x, saved.y), (580, 300));
        let p = plan(Some(&saved), 4.0 / 3.0, &screens, Some(0), 1.0);
        assert_eq!(p.size, (800, 450));
        assert_eq!(p.position, Some((2500, 300)));
    }

    #[test]
    fn the_middle_of_the_window_picks_its_screen() {
        let screens = [hd(), screen(1920, 0, 1920, 1080, 1.0, Some("B"))];
        let straddling = Rect {
            x: 1800,
            y: 10,
            w: 400,
            h: 200,
        };
        // The middle, 2000, is on B.
        assert_eq!(screen_of(straddling, &screens), Some(1));
        let lost = Rect {
            x: 9000,
            y: 9000,
            w: 10,
            h: 10,
        };
        assert_eq!(screen_of(lost, &screens), Some(0));
        assert_eq!(screen_of(lost, &[]), None);
    }

    #[test]
    fn a_window_that_is_full_screen_or_maximized_settles_first() {
        assert_eq!(before(false, false), Before::Now);
        assert_eq!(before(true, false), Before::Settle);
        assert_eq!(before(false, true), Before::Settle);
    }

    #[test]
    fn only_the_videos_own_actions_and_the_ways_out_work_in_the_small_window() {
        assert!(allows(Action::PlayPause) && allows(Action::SeekForward10));
        assert!(allows(Action::Mute) && allows(Action::NextVideo));
        assert!(allows(Action::Fullscreen) && allows(Action::PipToggle));
        assert!(allows(Action::CloseWindow));
        for blocked in [
            Action::NewTab,
            Action::CloseTab,
            Action::TabNext,
            Action::GoTab1,
            Action::GoHome,
            Action::SearchFocus,
            Action::SidebarToggle,
            Action::Settings,
            Action::CommandPalette,
            Action::EditToggle,
            Action::PhotoNext,
            Action::NewWindow,
            Action::OpenFile,
            Action::TileLeft,
        ] {
            assert!(!allows(blocked), "{blocked:?}");
        }
    }
}
