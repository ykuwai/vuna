//! User-selectable appearance: theme and accent color (see docs/ja/design.md, D-010).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the OS setting.
    #[default]
    System,
    Dark,
    Light,
}

/// The single accent color. Each accent is a pair: a bright tone for dark surfaces and for controls
/// drawn over video, and a deeper tone that stays readable on white.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    Iris,
    Tide,
    Ember,
    #[default]
    Moss,
    Rose,
    Gold,
    /// The video-site red.
    Scarlet,
}

/// An sRGB color as `0xRRGGBB`.
pub type Rgb = u32;

impl Accent {
    /// In the order Settings lists them: the default first.
    pub const ALL: [Accent; 7] = [
        Accent::Moss,
        Accent::Iris,
        Accent::Tide,
        Accent::Scarlet,
        Accent::Ember,
        Accent::Rose,
        Accent::Gold,
    ];

    /// Tone for dark theme surfaces and for everything drawn over video.
    pub fn on_dark(self) -> Rgb {
        match self {
            Accent::Iris => 0x8c9bff,
            Accent::Tide => 0x3cc8d8,
            Accent::Ember => 0xff9a4d,
            Accent::Moss => 0x6fd68e,
            Accent::Rose => 0xff6f98,
            Accent::Gold => 0xf0c24b,
            Accent::Scarlet => 0xff2d2d,
        }
    }

    /// Tone for light theme surfaces: text, icons and lines on white, and filled buttons with
    /// white text, so it keeps 4.5:1 against white.
    pub fn on_light(self) -> Rgb {
        match self {
            Accent::Iris => 0x4454d6,
            Accent::Tide => 0x0b7d8c,
            Accent::Ember => 0xc25210,
            Accent::Moss => 0x1c8446,
            Accent::Rose => 0xc62a5a,
            Accent::Gold => 0x9a6a00,
            Accent::Scarlet => 0xe60000,
        }
    }

    /// Text and icons drawn on the dark-theme tone (filled buttons, chips, checks, switches).
    pub fn ink_on_dark(self) -> Rgb {
        ink_on(self.on_dark())
    }

    /// Text and icons drawn on the light-theme tone.
    pub fn ink_on_light(self) -> Rgb {
        ink_on(self.on_light())
    }
}

pub const WHITE: Rgb = 0xffffff;
pub const BLACK: Rgb = 0x000000;

