//! The light and colour adjustments (phase E3): one set of slider values, applied to finished
//! pixels after the geometry. Plain loops over `f32`, with the per channel steps folded into
//! lookup tables, so a 2 MP working copy takes a few tens of milliseconds and the same values
//! always give the same bytes.
//!
//! Every slider runs from -100 to 100 and 0 changes nothing. The steps, in order, for a channel
//! value `c` in 0..1 (sRGB encoded, as stored):
//!
//! 1. Levels (only from 自動補正): `c = clamp((c - black) / (white - black))`, the same black and
//!    white points for the three channels, so no colour cast is added.
//! 2. In linear light (`L = srgb_to_linear(c)`), exposure `L *= 2^(1.5 e)` and white balance
//!    `R *= 2^(0.2 t)`, `B *= 2^(-0.2 t)` (temperature `t`), `G *= 2^(-0.15 n)` (tint `n`, plus
//!    is magenta). Back to sRGB, clipped at 1. (`e`, `t`, `n` are the sliders over 100.)
//! 3. Shadows `s` and highlights `h` with luma `l = 0.2126 R + 0.7152 G + 0.0722 B`:
//!    `d = 0.25 (s * 6.75 l (1 - l)^2 + h * 6.75 l^2 (1 - l))` is added to each channel. The
//!    weights peak at a third and two thirds and are zero at black and white.
//! 4. Contrast `k` about the middle: `c = 0.5 + (c - 0.5)(1 + 0.7 k)`.
//! 5. Saturation `a` and vibrance `v` with the luma `l` and the spread `σ = max - min`:
//!    `c = l + (c - l)(1 + a)(1 + v (1 - σ))`. Vibrance gives less to what is already vivid.
//! 6. Clipped to 0..1 and rounded to 8 bits.
//! 7. Sharpness `p` on the 8 bit result: `c + p' (c - B)` where `B` is the 3x3 binomial blur
//!    (`[1 2 1]` both ways, edges repeated) and `p' = 1.5 p` above 0, `p` below (at -100 the
//!    picture is the blur). Alpha is never changed.

use serde::{Deserialize, Serialize};

use crate::pixels::RgbaImage;

/// Black and white points (0..1, sRGB encoded) that stretch the tones: what 自動補正 sets.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Levels {
    pub black: f32,
    pub white: f32,
}

/// The slider values, each -100..100 with 0 for no change, plus the levels of 自動補正.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adjustments {
    /// 明るさ: exposure, plus or minus 1.5 stops.
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub saturation: f32,
    /// 自然な彩度.
    pub vibrance: f32,
    /// 色温度: plus is warmer.
    pub temperature: f32,
    /// 色合い: plus is magenta, minus green.
    pub tint: f32,
    /// シャープネス: minus softens.
    pub sharpness: f32,
    pub levels: Option<Levels>,
}

/// The sliders by number, in the order the panel lists them (what the UI sends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slider {
    Exposure,
    Contrast,
    Highlights,
    Shadows,
    Saturation,
    Vibrance,
    Temperature,
    Tint,
    Sharpness,
}

impl Slider {
    pub const ALL: [Slider; 9] = [
        Slider::Exposure,
        Slider::Contrast,
        Slider::Highlights,
        Slider::Shadows,
        Slider::Saturation,
        Slider::Vibrance,
        Slider::Temperature,
        Slider::Tint,
        Slider::Sharpness,
    ];

    pub fn from_index(i: i32) -> Option<Slider> {
        Self::ALL.get(usize::try_from(i).ok()?).copied()
    }
}

impl Adjustments {
    pub fn get(&self, s: Slider) -> f32 {
        match s {
            Slider::Exposure => self.exposure,
            Slider::Contrast => self.contrast,
            Slider::Highlights => self.highlights,
            Slider::Shadows => self.shadows,
            Slider::Saturation => self.saturation,
            Slider::Vibrance => self.vibrance,
            Slider::Temperature => self.temperature,
            Slider::Tint => self.tint,
            Slider::Sharpness => self.sharpness,
        }
    }

