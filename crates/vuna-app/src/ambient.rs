//! Ambient mode: a soft glow of the picture's colors in the letterbox bars, like YouTube's.
//!
//! The picture is averaged down to [`GRID`] pixels on the GPU (`VideoSurface::sample`, a few
//! times a second and only while there are bars to light). Here that tiny grid is blurred a
//! little more, its colors lifted, and a few times per new sample eased into the one shown, so
//! the glow drifts with the picture instead of flickering. What Slint gets is a small image
//! (`SHOWN`), smooth enough that stretching it over the bars shows no blocks.
//!
//! The play page has the same glow behind its player instead of in bars ([`Ambient::page_frame`]):
//! the image then fades out towards its edges by itself, so the light sinks into the page.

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
    told_aspect: u32,
    /// Called to draw again when a sample is due but the picture is not being redrawn (paused).
    retry: slint::Timer,
    /// The last sample was the same as the one before: the picture stands still. The next
    /// sample then waits for the picture to be drawn again by itself, so a paused video does
    /// not keep the window drawing.
    still: bool,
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
        match rect {
            Some(rect) => {
                if self.due(weak)
                    && let Some(rgba) = surface.sample(rect, GRID)
                {
                    self.push(&rgba);
                }
            }
            None => self.disarm(),
        }
        if let Some(image) = self.image(false) {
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

    /// [`Ambient::frame`] for the video of the play page, whose glow lies on the page behind the
    /// player: the whole picture is sampled, whether it leaves bars or not.
    pub fn page_frame(
        &mut self,
        surface: &mut crate::surface::VideoSurface,
        ui: &crate::AppWindow,
        weak: &slint::Weak<crate::AppWindow>,
        aspect: Option<f32>,
        area: (u32, u32),
    ) {
        let view = ui.global::<crate::PageGlow>();
        let wanted = ui.get_ambient_mode()
            && !ui.get_fullscreen()
            && view.get_wanted()
            && surface.can_sample()
            && area.0 >= GRID.0
            && area.1 >= GRID.1;
        if !wanted {
            self.disarm();
            return;
        }
        let rect = aspect
            .and_then(|a| picture_rect(a, area.0, area.1))
            .unwrap_or((0, 0, area.0, area.1));
        if self.due(weak)
            && let Some(rgba) = surface.sample(rect, GRID)
        {
            self.push(&rgba);
        }
        if let Some(image) = self.image(true) {
            let weak = weak.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<crate::PageGlow>().set_frame(image);
                }
            });
        }
        if self.easing() {
            ui.window().request_redraw();
        }
    }

    /// The glow is not wanted now (off, full screen, no bars): the next time it is, a sample
    /// is taken right away.
    fn disarm(&mut self) {
        self.armed = false;
        self.still = false;
        self.retry.stop();
    }

    /// Called every frame the glow is wanted. Returns true if the picture should be sampled
    /// this frame.
    fn due(&mut self, window: &slint::Weak<crate::AppWindow>) -> bool {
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
        if !self.still && !self.retry.running() {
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

    /// Takes a fresh `GRID` of RGBA pixels.
    fn push(&mut self, rgba: &[u8]) {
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
        self.still = self.to.len() == grid.len()
            && self
                .to
                .iter()
                .zip(&grid)
                .all(|(a, b)| (0..3).all(|i| (a[i] - b[i]).abs() < 1.0));
        if self.still {
            self.last_sample = Some(Instant::now());
            return;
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
    }

    /// Whether the shown image still has to move (another frame is wanted).
    fn easing(&self) -> bool {
        self.started.is_some_and(|s| s.elapsed() < EASE)
    }

    /// The image to show now, if it changed enough to be worth rebuilding.
    /// With `fading` it is the one behind the play page's player.
    fn image(&mut self, fading: bool) -> Option<slint::Image> {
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
        Some(upsample(&self.current(now), fading))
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
/// there are no creases (plain bilinear leaves visible diamonds when stretched a lot). With
/// `fading` it goes from full in the middle to nothing at its edges.
fn upsample(g: &Grid, fading: bool) -> slint::Image {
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
            let alpha = if fading {
                // Full until a little past the middle, then gone at the edge.
                let from_edge = |at: u32, of: u32| {
                    let t = (at as f32 + 0.5) / of as f32;
                    smooth((t.min(1.0 - t) / 0.34).min(1.0))
                };
                (255.0 * from_edge(x, SHOWN.0) * from_edge(y, SHOWN.1)).round() as u8
            } else {
                255
            };
            px[(y * SHOWN.0 + x) as usize] = slint::Rgba8Pixel::new(out[0], out[1], out[2], alpha);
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
        let img = upsample(&g, false);
        let buf = img.to_rgba8().unwrap();
        assert!(
            buf.as_slice()
                .iter()
                .all(|p| p.r == 200 && p.g == 100 && p.b == 50)
        );
    }

    #[test]
    fn the_page_glow_is_full_in_the_middle_and_gone_at_the_edges() {
        let g: Grid = vec![[200.0, 100.0, 50.0]; (GRID.0 * GRID.1) as usize];
        let buf = upsample(&g, true).to_rgba8().unwrap();
        let at = |x: u32, y: u32| buf.as_slice()[(y * SHOWN.0 + x) as usize].a;
        assert_eq!(at(SHOWN.0 / 2, SHOWN.1 / 2), 255);
        for (x, y) in [(0, 27), (95, 27), (48, 0), (48, 53)] {
            assert!(at(x, y) < 4, "{x},{y}: {}", at(x, y));
        }
    }

    #[test]
    fn a_picture_that_stands_still_stops_the_drift() {
        let mut a = Ambient::default();
        let picture = vec![120u8; (GRID.0 * GRID.1 * 4) as usize];
        a.push(&picture);
        assert!(!a.still);
        a.push(&picture);
        assert!(a.still);
        a.push(&vec![60u8; picture.len()]);
        assert!(!a.still);
    }
}
