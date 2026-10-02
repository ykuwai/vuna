//! Where a photo opens, and what Esc does around the viewer. Pure decisions, so the rules are
//! tested without a window: the app only gathers the facts and acts on the answer.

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
    LeaveFullscreen,
    CloseOverlay,
    CloseTab,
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
}

/// Esc leaves full screen first; then closes the overlay; then, in a photo tab that is not the
/// window's last tab, closes the tab. It never closes a video tab or a page.
pub fn escape(front: Front) -> Escape {
    if front.overlay && front.fullscreen {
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
}