/// WCAG 2.x relative luminance of an sRGB color, 0.0 (black) to 1.0 (white).
pub fn relative_luminance(rgb: Rgb) -> f64 {
    let channel = |shift: u32| {
        let c = ((rgb >> shift) & 0xff) as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG contrast ratio of two colors, 1.0 to 21.0 (order does not matter).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// The WCAG contrast a white label needs on a filled button for white to be chosen over a black
/// one with a higher ratio: 3:1, the bar for bold labels and icons.
pub const WHITE_INK_MIN: f64 = 3.0;

/// Black or white for the labels and icons on `background` (a filled accent button). White
/// whenever it reaches [`WHITE_INK_MIN`], else whichever has the higher contrast. The WCAG 2 ratio
/// overrates black on saturated mid-bright colors: on the video-site red (`#ff2d2d`) it gives
/// black 5.7:1 against white's 3.7:1, yet black on that red is the harder of the two to read.
/// On a color white cannot reach 3:1 against (yellow, mint, sky) black stays.
pub fn ink_on(background: Rgb) -> Rgb {
    let white = contrast_ratio(WHITE, background);
    if white >= WHITE_INK_MIN || white >= contrast_ratio(BLACK, background) {
        WHITE
    } else {
        BLACK
    }
}

/// Weighted mix of two opaque colors, `factor` of `a` (as Slint's `color.mix`).
pub fn mix(a: Rgb, b: Rgb, factor: f64) -> Rgb {
    let channel = |shift: u32| {
        let (x, y) = (((a >> shift) & 0xff) as f64, ((b >> shift) & 0xff) as f64);
        ((x * factor + y * (1.0 - factor)).round().clamp(0.0, 255.0) as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_is_stored_by_name() {
        assert_eq!(Theme::default(), Theme::System);
        assert_eq!(serde_json::to_string(&Theme::Light).unwrap(), r#""light""#);
        let t: Theme = serde_json::from_str(r#""dark""#).unwrap();
        assert_eq!(t, Theme::Dark);
    }

    #[test]
    fn default_is_moss() {
        assert_eq!(Accent::default(), Accent::Moss);
        assert_eq!(serde_json::to_string(&Accent::Moss).unwrap(), r#""moss""#);
    }

    /// Accents mark state (progress, selection, focus), so each tone needs at least 3:1 against
    /// the surface it sits on (WCAG non-text contrast).
    #[test]
    fn accents_are_legible_on_their_surfaces() {
        const DARK_BG: Rgb = 0x0f0f10;
        const LIGHT_BG: Rgb = 0xffffff;
        for a in Accent::ALL {
            let dark = contrast_ratio(a.on_dark(), DARK_BG);
            let light = contrast_ratio(a.on_light(), LIGHT_BG);
            assert!(dark >= 3.0, "{a:?} on dark: {dark:.2}");
            // On light the deep tone is also used for text and under white button labels.
            assert!(light >= 4.5, "{a:?} on light: {light:.2}");
        }
    }

    #[test]
    fn scarlet_is_fourth() {
        assert_eq!(Accent::ALL[3], Accent::Scarlet);
        assert_eq!(Accent::ALL[0], Accent::default());
        let mut seen = Accent::ALL.to_vec();
        seen.dedup();
        assert_eq!(seen.len(), 7);
    }

    #[test]
    fn luminance_and_contrast_match_wcag() {
        assert!((relative_luminance(BLACK) - 0.0).abs() < 1e-9);
        assert!((relative_luminance(WHITE) - 1.0).abs() < 1e-9);
        assert!((contrast_ratio(BLACK, WHITE) - 21.0).abs() < 1e-9);
        assert_eq!(
            contrast_ratio(0x336699, 0xffeedd),
            contrast_ratio(0xffeedd, 0x336699)
        );
        // Pure red against white is 4.0:1 in WCAG.
        assert!((contrast_ratio(0xff0000, WHITE) - 3.998).abs() < 0.01);
    }

    #[test]
    fn ink_follows_the_background() {
        assert_eq!(ink_on(WHITE), BLACK);
        assert_eq!(ink_on(BLACK), WHITE);
        assert_eq!(ink_on(0xffe14d), BLACK);
        assert_eq!(ink_on(0x1c8446), WHITE);
        assert_eq!(ink_on(0x0f0f10), WHITE);
    }

    /// Whatever the accent, the chosen ink stays readable (3:1 at least, the bar for icons and
    /// bold labels), and black is chosen only where white falls short of that.
    #[test]
    fn ink_on_every_accent_is_legible() {
        for a in Accent::ALL {
            for (bg, ink) in [
                (a.on_dark(), a.ink_on_dark()),
                (a.on_light(), a.ink_on_light()),
            ] {
                assert!(contrast_ratio(ink, bg) >= 3.0, "{a:?} {bg:06x}");
                if ink == BLACK {
                    assert!(contrast_ratio(WHITE, bg) < WHITE_INK_MIN, "{a:?} {bg:06x}");
                }
            }
            // The deep tones are made for white labels.
            assert_eq!(a.ink_on_light(), WHITE, "{a:?}");
        }
    }

    /// The owner's case: the red accent's buttons have white labels, not black ones.
    #[test]
    fn the_red_accent_has_white_labels() {
        assert_eq!(Accent::Scarlet.ink_on_dark(), WHITE);
        assert_eq!(Accent::Scarlet.ink_on_light(), WHITE);
        // The light pastel tones keep black.
        for a in [Accent::Moss, Accent::Gold, Accent::Tide, Accent::Ember] {
            assert_eq!(a.ink_on_dark(), BLACK, "{a:?}");
        }
    }

    /// The tonal button of the toolbar (`Theme.accent-tonal*` in the app's theme.slint): its
    /// label on its faded fill keeps 4.5:1 with every accent, at rest, under the pointer and
    /// pressed, in both themes.
    #[test]
    fn tonal_labels_are_legible() {
        const TOOLBAR_DARK: Rgb = 0x202024;
        const TOOLBAR_LIGHT: Rgb = 0xffffff;
        for a in Accent::ALL {
            let dark_ink = mix(a.on_dark(), WHITE, 0.65);
            let light_ink = mix(a.on_light(), BLACK, 0.75);
            for alpha in [0.16, 0.22, 0.28] {
                let fill = mix(a.on_dark(), TOOLBAR_DARK, alpha);
                let c = contrast_ratio(dark_ink, fill);
                assert!(c >= 4.5, "{a:?} dark {alpha}: {c:.2}");
            }
            for alpha in [0.12, 0.18, 0.24] {
                let fill = mix(a.on_light(), TOOLBAR_LIGHT, alpha);
                let c = contrast_ratio(light_ink, fill);
                assert!(c >= 4.5, "{a:?} light {alpha}: {c:.2}");
            }
        }
    }
}
