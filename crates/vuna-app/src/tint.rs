//! The colour a card's hover plate takes from the card's picture (hoverplate.slint).
//!
//! The picture's pixels vote for their hue, each with the strength of its colour, and the hue
//! with the most votes wins. Only the hue is taken from the picture: the saturation and the
//! lightness are fixed, so every plate is equally strong whatever the picture is. A picture with
//! hardly any colour (a black and white photo, a screenshot of text) gets a plain grey.

use slint::{Color, ComponentHandle, Rgba8Pixel};

/// Hue bins, 15° each.
const BINS: usize = 24;
/// At most about this many pixels are looked at.
const SAMPLES: usize = 4096;
/// Mean colourfulness (0..1) under which a picture counts as grey.
const GREY: f32 = 0.05;
/// Lightness of every tint, and of the grey.
const LIGHTNESS: f32 = 0.53;

/// Answers the interface when it asks for a picture's colour.
pub fn wire(ui: &crate::AppWindow) {
    ui.global::<crate::Tint>().on_of(|picture| {
        picture
            .to_rgba8()
            .map_or_else(|| hsl(0.0, 0.0), |pixels| tint(pixels.as_slice()))
    });
}

/// The tint of a picture's pixels.
fn tint(pixels: &[Rgba8Pixel]) -> Color {
    let mut votes = [0.0f32; BINS];
    // The hue of each bin as a sum of vectors, and its pixels' saturation, both by vote.
    let mut around = [(0.0f32, 0.0f32); BINS];
    let mut vivid = [0.0f32; BINS];
    let mut seen = 0usize;
    // A step that is odd walks across the columns of a picture instead of down a few of them.
    let step = (pixels.len() / SAMPLES).max(1) | 1;
    for p in pixels.iter().step_by(step) {
        if p.a < 128 {
            continue;
        }
        seen += 1;
        let [r, g, b] = [p.r, p.g, p.b].map(|v| f32::from(v) / 255.0);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let chroma = max - min;
        if chroma < 0.04 {
            continue;
        }
        let sixth = if max == r {
            (g - b) / chroma
        } else if max == g {
            (b - r) / chroma + 2.0
        } else {
            (r - g) / chroma + 4.0
        };
        let hue = (sixth * 60.0).rem_euclid(360.0);
        let bin = (hue / 360.0 * BINS as f32) as usize % BINS;
        votes[bin] += chroma;
        let (sin, cos) = hue.to_radians().sin_cos();
        around[bin].0 += cos * chroma;
        around[bin].1 += sin * chroma;
        vivid[bin] += chroma / max * chroma;
    }
    if seen == 0 || votes.iter().sum::<f32>() / (seen as f32) < GREY {
        return hsl(0.0, 0.0);
    }
    // A colour that lies between two bins counts with both of them.
    let with_sides =
        |v: &[f32; BINS], i: usize| v[(i + BINS - 1) % BINS] + v[i] + v[(i + 1) % BINS];
    let best = (0..BINS)
        .max_by(|&a, &b| with_sides(&votes, a).total_cmp(&with_sides(&votes, b)))
        .unwrap_or(0);
    let x = with_sides(&around.map(|a| a.0), best);
    let y = with_sides(&around.map(|a| a.1), best);
    let hue = y.atan2(x).to_degrees().rem_euclid(360.0);
    let strong = with_sides(&vivid, best) / with_sides(&votes, best) > 0.7;
    hsl(hue, if strong { 0.75 } else { 0.55 })
}

/// A colour of [`LIGHTNESS`].
fn hsl(hue: f32, saturation: f32) -> Color {
    let c = (1.0 - (2.0 * LIGHTNESS - 1.0).abs()) * saturation;
    let sixth = hue / 60.0;
    let x = c * (1.0 - (sixth % 2.0 - 1.0).abs());
    let (r, g, b) = match sixth as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = LIGHTNESS - c / 2.0;
    let [r, g, b] = [r, g, b].map(|v| ((v + m) * 255.0).round() as u8);
    Color::from_rgb_u8(r, g, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(r: u8, g: u8, b: u8, n: usize) -> Vec<Rgba8Pixel> {
        vec![Rgba8Pixel::new(r, g, b, 255); n]
    }

    #[test]
    fn a_grey_picture_gets_grey() {
        for pixels in [px(0, 0, 0, 900), px(200, 200, 200, 900), Vec::new()] {
            let c = tint(&pixels);
            assert!(c.red() == c.green() && c.green() == c.blue());
        }
    }

    #[test]
    fn the_hue_with_the_most_colour_wins() {
        // Mostly white, some blue, a little red.
        let mut pixels = px(250, 250, 250, 600);
        pixels.extend(px(30, 60, 200, 300));
        pixels.extend(px(200, 40, 40, 60));
        let c = tint(&pixels);
        assert!(c.blue() > c.red() && c.blue() > c.green());
    }

    #[test]
    fn red_on_both_sides_of_zero_stays_red() {
        let mut pixels = px(220, 20, 40, 300);
        pixels.extend(px(220, 40, 20, 300));
        let c = tint(&pixels);
        assert!(c.red() > 200 && c.green() < 90 && c.blue() < 90);
    }

    #[test]
    fn a_dark_picture_gives_the_same_strength_as_a_bright_one() {
        let dark = tint(&px(10, 14, 40, 500));
        let light = tint(&px(60, 84, 240, 500));
        let sum = |c: Color| i32::from(c.red()) + i32::from(c.green()) + i32::from(c.blue());
        assert!((sum(dark) - sum(light)).abs() < 40);
    }
}
