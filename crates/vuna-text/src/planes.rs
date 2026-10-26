//! Planes of coverage (one number from 0 to 1 per pixel) and the layers made of them: the
//! letters, a line around them (a distance from the letters), a blurred shadow, a rounded plate.
//! The layers are put over each other in a premultiplied RGBA buffer of `f32`.

/// How much of each pixel something covers.
#[derive(Clone, Debug)]
pub struct Plane {
    w: usize,
    h: usize,
    v: Vec<f32>,
}

impl Plane {
    pub fn new(w: usize, h: usize) -> Plane {
        Plane {
            w,
            h,
            v: vec![0.0; w * h],
        }
    }

    /// An 8 bit coverage image of `gw` x `gh` put with its top left corner at `left`, `top`,
    /// adding to what is there (letters that touch do not leave a seam), kept to 1.
    pub fn blit(&mut self, left: i64, top: i64, gw: usize, gh: usize, data: &[u8]) {
        for gy in 0..gh {
            let y = top + gy as i64;
            if y < 0 || y >= self.h as i64 {
                continue;
            }
            for gx in 0..gw {
                let x = left + gx as i64;
                if x < 0 || x >= self.w as i64 {
                    continue;
                }
                let a = f32::from(data[gy * gw + gx]) / 255.0;
                let d = &mut self.v[y as usize * self.w + x as usize];
                *d = (*d + a).min(1.0);
            }
        }
    }

    /// This plane moved by `dx`, `dy` pixels.
    pub fn shifted(&self, dx: i64, dy: i64) -> Plane {
        let mut out = Plane::new(self.w, self.h);
        for y in 0..self.h as i64 {
            let sy = y - dy;
            if sy < 0 || sy >= self.h as i64 {
                continue;
            }
            for x in 0..self.w as i64 {
                let sx = x - dx;
                if sx >= 0 && sx < self.w as i64 {
                    out.v[y as usize * self.w + x as usize] =
                        self.v[sy as usize * self.w + sx as usize];
                }
            }
        }
        out
    }

    /// This plane grown by `r` pixels all round (a round line, its edge anti-aliased).
    pub fn dilated(&self, r: f32) -> Plane {
        if r <= 0.0 {
            return self.clone();
        }
        let inf = 1e12f32;
        // Squared distance to the nearest pixel that is mostly covered.
        let mut d: Vec<f32> = self
            .v
            .iter()
            .map(|&c| if c >= 0.5 { 0.0 } else { inf })
            .collect();
        let mut line = vec![0f32; self.w.max(self.h)];
        let mut tmp = vec![0f32; self.w.max(self.h)];
        for x in 0..self.w {
            for y in 0..self.h {
                line[y] = d[y * self.w + x];
            }
            edt_1d(&line[..self.h], &mut tmp[..self.h]);
            for y in 0..self.h {
                d[y * self.w + x] = tmp[y];
            }
        }
        for y in 0..self.h {
            line[..self.w].copy_from_slice(&d[y * self.w..][..self.w]);
            edt_1d(&line[..self.w], &mut tmp[..self.w]);
            d[y * self.w..][..self.w].copy_from_slice(&tmp[..self.w]);
        }
        let v = self
            .v
            .iter()
            .zip(&d)
            .map(|(&c, &sq)| c.max((r + 0.5 - sq.sqrt()).clamp(0.0, 1.0)))
            .collect();
        Plane {
            v,
            ..*self_dims(self)
        }
    }

    /// Blurred with a soft edge about `radius` pixels wide (three box blurs, close to a gauss).
    pub fn blur(&mut self, radius: f32) {
        if radius < 0.5 {
            return;
        }
        let b = ((radius * 0.6).round() as usize).max(1);
        for _ in 0..3 {
            box_blur_rows(&mut self.v, self.w, self.h, b);
            transpose(&mut self.v, self.w, self.h);
            box_blur_rows(&mut self.v, self.h, self.w, b);
            transpose(&mut self.v, self.h, self.w);
        }
    }