    /// With one slider set (clamped to -100..100, rounded to a whole step).
    pub fn with(mut self, s: Slider, value: f32) -> Adjustments {
        let v = if value.is_finite() {
            value.clamp(-100.0, 100.0).round()
        } else {
            0.0
        };
        let slot = match s {
            Slider::Exposure => &mut self.exposure,
            Slider::Contrast => &mut self.contrast,
            Slider::Highlights => &mut self.highlights,
            Slider::Shadows => &mut self.shadows,
            Slider::Saturation => &mut self.saturation,
            Slider::Vibrance => &mut self.vibrance,
            Slider::Temperature => &mut self.temperature,
            Slider::Tint => &mut self.tint,
            Slider::Sharpness => &mut self.sharpness,
        };
        *slot = v;
        self
    }

    /// Whether nothing changes.
    pub fn is_identity(&self) -> bool {
        Slider::ALL.iter().all(|&s| self.get(s) == 0.0) && self.levels.is_none()
    }

    /// Applies everything but the sharpness to `rgba` (four bytes a pixel), in place.
    pub fn apply_tones(&self, rgba: &mut [u8]) {
        if self.without_sharpness().is_identity() {
            return;
        }
        let k = Kernel::new(self);
        for px in rgba.as_chunks_mut::<4>().0 {
            k.pixel(px);
        }
    }

    /// Applies everything to the picture, in place.
    pub fn apply(&self, image: &mut RgbaImage) {
        self.apply_tones(&mut image.rgba);
        if self.sharpness != 0.0 {
            sharpen(image, self.sharpness);
        }
    }

    fn without_sharpness(&self) -> Adjustments {
        Adjustments {
            sharpness: 0.0,
            ..*self
        }
    }
}

/// The per channel tables and the factors of the per pixel steps.
struct Kernel {
    lut: [[f32; 256]; 3],
    shadows: f32,
    highlights: f32,
    contrast: f32,
    saturation: f32,
    vibrance: f32,
}

impl Kernel {
    fn new(a: &Adjustments) -> Kernel {
        let exposure = (1.5 * a.exposure / 100.0).exp2();
        let t = a.temperature / 100.0;
        let gains = [
            exposure * (0.2 * t).exp2(),
            exposure * (-0.15 * a.tint / 100.0).exp2(),
            exposure * (-0.2 * t).exp2(),
        ];
        let linear_step = gains.iter().any(|g| (g - 1.0).abs() > 1e-7);
        let mut lut = [[0.0f32; 256]; 3];
        for (ch, table) in lut.iter_mut().enumerate() {
            for (i, v) in table.iter_mut().enumerate() {
                let mut c = i as f32 / 255.0;
                if let Some(l) = a.levels {
                    let span = (l.white - l.black).max(1e-3);
                    c = ((c - l.black) / span).clamp(0.0, 1.0);
                }
                if linear_step {
                    c = linear_to_srgb((srgb_to_linear(c) * gains[ch]).min(1.0));
                }
                *v = c;
            }
        }
        Kernel {
            lut,
            shadows: a.shadows / 100.0,
            highlights: a.highlights / 100.0,
            contrast: 1.0 + 0.7 * a.contrast / 100.0,
            saturation: 1.0 + a.saturation / 100.0,
            vibrance: a.vibrance / 100.0,
        }
    }

    #[inline]
    fn pixel(&self, px: &mut [u8; 4]) {
        let mut c = [
            self.lut[0][usize::from(px[0])],
            self.lut[1][usize::from(px[1])],
            self.lut[2][usize::from(px[2])],
        ];
        if self.shadows != 0.0 || self.highlights != 0.0 {
            let l = luma(c);
            let (dark, bright) = (l * (1.0 - l) * (1.0 - l), l * l * (1.0 - l));
            let d = 0.25 * 6.75 * (self.shadows * dark + self.highlights * bright);
            for v in &mut c {
                *v += d;
            }
        }
        if self.contrast != 1.0 {
            for v in &mut c {
                *v = 0.5 + (*v - 0.5) * self.contrast;
            }
        }
        if self.saturation != 1.0 || self.vibrance != 0.0 {
            let l = luma(c);
            let spread = (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])).clamp(0.0, 1.0);
            let k = self.saturation * (1.0 + self.vibrance * (1.0 - spread));
            for v in &mut c {
                *v = l + (*v - l) * k;
            }
        }
        for (out, v) in px.iter_mut().zip(c) {
            *out = to_byte(v);
        }
    }
}

