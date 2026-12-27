//! Where a photo opens, and what Esc does around the viewer. Pure decisions, so the rules are
//! tested without a window: the app only gathers the facts and acts on the answer.

use std::time::{Duration, Instant};

/// Settings, "How photos open": what a plain click on a photo does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PhotoOpening {
    /// The viewer floats over the page in front, which stays as it is.
    #[default]
    Overlay,
    /// The viewer is a tab of its own.
    Tab,
}

impl PhotoOpening {
    pub fn from_tab_pref(in_tab: bool) -> Self {
        if in_tab { Self::Tab } else { Self::Overlay }
    }
}

/// How long the overlay takes to fade in (ease-out), with the picture growing from 0.98.
pub const FADE_IN: Duration = Duration::from_millis(200);
/// How long it takes to fade out (ease-in). The session is kept alive for this long, plus
/// [`FADE_SLACK`].
pub const FADE_OUT: Duration = Duration::from_millis(170);
/// The window draws its first frame of a fade a little after the host asked for it, so the host
/// lets go of the session a moment after the fade should be over, never during it.
pub const FADE_SLACK: Duration = Duration::from_millis(40);

/// Where the overlay is in its life. The window draws the fades (Slint animates from the
/// target); the host only needs to know when it may let go of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Fading in. Input is accepted at once.
    Opening,
    Shown,
    /// Fading out. The session is kept; input is ignored, not queued.
    Closing,
}

/// The overlay's lifecycle as a pure state machine over time.
#[derive(Debug, Clone, Copy)]
pub struct Lifecycle {
    opened: Instant,
    closing_since: Option<Instant>,
    /// False for a page of its own (a video opened as the next page of a tab): it comes and goes
    /// at once, as a page does, with no fade either way.
    fades: bool,
}

impl Lifecycle {
    pub fn new(now: Instant) -> Self {
        Self {
            opened: now,
            closing_since: None,
            fades: true,
        }
    }

    /// A lifecycle with no fades: shown from the start, released the moment it closes.
    pub fn instant(now: Instant) -> Self {
        Self {
            fades: false,
            ..Self::new(now)
        }
    }

    /// How long the fade in and the fade out take (nothing for an instant one).
    pub fn fade_lengths(&self) -> (Duration, Duration) {
        if self.fades {
            (FADE_IN, FADE_OUT)
        } else {
            (Duration::ZERO, Duration::ZERO)
        }
    }

    pub fn phase(&self, now: Instant) -> Phase {
        if self.closing_since.is_some() {
            Phase::Closing
        } else if self.fades && now.saturating_duration_since(self.opened) < FADE_IN {
            Phase::Opening
        } else {
            Phase::Shown
        }
    }

    /// Whether keys, clicks and the wheel reach the viewer.
    pub fn accepts_input(&self) -> bool {
        self.closing_since.is_none()
    }

    pub fn is_closing(&self) -> bool {
        self.closing_since.is_some()
    }

    /// Starts the fade-out. False when it was already closing, so a second Esc or click does
    /// nothing more and the fade is not restarted.
    pub fn close(&mut self, now: Instant) -> bool {
        if self.closing_since.is_some() {
            return false;
        }
        self.closing_since = Some(now);
        true
    }

    /// Time until the session may be let go of, while closing.
    pub fn release_in(&self, now: Instant) -> Option<Duration> {
        let since = self.closing_since?;
        if !self.fades {
            return Some(Duration::ZERO);
        }
        Some((FADE_OUT + FADE_SLACK).saturating_sub(now.saturating_duration_since(since)))
    }

    /// The fade-out is over: the session can be released and the focus given back.
    pub fn release_due(&self, now: Instant) -> bool {
        self.release_in(now) == Some(Duration::ZERO)
    }
}

/// Whether a click on the viewer is the one that only brought the window to the front (it came
/// within this long of the window being activated), which must not also move the photo on.
pub fn is_activating_click(since_activation: Option<Duration>) -> bool {
    const ACTIVATION_GRACE: Duration = Duration::from_millis(400);
    since_activation.is_some_and(|d| d < ACTIVATION_GRACE)
}

/// Where a click on a photo in a listing opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Over the page in front.
    Overlay,
    /// A tab of its own, in front (the browser's behaviour for a plain click).
    FrontTab,
    /// A tab of its own behind the one in front (a middle click or Ctrl+click).
    BackgroundTab,
}

/// A middle click or Ctrl+click (`background`) always makes a tab, behind the one in front; only a
/// plain click follows the setting. `page_in_front` is whether there is a page to float over
/// (not while a video or photo tab is in front).
pub fn place_for_click(setting: PhotoOpening, background: bool, page_in_front: bool) -> Place {
    if background {
        Place::BackgroundTab
    } else if setting == PhotoOpening::Overlay && page_in_front {
        Place::Overlay
    } else {
        Place::FrontTab
    }
}

