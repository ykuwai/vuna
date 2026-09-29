//! Ambient mode: a soft glow of the picture's colors in the letterbox bars, like YouTube's.
//!
//! The picture is averaged down to [`GRID`] pixels on the GPU (`VideoSurface::sample`, a few
//! times a second and only while there are bars to light). Here that tiny grid is blurred a
//! little more, its colors lifted, and a few times per new sample eased into the one shown, so
//! the glow drifts with the picture instead of flickering. What Slint gets is a small image
//! (`SHOWN`), smooth enough that stretching it over the bars shows no blocks.

use slint::ComponentHandle;
use std::time::{Duration, Instant};

/// Size of the averaged picture read back from the GPU.
pub const GRID: (u32, u32) = (32, 18);
/// Size of the image handed to Slint (smooth interpolation of the grid).
const SHOWN: (u32, u32) = (96, 54);
/// How often the picture is sampled.
const EVERY: Duration = Duration::from_millis(250);
/// How long the glow takes to ease from one sample to the next. Longer than `EVERY`, so it
/// never settles between samples and the color keeps moving.
const EASE: Duration = Duration::from_millis(900);
/// Rebuilding the image more often than this is invisible.
const REBUILD: Duration = Duration::from_millis(33);
/// Bars thinner than this (physical pixels) are not worth lighting.
const MIN_BAR: f32 = 6.0;

type Grid = Vec<[f32; 3]>;

#[derive(Default)]
pub struct Ambient {
    /// Whether the last frame was eligible (on, windowed, bars present): a sample is taken
    /// right away when this becomes true, not after the next tick.
    armed: bool,
    last_sample: Option<Instant>,
    from: Grid,
    to: Grid,
    started: Option<Instant>,
    last_build: Option<Instant>,
    /// The aspect last told to Slint (bits), to set the property only when it changes.
    pub told_aspect: u32,
    /// Called to draw again when a sample is due but the picture is not being redrawn (paused).
    pub retry: slint::Timer,
    stats: Stats,
}

#[derive(Default)]
struct Stats {
    n: u32,
    gpu: Duration,
    cpu: Duration,
}

/// Where the picture sits in a `width`×`height` area (physical pixels): mpv fits it with its
/// aspect kept and centers it. `None` when it fills the area (no bars to light).
pub fn picture_rect(aspect: f32, width: u32, height: u32) -> Option<(u32, u32, u32, u32)> {
    if !(aspect.is_finite() && aspect > 0.0) || width == 0 || height == 0 {
        return None;
    }
    let (w, h) = (width as f32, height as f32);
    let pw = w.min(h * aspect);
    let ph = h.min(w / aspect);
    if w - pw < MIN_BAR && h - ph < MIN_BAR {
        return None;
    }
    // A little inside the picture: rounding at its edge must not bring black in.
    let inset_x = (pw * 0.02).ceil();
    let inset_y = (ph * 0.02).ceil();
    let x = ((w - pw) / 2.0).round() + inset_x;
    let y = ((h - ph) / 2.0).round() + inset_y;
    let sw = (pw.round() - 2.0 * inset_x).max(1.0);
    let sh = (ph.round() - 2.0 * inset_y).max(1.0);
    Some((x as u32, y as u32, sw as u32, sh as u32))
}