    /// The plane in `rgba` put over `out` (premultiplied RGBA, four numbers a pixel).
    pub fn paint(&self, out: &mut [f32], rgba: [u8; 4]) {
        let k = f32::from(rgba[3]) / 255.0;
        let c = [
            f32::from(rgba[0]) / 255.0,
            f32::from(rgba[1]) / 255.0,
            f32::from(rgba[2]) / 255.0,
        ];
        for (i, &cov) in self.v.iter().enumerate() {
            let a = cov * k;
            if a <= 0.0 {
                continue;
            }
            let d = &mut out[i * 4..][..4];
            for j in 0..3 {
                d[j] = c[j] * a + d[j] * (1.0 - a);
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    }
}

/// `p`'s sizes with no values (for building a plane of the same size).
fn self_dims(p: &Plane) -> &Plane {
    p
}

/// The squared distance transform of a line (Felzenszwalb and Huttenlocher): `f` holds 0 where a
/// pixel is inside and a huge number elsewhere; `out[q]` is the squared distance to the nearest
/// inside pixel.
fn edt_1d(f: &[f32], out: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut v = vec![0usize; n];
    let mut z = vec![0f32; n + 1];
    let mut k = 0usize;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        loop {
            let p = v[k];
            let s =
                ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q as f32 - p as f32));
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s <= z[k] {
                // k == 0: the new parabola is below the first everywhere.
                v[0] = q;
                z[0] = f32::NEG_INFINITY;
                z[1] = f32::INFINITY;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f32::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, o) in out.iter_mut().enumerate().take(n) {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let d = q as f32 - v[k] as f32;
        *o = d * d + f[v[k]];
    }
}

/// Each row of `v` (`w` wide, `h` rows) blurred by a box of `2 * b + 1`, what is beyond the
/// ends counting as nothing.
fn box_blur_rows(v: &mut [f32], w: usize, h: usize, b: usize) {
    let scale = 1.0 / (2 * b + 1) as f32;
    let mut row = vec![0f32; w];
    for y in 0..h {
        let line = &mut v[y * w..][..w];
        let mut sum: f32 = line.iter().take(b + 1).sum();
        for x in 0..w {
            row[x] = sum * scale;
            let add = x + b + 1;
            if add < w {
                sum += line[add];
            }
            if x >= b {
                sum -= line[x - b];
            }
        }
        line.copy_from_slice(&row);
    }
}

/// `v` as `w` x `h` made `h` x `w` (rows and columns swapped).
fn transpose(v: &mut Vec<f32>, w: usize, h: usize) {
    let mut t = vec![0f32; v.len()];
    for y in 0..h {
        for x in 0..w {
            t[x * h + y] = v[y * w + x];
        }
    }
    *v = t;
}

/// A plate (a rectangle with rounded corners, an anti-aliased edge) in `rgba`, put on `out`:
/// `(x0, y0, x1, y1)` are its corners, `r` the corners' radius.
pub fn rounded_plate(
    out: &mut [f32],
    (w, h): (usize, usize),
    (x0, y0, x1, y1): (f32, f32, f32, f32),
    r: f32,
    rgba: [u8; 4],
) {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hw, hh) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    let r = r.min(hw).min(hh).max(0.0);
    let k = f32::from(rgba[3]) / 255.0;
    for y in 0..h {
        for x in 0..w {
            let (px, py) = ((x as f32 + 0.5 - cx).abs(), (y as f32 + 0.5 - cy).abs());
            let (qx, qy) = (px - hw + r, py - hh + r);
            let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            let a = (0.5 - dist).clamp(0.0, 1.0) * k;
            if a <= 0.0 {
                continue;
            }
            let d = &mut out[(y * w + x) * 4..][..4];
            for j in 0..3 {
                d[j] = f32::from(rgba[j]) / 255.0 * a + d[j] * (1.0 - a);
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    }
}

/// `over` (premultiplied) put on `out`.
pub fn over_premultiplied(out: &mut [f32], over: &[f32]) {
    for (o, s) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(over.as_chunks::<4>().0)
    {
        let a = s[3];
        if a <= 0.0 {
            continue;
        }
        for j in 0..4 {
            o[j] = s[j] + o[j] * (1.0 - a);
        }
    }
}

/// Premultiplied `f32` pixels as straight 8 bit RGBA.
pub fn to_straight(p: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(p.len());
    for px in p.as_chunks::<4>().0 {
        let a = px[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        for &c in &px[..3] {
            out.push(((c / a).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
        out.push((a * 255.0).round() as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dilated_dot_is_a_disc() {
        let mut p = Plane::new(41, 41);
        p.blit(20, 20, 1, 1, &[255]);
        let d = p.dilated(8.0);
        let at = |x: usize, y: usize| d.v[y * 41 + x];
        assert_eq!(at(20, 20), 1.0);
        assert!(at(27, 20) > 0.9, "inside the radius");
        assert!(at(20, 13) > 0.9);
        assert!(at(30, 20) < 0.01, "outside it");
        assert!(at(26, 26) < 0.5, "a disc, not a square: {}", at(26, 26));
        assert!(at(25, 25) > 0.9);
    }

    #[test]
    fn a_blurred_plane_keeps_its_weight_and_softens() {
        let mut p = Plane::new(60, 60);
        p.blit(25, 25, 10, 10, &[255; 100]);
        let before: f32 = p.v.iter().sum();
        p.blur(6.0);
        let after: f32 = p.v.iter().sum();
        assert!((after - before).abs() / before < 0.02, "{before} {after}");
        assert!(
            p.v[30 * 60 + 30] < 1.0 && p.v[30 * 60 + 22] > 0.0,
            "soft edges"
        );
    }

    #[test]
    fn layers_go_over_each_other_and_come_out_straight() {
        let mut out = vec![0f32; 4];
        let mut full = Plane::new(1, 1);
        full.blit(0, 0, 1, 1, &[255]);
        full.paint(&mut out, [0, 0, 255, 128]);
        assert!((out[3] - 128.0 / 255.0).abs() < 1e-3);
        let mut top = Plane::new(1, 1);
        top.blit(0, 0, 1, 1, &[255]);
        top.paint(&mut out, [255, 0, 0, 255]);
        assert_eq!(to_straight(&out), vec![255, 0, 0, 255]);
        // Half covered white is straight white at half alpha.
        let mut half = vec![0f32; 4];
        let mut p = Plane::new(1, 1);
        p.blit(0, 0, 1, 1, &[128]);
        p.paint(&mut half, [255, 255, 255, 255]);
        let s = to_straight(&half);
        assert_eq!(&s[..3], &[255, 255, 255]);
        assert!((127..=129).contains(&s[3]));
    }

    #[test]
    fn a_plate_has_round_corners() {
        let mut out = vec![0f32; 40 * 20 * 4];
        rounded_plate(
            &mut out,
            (40, 20),
            (2.0, 2.0, 38.0, 18.0),
            6.0,
            [255, 0, 0, 255],
        );
        let a = |x: usize, y: usize| out[(y * 40 + x) * 4 + 3];
        assert_eq!(a(20, 10), 1.0);
        assert_eq!(a(2, 2), 0.0, "the corner is cut");
        assert!(a(8, 3) > 0.9, "the straight edge");
        assert_eq!(a(0, 10), 0.0, "outside");
    }
}