/// What Esc does when the viewer is involved (the layers over it, like menus and dialogs, take
/// their Esc before this is asked).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    /// A slideshow is on (running or paused): it stops, and nothing else happens.
    StopSlideshow,
    /// The info panel or the folder list beside the photo closes.
    ClosePanel,
    LeaveFullscreen,
    CloseOverlay,
    CloseTab,
    /// The play page in its window: the page stays; only a menu open on it closes.
    StayOnPage,
    /// Not the viewer's business: the rest of the layers go on.
    Pass,
}

/// What is in front, for [`escape`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Front {
    pub overlay: bool,
    pub fullscreen: bool,
    /// A photo tab (not a video, not a page) is in front.
    pub photo_tab: bool,
    /// The window has another tab, so closing this one does not close the window.
    pub other_tabs: bool,
    /// The viewer in front has a slideshow on, running or paused.
    pub slideshow: bool,
    /// The viewer in front shows its info panel or its folder list.
    pub panel: bool,
    /// The viewer is the player of a play page. Its list is a column of the page, always open
    /// (and unseen in full screen), so it is no panel to close.
    pub play_page: bool,
}

/// Esc stops a slideshow first; then closes the info panel or the folder list; then leaves full
/// screen; then closes the overlay; then, in a photo tab that is not the window's last tab,
/// closes the tab. It never closes a video tab or a page. On a play page it leaves full screen
/// and otherwise stays.
pub fn escape(front: Front) -> Escape {
    let viewer = front.overlay || front.photo_tab;
    if front.slideshow && viewer {
        Escape::StopSlideshow
    } else if front.play_page && front.overlay {
        if front.fullscreen {
            Escape::LeaveFullscreen
        } else {
            Escape::StayOnPage
        }
    } else if front.panel && viewer {
        Escape::ClosePanel
    } else if front.overlay && front.fullscreen {
        Escape::LeaveFullscreen
    } else if front.overlay {
        Escape::CloseOverlay
    } else if front.photo_tab && front.fullscreen {
        Escape::LeaveFullscreen
    } else if front.photo_tab && front.other_tabs {
        Escape::CloseTab
    } else {
        Escape::Pass
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_click_follows_the_setting() {
        use PhotoOpening::*;
        assert_eq!(place_for_click(Overlay, false, true), Place::Overlay);
        assert_eq!(place_for_click(Tab, false, true), Place::FrontTab);
        // Nothing to float over: a tab, as before.
        assert_eq!(place_for_click(Overlay, false, false), Place::FrontTab);
    }

    #[test]
    fn middle_and_ctrl_clicks_always_make_a_background_tab() {
        for setting in [PhotoOpening::Overlay, PhotoOpening::Tab] {
            for page in [true, false] {
                assert_eq!(place_for_click(setting, true, page), Place::BackgroundTab);
            }
        }
    }

    #[test]
    fn the_setting_is_stored_as_a_flag_that_defaults_to_the_overlay() {
        assert_eq!(PhotoOpening::default(), PhotoOpening::Overlay);
        assert_eq!(PhotoOpening::from_tab_pref(false), PhotoOpening::Overlay);
        assert_eq!(PhotoOpening::from_tab_pref(true), PhotoOpening::Tab);
    }

    #[test]
    fn esc_in_the_overlay_leaves_full_screen_before_closing() {
        let over = Front {
            overlay: true,
            ..Front::default()
        };
        assert_eq!(escape(over), Escape::CloseOverlay);
        let full = Front {
            fullscreen: true,
            ..over
        };
        assert_eq!(escape(full), Escape::LeaveFullscreen);
    }

    #[test]
    fn esc_on_a_play_page_leaves_full_screen_at_once() {
        // The page keeps its list open all the time: it must not take the Esc.
        let page = Front {
            overlay: true,
            panel: true,
            play_page: true,
            ..Front::default()
        };
        assert_eq!(
            escape(Front {
                fullscreen: true,
                ..page
            }),
            Escape::LeaveFullscreen
        );
        assert_eq!(escape(page), Escape::StayOnPage);
        // The list beside a viewer that is no page still closes first.
        assert_eq!(
            escape(Front {
                fullscreen: true,
                play_page: false,
                ..page
            }),
            Escape::ClosePanel
        );
    }

    #[test]
    fn esc_closes_a_photo_tab_but_not_the_last_one_of_the_window() {
        let tab = Front {
            photo_tab: true,
            other_tabs: true,
            ..Front::default()
        };
        assert_eq!(escape(tab), Escape::CloseTab);
        assert_eq!(
            escape(Front {
                fullscreen: true,
                ..tab
            }),
            Escape::LeaveFullscreen
        );
        assert_eq!(
            escape(Front {
                other_tabs: false,
                ..tab
            }),
            Escape::Pass
        );
    }

    #[test]
    fn esc_stops_a_slideshow_before_anything_else() {
        for (overlay, photo_tab) in [(true, false), (false, true)] {
            for fullscreen in [true, false] {
                let showing = Front {
                    overlay,
                    photo_tab,
                    fullscreen,
                    other_tabs: true,
                    slideshow: true,
                    panel: false,
                    play_page: false,
                };
                assert_eq!(escape(showing), Escape::StopSlideshow);
                // The next Esc follows the usual order.
                let after = escape(Front {
                    slideshow: false,
                    ..showing
                });
                assert_ne!(after, Escape::StopSlideshow);
                if fullscreen {
                    assert_eq!(after, Escape::LeaveFullscreen);
                }
            }
        }
        // Nothing of the viewer in front: not its business.
        assert_eq!(
            escape(Front {
                slideshow: true,
                ..Front::default()
            }),
            Escape::Pass
        );
    }

    #[test]
    fn esc_closes_the_panel_after_the_slideshow_and_before_the_rest() {
        for (overlay, photo_tab) in [(true, false), (false, true)] {
            for fullscreen in [true, false] {
                let open = Front {
                    overlay,
                    photo_tab,
                    fullscreen,
                    other_tabs: true,
                    slideshow: true,
                    panel: true,
                    play_page: false,
                };
                // The slideshow stops first, then the panel closes.
                assert_eq!(escape(open), Escape::StopSlideshow);
                let stopped = Front {
                    slideshow: false,
                    ..open
                };
                assert_eq!(escape(stopped), Escape::ClosePanel);
                // Then full screen, then the overlay or the tab, as without a panel.
                let closed = Front {
                    panel: false,
                    ..stopped
                };
                let next = escape(closed);
                if fullscreen {
                    assert_eq!(next, Escape::LeaveFullscreen);
                } else if overlay {
                    assert_eq!(next, Escape::CloseOverlay);
                } else {
                    assert_eq!(next, Escape::CloseTab);
                }
            }
        }
        // A panel left open with no viewer in front is not the viewer's business.
        assert_eq!(
            escape(Front {
                panel: true,
                other_tabs: true,
                ..Front::default()
            }),
            Escape::Pass
        );
    }

    #[test]
    fn esc_never_closes_a_video_or_a_page() {
        // Not a photo tab and no overlay: a video tab, or a page.
        for other_tabs in [true, false] {
            assert_eq!(
                escape(Front {
                    other_tabs,
                    ..Front::default()
                }),
                Escape::Pass
            );
        }
        // Full screen over a video is left by the general rule, not here.
        assert_eq!(
            escape(Front {
                fullscreen: true,
                other_tabs: true,
                ..Front::default()
            }),
            Escape::Pass
        );
    }

    #[test]
    fn the_overlay_opens_then_settles() {
        let t0 = Instant::now();
        let life = Lifecycle::new(t0);
        assert_eq!(life.phase(t0), Phase::Opening);
        assert_eq!(life.phase(t0 + FADE_IN / 2), Phase::Opening);
        assert_eq!(life.phase(t0 + FADE_IN), Phase::Shown);
        assert!(life.accepts_input());
        assert!(!life.release_due(t0 + FADE_IN * 10));
        assert_eq!(life.release_in(t0), None);
    }

    #[test]
    fn closing_keeps_the_session_for_the_fade_and_ignores_input() {
        let t0 = Instant::now();
        let mut life = Lifecycle::new(t0);
        let t1 = t0 + Duration::from_secs(5);
        assert!(life.close(t1));
        assert_eq!(life.phase(t1), Phase::Closing);
        assert!(!life.accepts_input());
        assert!(!life.release_due(t1));
        assert!(!life.release_due(t1 + FADE_OUT));
        assert_eq!(life.release_in(t1), Some(FADE_OUT + FADE_SLACK));
        assert!(life.release_due(t1 + FADE_OUT + FADE_SLACK));
        // Still closing after the fade, until the host lets go.
        assert_eq!(life.phase(t1 + Duration::from_secs(9)), Phase::Closing);
    }

    #[test]
    fn a_page_of_its_own_comes_and_goes_with_no_fade() {
        let t0 = Instant::now();
        let mut life = Lifecycle::instant(t0);
        assert_eq!(life.fade_lengths(), (Duration::ZERO, Duration::ZERO));
        assert_eq!(life.phase(t0), Phase::Shown);
        assert!(life.accepts_input());
        assert!(life.close(t0));
        assert!(!life.accepts_input());
        assert_eq!(life.release_in(t0), Some(Duration::ZERO));
        assert!(life.release_due(t0));
        // The usual one fades, for contrast.
        assert_eq!(Lifecycle::new(t0).fade_lengths(), (FADE_IN, FADE_OUT));
    }

    #[test]
    fn a_second_close_neither_closes_twice_nor_restarts_the_fade() {
        let t0 = Instant::now();
        let mut life = Lifecycle::new(t0);
        assert!(life.close(t0));
        let later = t0 + FADE_OUT / 2;
        assert!(!life.close(later));
        assert_eq!(
            life.release_in(later),
            Some(FADE_OUT + FADE_SLACK - FADE_OUT / 2)
        );
    }

    #[test]
    fn closing_while_still_opening_is_allowed() {
        let t0 = Instant::now();
        let mut life = Lifecycle::new(t0);
        assert!(life.close(t0 + FADE_IN / 4));
        assert!(life.is_closing());
    }

    #[test]
    fn the_click_that_brought_the_window_forward_is_told_apart() {
        assert!(is_activating_click(Some(Duration::from_millis(50))));
        assert!(!is_activating_click(Some(Duration::from_secs(3))));
        assert!(!is_activating_click(None));
    }
}