impl Ambient {
    /// Runs once per frame right after mpv drew into `surface` (`area` physical pixels of it are
    /// the picture area). Samples when due, keeps Slint's image and picture aspect up to date.
    pub fn frame(
        &mut self,
        surface: &mut crate::surface::VideoSurface,
        ui: &crate::AppWindow,
        weak: &slint::Weak<crate::AppWindow>,
        aspect: Option<f32>,
        area: (u32, u32),
    ) {
        let rect = aspect
            .filter(|_| ui.get_ambient_mode() && !ui.get_fullscreen() && surface.can_sample())
            .and_then(|a| picture_rect(a, area.0, area.1));
        // Slint draws the bars from the aspect (0 = none); it changes rarely.
        let told = if rect.is_some() {
            aspect.unwrap_or(0.0)
        } else {
            0.0
        };
        if told.to_bits() != self.told_aspect {
            self.told_aspect = told.to_bits();
            let weak = weak.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_ambient_aspect(told);
                }
            });
        }
        if let Some(rect) = rect
            && self.due(true, weak)
        {
            let t0 = Instant::now();
            if let Some(rgba) = surface.sample(rect, GRID) {
                self.push(&rgba, t0.elapsed());
            }
        } else if rect.is_none() {
            self.due(false, weak);
        }
        if let Some(image) = self.image() {
            let weak = weak.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_ambient_frame(image);
                }
            });
        }
        if self.easing() {
            // Keep drawing while the glow drifts, even if the picture stands still (paused).
            ui.window().request_redraw();
        }
    }

    /// Called every frame with whether the glow is wanted now. Returns true if the picture
    /// should be sampled this frame.
    pub fn due(&mut self, eligible: bool, window: &slint::Weak<crate::AppWindow>) -> bool {
        if !eligible {
            self.armed = false;
            self.retry.stop();
            return false;
        }
        let now = Instant::now();
        let wait = match self.last_sample {
            Some(t) if self.armed => EVERY.saturating_sub(now.duration_since(t)),
            _ => Duration::ZERO,
        };
        self.armed = true;
        if wait.is_zero() {
            return true;
        }
        // Not yet: make sure a frame comes when it is, even if the picture stands still.
        if !self.retry.running() {
            let window = window.clone();
            self.retry
                .start(slint::TimerMode::SingleShot, wait, move || {
                    if let Some(ui) = window.upgrade() {
                        ui.window().request_redraw();
                    }
                });
        }
        false
    }

    /// Takes a fresh `GRID` of RGBA pixels (`gpu` is how long reading them took).
    pub fn push(&mut self, rgba: &[u8], gpu: Duration) {
        let t0 = Instant::now();
        let mut grid: Grid = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| [p[0] as f32, p[1] as f32, p[2] as f32])
            .collect();
        if grid.len() != (GRID.0 * GRID.1) as usize {
            return;
        }
        // Blur more than the average already did, then lift the colors: a glow is livelier
        // than the picture's mean (which tends toward gray).
        blur(&mut grid);
        blur(&mut grid);
        for c in &mut grid {
            *c = lift(*c);
        }
        // Ease from what is showing now, so a sample that arrives mid-ease does not jump.
        let now = Instant::now();
        self.from = if self.to.is_empty() {
            grid.clone()
        } else {
            self.current(now)
        };
        self.to = grid;
        self.started = Some(now);
        self.last_sample = Some(now);
        self.last_build = None;
        self.stats.n += 1;
        self.stats.gpu += gpu;
        self.stats.cpu += t0.elapsed();
        if self.stats.n == 40 {
            let n = self.stats.n;
            tracing::debug!(
                "ambient: {:.3} ms GPU sample and read-back, {:.3} ms blur and lift, per sample (mean of {n})",
                self.stats.gpu.as_secs_f64() * 1000.0 / f64::from(n),
                self.stats.cpu.as_secs_f64() * 1000.0 / f64::from(n),
            );
            self.stats = Stats::default();
        }
    }

    /// Whether the shown image still has to move (another frame is wanted).
    pub fn easing(&self) -> bool {
        self.started.is_some_and(|s| s.elapsed() < EASE)
    }

    /// The image to show now, if it changed enough to be worth rebuilding.
    pub fn image(&mut self) -> Option<slint::Image> {
        let now = Instant::now();
        let started = self.started?;
        if self
            .last_build
            .is_some_and(|b| now.duration_since(b) < REBUILD)
        {
            return None;
        }
        let settled = now.duration_since(started) >= EASE;
        // The final frame of an ease is built once, then nothing until the next sample.
        if settled && self.last_build.is_some_and(|b| b >= started + EASE) {
            return None;
        }
        self.last_build = Some(now);
        let t0 = Instant::now();
        let grid = self.current(now);
        let image = upsample(&grid);
        self.stats.cpu += t0.elapsed();
        Some(image)
    }

    fn current(&self, now: Instant) -> Grid {
        let t = self
            .started
            .map(|s| (now.duration_since(s).as_secs_f32() / EASE.as_secs_f32()).clamp(0.0, 1.0))
            .unwrap_or(1.0);
        let t = t * t * (3.0 - 2.0 * t);
        self.from
            .iter()
            .zip(&self.to)
            .map(|(a, b)| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t))
            .collect()
    }
}

