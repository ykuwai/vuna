//! What a text over the picture is made of: the words and how they look. The words are drawn
//! to a picture with a transparent background by the app (`vuna-text`), which then lies over
//! the video like any other still picture ([`super::Content::Text`]).

use serde::{Deserialize, Serialize};

/// The smallest and largest size of the letters, as a fraction of the picture's height.
pub const MIN_SIZE: f64 = 0.01;
pub const MAX_SIZE: f64 = 0.6;
/// The longest text, in characters.
pub const MAX_CHARS: usize = 2000;

/// How the lines sit against each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Left,
    Right,
    /// Also what an alignment this build does not know reads as.
    #[default]
    #[serde(other)]
    Center,
}

/// A line around the letters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    /// A fraction of the letters' size.
    pub width: f64,
    pub rgba: [u8; 4],
}

/// A shadow behind the letters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    /// Where it falls and how soft it is, fractions of the letters' size.
    pub dx: f64,
    pub dy: f64,
    pub blur: f64,
    pub rgba: [u8; 4],
}

/// A coloured plate behind all of the text.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plate {
    pub rgba: [u8; 4],
    /// Space between the letters and the plate's edge, a fraction of the letters' size.
    pub pad: f64,
    /// The plate's corner radius, a fraction of the letters' size.
    pub radius: f64,
}

fn default_size() -> f64 {
    0.07
}
fn default_line_height() -> f64 {
    1.25
}
fn default_max_width() -> f64 {
    0.9
}
fn white() -> [u8; 4] {
    [255, 255, 255, 255]
}

/// A text and how it looks. Sizes are fractions of the picture's height (letters) or of the
/// letters' size (lines, shadows, plates), so the text keeps its look on any picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextSpec {
    pub text: String,
    /// A font family by name; empty is the system's own. A family another computer does not
    /// have is replaced by one it does.
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    /// The letters' height, as a fraction of the picture's height.
    #[serde(default = "default_size")]
    pub size: f64,
    #[serde(default = "white")]
    pub color: [u8; 4],
    #[serde(default)]
    pub align: Align,
    /// The distance between lines, a multiple of the letters' size.
    #[serde(default = "default_line_height")]
    pub line_height: f64,
    /// Where lines wrap, as a fraction of the picture's width (0: only at line ends).
    #[serde(default = "default_max_width")]
    pub max_width: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Outline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plate: Option<Plate>,
}

impl Default for TextSpec {
    fn default() -> Self {
        TextSpec {
            text: String::new(),
            family: String::new(),
            bold: false,
            italic: false,
            size: default_size(),
            color: white(),
            align: Align::Center,
            line_height: default_line_height(),
            max_width: default_max_width(),
            outline: None,
            shadow: None,
            plate: None,
        }
    }
}

impl TextSpec {
    /// A text with the look of a subtitle: white, with a dark line around it, low in the
    /// picture's width.
    pub fn subtitle(text: impl Into<String>) -> TextSpec {
        TextSpec {
            text: text.into(),
            size: 0.055,
            outline: Some(Outline {
                width: 0.09,
                rgba: [0, 0, 0, 255],
            }),
            shadow: Some(Shadow {
                dx: 0.04,
                dy: 0.05,
                blur: 0.08,
                rgba: [0, 0, 0, 160],
            }),
            ..TextSpec::default()
        }
    }

    /// A text with the look of a title: big, bold, with a soft shadow.
    pub fn title(text: impl Into<String>) -> TextSpec {
        TextSpec {
            text: text.into(),
            size: 0.11,
            bold: true,
            max_width: 0.85,
            shadow: Some(Shadow {
                dx: 0.03,
                dy: 0.05,
                blur: 0.1,
                rgba: [0, 0, 0, 170],
            }),
            ..TextSpec::default()
        }
    }