#[inline]
fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[inline]
fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// The sRGB transfer function, decoding (IEC 61966-2-1).
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The sRGB transfer function, encoding.
pub fn linear_to_srgb(l: f32) -> f32 {
    if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

/// Unsharp mask (or blur, below 0) with the 3x3 binomial kernel; see the module notes.
fn sharpen(image: &mut RgbaImage, amount: f32) {
    let mut out = vec![0u8; image.rgba.len()];
    sharpen_rows(image, amount, 0..image.height, &mut out);
    image.rgba = out;
}

/// The rows `rows` of `src` sharpened by `amount` (-100..100), written to `dest` (those rows
/// only, four bytes a pixel). Reads the rows around them from `src`, so bands can be done apart.
pub fn sharpen_rows(src: &RgbaImage, amount: f32, rows: std::ops::Range<u32>, dest: &mut [u8]) {
    let a = amount / 100.0;
    let a = if a > 0.0 { 1.5 * a } else { a };
    let (w, h) = (src.width as usize, src.height as usize);
    let row = |y: usize| &src.rgba[y * w * 4..(y + 1) * w * 4];
    for (y, out) in rows.map(|y| y as usize).zip(dest.chunks_exact_mut(w * 4)) {
        let (up, mid, down) = (
            row(y.saturating_sub(1)),
            row(y),
            row((y + 1).min(h.saturating_sub(1))),
        );
        // `[1 2 1]` down the column, as 16 bit sums.
        let column = |x: usize, c: usize| {
            u16::from(up[x * 4 + c]) + 2 * u16::from(mid[x * 4 + c]) + u16::from(down[x * 4 + c])
        };
        for x in 0..w {
            let (l, r) = (x.saturating_sub(1), (x + 1).min(w - 1));
            for c in 0..3 {
                let blur = f32::from(column(l, c) + 2 * column(x, c) + column(r, c)) / 16.0;
                let v = f32::from(mid[x * 4 + c]);
                out[x * 4 + c] = (v + a * (v - blur)).round().clamp(0.0, 255.0) as u8;
            }
            out[x * 4 + 3] = mid[x * 4 + 3];
        }
    }
}

/// The luma histogram of the opaque pixels (a pixel with alpha 0 is not counted), with the
/// integer weights `(54 R + 183 G + 19 B + 128) / 256`.
pub fn luma_histogram(rgba: &[u8]) -> [u32; 256] {
    let mut hist = [0u32; 256];
    for px in rgba.as_chunks::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let l = (54 * u32::from(px[0]) + 183 * u32::from(px[1]) + 19 * u32::from(px[2]) + 128) >> 8;
        hist[l.min(255) as usize] += 1;
    }
    hist
}