/// 3×3 box blur with the edge pixels repeated.
fn blur(g: &mut Grid) {
    let (w, h) = (GRID.0 as i32, GRID.1 as i32);
    let src = g.clone();
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0.0f32; 3];
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let p = src[((y + dy).clamp(0, h - 1) * w + (x + dx).clamp(0, w - 1)) as usize];
                    for i in 0..3 {
                        sum[i] += p[i];
                    }
                }
            }
            g[(y * w + x) as usize] = sum.map(|v| v / 9.0);
        }
    }
}

/// More saturation, a little more light.
fn lift(c: [f32; 3]) -> [f32; 3] {
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    c.map(|v| ((luma + (v - luma) * 1.45) * 1.12).clamp(0.0, 255.0))
}

/// The grid as a `SHOWN` image, interpolated with a smoothstep between its pixels so that
/// there are no creases (plain bilinear leaves visible diamonds when stretched a lot).
fn upsample(g: &Grid) -> slint::Image {
    let (gw, gh) = (GRID.0 as i32, GRID.1 as i32);
    let mut buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(SHOWN.0, SHOWN.1);
    let px = buf.make_mut_slice();
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    for y in 0..SHOWN.1 {
        let fy = (y as f32 + 0.5) / SHOWN.1 as f32 * gh as f32 - 0.5;
        let y0 = fy.floor();
        let ty = smooth(fy - y0);
        let (ya, yb) = (
            (y0 as i32).clamp(0, gh - 1),
            (y0 as i32 + 1).clamp(0, gh - 1),
        );
        for x in 0..SHOWN.0 {
            let fx = (x as f32 + 0.5) / SHOWN.0 as f32 * gw as f32 - 0.5;
            let x0 = fx.floor();
            let tx = smooth(fx - x0);
            let (xa, xb) = (
                (x0 as i32).clamp(0, gw - 1),
                (x0 as i32 + 1).clamp(0, gw - 1),
            );
            let at = |xx: i32, yy: i32| g[(yy * gw + xx) as usize];
            let (p00, p10, p01, p11) = (at(xa, ya), at(xb, ya), at(xa, yb), at(xb, yb));
            let mut out = [0u8; 3];
            for i in 0..3 {
                let top = p00[i] + (p10[i] - p00[i]) * tx;
                let bottom = p01[i] + (p11[i] - p01[i]) * tx;
                out[i] = (top + (bottom - top) * ty).round().clamp(0.0, 255.0) as u8;
            }
            px[(y * SHOWN.0 + x) as usize] = slint::Rgba8Pixel::new(out[0], out[1], out[2], 255);
        }
    }
    slint::Image::from_rgba8(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_bars_no_rect() {
        assert_eq!(picture_rect(16.0 / 9.0, 1280, 720), None);
        assert_eq!(picture_rect(0.0, 1280, 720), None);
    }

    #[test]
    fn letterbox_rect_is_centered_and_inside() {
        // 2.35:1 in a 16:9 area: bars above and below.
        let (x, y, w, h) = picture_rect(2.35, 1280, 720).unwrap();
        assert!(x > 0 && x < 40, "x {x}");
        assert!(y > 80 && y < 130, "y {y}");
        assert!(x + w <= 1280 && y + h <= 720);
        // 4:3: bars left and right.
        let (x, y, ..) = picture_rect(4.0 / 3.0, 1280, 720).unwrap();
        assert!(x > 150 && y < 20);
    }

    #[test]
    fn smooth_image_keeps_flat_color() {
        let g: Grid = vec![[200.0, 100.0, 50.0]; (GRID.0 * GRID.1) as usize];
        let img = upsample(&g);
        let buf = img.to_rgba8().unwrap();
        assert!(
            buf.as_slice()
                .iter()
                .all(|p| p.r == 200 && p.g == 100 && p.b == 50)
        );
    }
}
