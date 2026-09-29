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
}

/// An sRGB color as `0xRRGGBB`.
pub type Rgb = u32;

impl Accent {
    pub const ALL: [Accent; 6] = [
        Accent::Iris,
        Accent::Tide,
        Accent::Ember,
        Accent::Moss,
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
        }
    }

    /// Stable identifier used in settings files and translation keys.
    pub fn key(self) -> &'static str {
        match self {
            Accent::Iris => "iris",
            Accent::Tide => "tide",
            Accent::Ember => "ember",
            Accent::Moss => "moss",
            Accent::Rose => "rose",
            Accent::Gold => "gold",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance.
    fn luminance(rgb: Rgb) -> f64 {
        let channel = |shift: u32| {
            let c = ((rgb >> shift) & 0xff) as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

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
            let dark = contrast(a.on_dark(), DARK_BG);
            let light = contrast(a.on_light(), LIGHT_BG);
            assert!(dark >= 3.0, "{a:?} on dark: {dark:.2}");
            // On light the deep tone is also used for text and under white button labels.
            assert!(light >= 4.5, "{a:?} on light: {light:.2}");
        }
    }
}