    /// A text on a plate: a name, a label, a note on the side.
    pub fn label(text: impl Into<String>) -> TextSpec {
        TextSpec {
            text: text.into(),
            size: 0.05,
            color: [255, 255, 255, 255],
            align: Align::Left,
            plate: Some(Plate {
                rgba: [20, 20, 24, 215],
                pad: 0.4,
                radius: 0.3,
            }),
            ..TextSpec::default()
        }
    }

    /// Whether anything shows: some text that is not only spaces, a size, a colour that is
    /// not invisible.
    pub fn is_drawable(&self) -> bool {
        self.text.chars().any(|c| !c.is_whitespace())
            && self.size.is_finite()
            && self.size > 0.0
            && (self.color[3] > 0
                || self.outline.is_some_and(|o| o.rgba[3] > 0 && o.width > 0.0)
                || self.shadow.is_some_and(|s| s.rgba[3] > 0)
                || self.plate.is_some_and(|p| p.rgba[3] > 0))
    }

    /// The numbers in range, the text not too long.
    pub fn normalise(&mut self) {
        let fix = |v: &mut f64, lo: f64, hi: f64, or: f64| {
            *v = if v.is_finite() { v.clamp(lo, hi) } else { or };
        };
        fix(&mut self.size, MIN_SIZE, MAX_SIZE, default_size());
        fix(&mut self.line_height, 0.8, 3.0, default_line_height());
        fix(&mut self.max_width, 0.0, 1.0, default_max_width());
        if self.max_width > 0.0 && self.max_width < 0.1 {
            self.max_width = 0.1;
        }
        if let Some(o) = &mut self.outline {
            fix(&mut o.width, 0.0, 0.5, 0.08);
        }
        if let Some(s) = &mut self.shadow {
            fix(&mut s.dx, -1.0, 1.0, 0.0);
            fix(&mut s.dy, -1.0, 1.0, 0.0);
            fix(&mut s.blur, 0.0, 1.0, 0.0);
        }
        if let Some(p) = &mut self.plate {
            fix(&mut p.pad, 0.0, 3.0, 0.4);
            fix(&mut p.radius, 0.0, 3.0, 0.0);
        }
        if self.text.chars().count() > MAX_CHARS {
            self.text = self.text.chars().take(MAX_CHARS).collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_reads_back_and_ignores_what_is_missing() {
        let s = TextSpec::subtitle("こんにちは\n世界");
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<TextSpec>(&json).unwrap(), s);
        // Only the words are needed; the rest has its defaults.
        let bare: TextSpec = serde_json::from_str(r#"{"text":"a"}"#).unwrap();
        assert_eq!(
            bare,
            TextSpec {
                text: "a".into(),
                ..TextSpec::default()
            }
        );
        // An alignment this build does not know is the middle.
        let odd: TextSpec = serde_json::from_str(r#"{"text":"a","align":"justify"}"#).unwrap();
        assert_eq!(odd.align, Align::Center);
    }

    #[test]
    fn numbers_are_brought_into_range() {
        let mut s = TextSpec {
            size: f64::NAN,
            line_height: 40.0,
            max_width: 0.01,
            text: "x".repeat(MAX_CHARS + 5),
            ..TextSpec::default()
        };
        s.normalise();
        assert_eq!(s.size, 0.07);
        assert_eq!(s.line_height, 3.0);
        assert_eq!(s.max_width, 0.1);
        assert_eq!(s.text.chars().count(), MAX_CHARS);
    }

    #[test]
    fn only_a_text_that_shows_is_drawable() {
        assert!(!TextSpec::default().is_drawable());
        assert!(
            !TextSpec {
                text: " \n ".into(),
                ..TextSpec::default()
            }
            .is_drawable()
        );
        assert!(TextSpec::title("Hello").is_drawable());
        let mut hidden = TextSpec::title("Hello");
        hidden.color[3] = 0;
        hidden.shadow = None;
        assert!(!hidden.is_drawable());
    }
}