/// The levels 自動補正 sets for a picture with this histogram, or `None` when the tones already
/// span the range. The darkest and brightest half percent are let go and the stretch is taken at
/// 70% strength, so the result stays gentle; a picture that is mostly one tone (a span below a
/// third) is left alone rather than blown up.
pub fn auto_levels(hist: &[u32; 256]) -> Option<Levels> {
    let total: u64 = hist.iter().map(|&n| u64::from(n)).sum();
    if total == 0 {
        return None;
    }
    let cut = (total as f64 * 0.005).floor() as u64;
    let mut seen = 0u64;
    let mut lo = 0usize;
    for (i, &n) in hist.iter().enumerate() {
        seen += u64::from(n);
        if seen > cut {
            lo = i;
            break;
        }
    }
    seen = 0;
    let mut hi = 255usize;
    for (i, &n) in hist.iter().enumerate().rev() {
        seen += u64::from(n);
        if seen > cut {
            hi = i;
            break;
        }
    }
    if hi <= lo || (hi - lo) * 3 < 256 || (lo <= 2 && hi >= 253) {
        return None;
    }
    const STRENGTH: f32 = 0.7;
    let round = |v: f32| (v * 1000.0).round() / 1000.0;
    let black = round(STRENGTH * lo as f32 / 255.0);
    let white = round(1.0 - STRENGTH * (255 - hi) as f32 / 255.0);
    (black > 0.0 || white < 1.0).then_some(Levels { black, white })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey_ramp() -> RgbaImage {
        let rgba: Vec<u8> = (0..=255u8).flat_map(|v| [v, v, v, 255]).collect();
        RgbaImage::new(256, 1, rgba).unwrap()
    }

    fn applied(a: Adjustments, px: [u8; 4]) -> [u8; 4] {
        let mut img = RgbaImage::new(1, 1, px.to_vec()).unwrap();
        a.apply_tones(&mut img.rgba);
        img.pixel(0, 0)
    }

    #[test]
    fn nothing_changes_at_zero() {
        let mut img = grey_ramp();
        let before = img.clone();
        Adjustments::default().apply(&mut img);
        assert_eq!(img, before);
        assert!(Adjustments::default().is_identity());
        assert!(!Adjustments::default().with(Slider::Tint, 1.0).is_identity());
    }

    #[test]
    fn golden_values() {
        let e = Adjustments::default().with(Slider::Exposure, 100.0);
        // 2^1.5 in linear light: mid grey 128 (0.2159 linear) becomes 0.6105 linear, 205.
        assert_eq!(applied(e, [128, 128, 128, 255]), [205, 205, 205, 255]);
        assert_eq!(applied(e, [250, 250, 250, 77]), [255, 255, 255, 77]);
        let c = Adjustments::default().with(Slider::Contrast, 100.0);
        // 0.5 + (64/255 - 0.5) * 1.7 = 0.0767 -> 20
        assert_eq!(applied(c, [64, 64, 64, 255]), [20, 20, 20, 255]);
        let s = Adjustments::default().with(Slider::Saturation, -100.0);
        // Fully desaturated to the luma: 0.2126 * 200/255 = 0.1667 -> 43
        assert_eq!(applied(s, [200, 0, 0, 255]), [43, 43, 43, 255]);
        let warm = Adjustments::default().with(Slider::Temperature, 100.0);
        let p = applied(warm, [128, 128, 128, 255]);
        assert!(p[0] > 128 && p[1] == 128 && p[2] < 128, "{p:?}");
        let tint = Adjustments::default().with(Slider::Tint, 100.0);
        let p = applied(tint, [128, 128, 128, 255]);
        assert!(p[0] == 128 && p[1] < 128 && p[2] == 128, "{p:?}");
    }

    #[test]
    fn shadows_and_highlights_leave_black_and_white() {
        let a = Adjustments::default()
            .with(Slider::Shadows, 100.0)
            .with(Slider::Highlights, -100.0);
        assert_eq!(applied(a, [0, 0, 0, 255]), [0, 0, 0, 255]);
        assert_eq!(applied(a, [255, 255, 255, 255]), [255, 255, 255, 255]);
        // A dark tone is lifted, a bright one pulled down.
        assert!(applied(a, [60, 60, 60, 255])[0] > 60);
        assert!(applied(a, [200, 200, 200, 255])[0] < 200);
    }

    #[test]
    fn vibrance_spares_what_is_vivid() {
        let v = Adjustments::default().with(Slider::Vibrance, 100.0);
        let s = Adjustments::default().with(Slider::Saturation, 100.0);
        let dull = [140, 120, 110, 255];
        let vivid = [250, 20, 20, 255];
        let gain = |a, px: [u8; 4]| {
            let o = applied(a, px);
            i32::from(o[0]) - i32::from(o[2]) - (i32::from(px[0]) - i32::from(px[2]))
        };
        assert!(gain(v, dull) > 0);
        // On a vivid colour vibrance adds less than saturation does.
        assert!(gain(v, vivid) <= gain(s, vivid));
    }

    #[test]
    fn levels_stretch_the_tones() {
        let a = Adjustments {
            levels: Some(Levels {
                black: 0.2,
                white: 0.8,
            }),
            ..Adjustments::default()
        };
        assert_eq!(applied(a, [51, 51, 51, 255]), [0, 0, 0, 255]);
        assert_eq!(applied(a, [204, 204, 204, 255]), [255, 255, 255, 255]);
        assert_eq!(applied(a, [128, 128, 128, 255])[0], 128);
    }

    #[test]
    fn auto_levels_are_gentle_and_skip_full_pictures() {
        let mut hist = [0u32; 256];
        hist[60..=180].fill(100);
        let l = auto_levels(&hist).unwrap();
        assert!((l.black - 0.7 * 60.0 / 255.0).abs() < 1e-3, "{l:?}");
        assert!((l.white - (1.0 - 0.7 * 75.0 / 255.0)).abs() < 1e-3, "{l:?}");
        // The full range: nothing to do.
        let full = [10u32; 256];
        assert_eq!(auto_levels(&full), None);
        // One tone: left alone.
        let mut one = [0u32; 256];
        one[90] = 1000;
        assert_eq!(auto_levels(&one), None);
        assert_eq!(auto_levels(&[0; 256]), None);
    }

    #[test]
    fn the_histogram_counts_opaque_pixels_by_luma() {
        let rgba = [255, 255, 255, 255, 0, 0, 0, 255, 9, 9, 9, 0];
        let h = luma_histogram(&rgba);
        assert_eq!((h[255], h[0], h[9]), (1, 1, 0));
    }

    #[test]
    fn sharpness_keeps_flat_areas_and_softens_below_zero() {
        let mut flat = RgbaImage::new(5, 5, [80u8, 90, 100, 255].repeat(25)).unwrap();
        let before = flat.clone();
        Adjustments::default()
            .with(Slider::Sharpness, 100.0)
            .apply(&mut flat);
        assert_eq!(flat, before);
        // An edge: sharpening widens the step, softening narrows it.
        let edge = || {
            let rgba: Vec<u8> = (0..6u32)
                .flat_map(|x| {
                    if x < 3 {
                        [50u8, 50, 50, 255]
                    } else {
                        [150, 150, 150, 255]
                    }
                })
                .collect();
            RgbaImage::new(6, 1, rgba).unwrap()
        };
        let mut sharp = edge();
        Adjustments::default()
            .with(Slider::Sharpness, 100.0)
            .apply(&mut sharp);
        assert!(sharp.pixel(2, 0)[0] < 50 && sharp.pixel(3, 0)[0] > 150);
        let mut soft = edge();
        Adjustments::default()
            .with(Slider::Sharpness, -100.0)
            .apply(&mut soft);
        assert!(soft.pixel(2, 0)[0] > 50 && soft.pixel(3, 0)[0] < 150);
        assert_eq!(soft.pixel(0, 0)[3], 255);
    }

    #[test]
    fn transfer_functions_round_trip() {
        for i in 0..=255u8 {
            let c = f32::from(i) / 255.0;
            assert_eq!(to_byte(linear_to_srgb(srgb_to_linear(c))), i);
        }
    }

    #[test]
    fn sliders_clamp_and_round() {
        let a = Adjustments::default().with(Slider::Contrast, 250.4);
        assert_eq!(a.contrast, 100.0);
        assert_eq!(Adjustments::default().with(Slider::Tint, -3.6).tint, -4.0);
        assert_eq!(
            Adjustments::default().with(Slider::Tint, f32::NAN).tint,
            0.0
        );
        assert_eq!(Slider::from_index(8), Some(Slider::Sharpness));
        assert_eq!(Slider::from_index(9), None);
    }
}
