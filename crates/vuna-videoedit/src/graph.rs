//! Small pieces of ffmpeg filter graph text shared by the masks, the overlays, the sound's mix
//! and the export's command lines.

use std::fmt::Write as _;

/// A frame's time comes rounded from its ticks: something shown in `[start, end)` media seconds
/// is drawn on the frames whose time is at or after `start - SLACK` and before `end - SLACK`.
/// The filters and the planner (which frames it may copy untouched) use this one value.
pub(crate) const SLACK: f64 = 0.0005;

/// A number for a filter argument: no exponent, a few decimals.
pub(crate) fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" || s.is_empty() {
        "0".into()
    } else {
        s.into()
    }
}

/// A value that moves along keyframes, as an expression of the media time held in `ld(0)`:
/// `(t, value)` pairs sorted by time, a straight line between two (before the first the first,
/// after the last the last).
///
/// The stretches are picked by a balanced tree of `if(lte(ld(0),t),..,..)`, so the nesting grows
/// with the logarithm of the keyframes: ffmpeg's expression parser gives up at about a hundred
/// levels, which a chain of one `if` per keyframe reached.
pub(crate) fn piecewise(points: &[(f64, f64)]) -> String {
    let Some(&(_, first)) = points.first() else {
        return "0".into();
    };
    if points.iter().all(|p| (p.1 - first).abs() < 1e-6) {
        return num(first);
    }
    let mut out = String::new();
    stretches(&mut out, points, 0, points.len() - 1);
    out
}

/// The stretches `lo..hi` (stretch `i` from point `i` to point `i + 1`) into `out`.
fn stretches(out: &mut String, points: &[(f64, f64)], lo: usize, hi: usize) {
    if hi - lo == 1 {
        let ((t0, v0), (t1, v1)) = (points[lo], points[hi]);
        let _ = write!(
            out,
            "{}+({})*clip((ld(0)-{})/{},0,1)",
            num(v0),
            num(v1 - v0),
            num(t0),
            num((t1 - t0).max(1e-6))
        );
        return;
    }
    let mid = lo + (hi - lo) / 2;
    let _ = write!(out, "if(lte(ld(0),{}),", num(points[mid].0));
    stretches(out, points, lo, mid);
    out.push(',');
    stretches(out, points, mid, hi);
    out.push(')');
}

/// The `enable` expression for the frames shown in `[start, end)` media seconds, the filter's
/// `t` being media seconds minus `offset`.
pub(crate) fn enable(start: f64, end: f64, offset: f64) -> String {
    format!(
        "gte(t,{})*lt(t,{})",
        num(start - offset - SLACK),
        num(end - offset - SLACK)
    )
}

/// Keeps the frames (or, `audio`, the samples) between the source times `start` and `end`
/// (seconds) and starts their time at 0.
pub(crate) fn trim(audio: bool, start: f64, end: f64) -> String {
    let a = if audio { "a" } else { "" };
    format!("{a}trim=start={start:.6}:end={end:.6},{a}setpts=PTS-STARTPTS")
}

/// Sound whose timestamps are the source's own (`-copyts`) put on the media timeline from `start`
/// seconds: media time 0 at the asked start (not at the first sample's own time), the gap before
/// a sound that starts late filled with silence.
pub(crate) fn audio_from(start: f64) -> String {
    format!("asetpts=PTS-{start:.6}/TB,aresample=async=1:min_hard_comp=0.001:first_pts=0")
}

/// The pixel formats of a picture with an alpha drawn over 8 or 10 bit frames: the opaque
/// picture, the one with an alpha, and `overlay`'s `format`.
pub(crate) fn formats(ten_bit: bool) -> (&'static str, &'static str, &'static str) {
    if ten_bit {
        ("yuv420p10le", "yuva420p10le", "yuv420p10")
    } else {
        ("yuv420p", "yuva420p", "yuv420")
    }
}

/// `[input]<filter>=n[<prefix>0][<prefix>1]...;` (`split` or `asplit`) written to `g`, and the
/// labels (without brackets) the copies are read from: just `input` when `n` is 1.
pub(crate) fn fan_out(
    g: &mut String,
    filter: &str,
    input: &str,
    n: usize,
    prefix: &str,
) -> Vec<String> {
    if n <= 1 {
        return vec![input.to_string()];
    }
    let labels: Vec<String> = (0..n).map(|k| format!("{prefix}{k}")).collect();
    let _ = write!(g, "[{input}]{filter}={n}");
    for l in &labels {
        let _ = write!(g, "[{l}]");
    }
    g.push(';');
    labels
}

/// How much of a pixel a rounded rectangle covers, as a `geq` expression (its parts are
/// expressions too): the pixel at `dx`, `dy` from the centre (absolute values), half sizes `hw`
/// and `hh`, corner radius `r` (0: square corners). The signed distance `d` from the edge (less
/// than 0 inside) gives `bias - d / aa` kept within 0 and 1: an edge anti-aliased over `aa`, as
/// far outside the shape as `bias` says (1: the whole shape is covered, the ramp outside it;
/// 0.5: the ramp centred on the edge). The masks and the overlays' corners share it.
pub fn rounded_coverage(
    dx: &str,
    dy: &str,
    hw: &str,
    hh: &str,
    r: &str,
    bias: &str,
    aa: &str,
) -> String {
    let (qx, qy) = (format!("{dx}-{hw}+{r}"), format!("{dy}-{hh}+{r}"));
    format!("clip({bias}-(hypot(max({qx},0),max({qy},0))+min(max({qx},{qy}),0)-{r})/{aa},0,1)")
}

/// [`rounded_coverage`] of an ellipse with half axes `hw` and `hh` (its distance from the edge
/// taken along the shorter axis, which is exact on the axes and close elsewhere).
pub fn ellipse_coverage(dx: &str, dy: &str, hw: &str, hh: &str, bias: &str, aa: &str) -> String {
    format!(
        "clip({bias}-(hypot({dx}/max({hw},0.001),{dy}/max({hh},0.001))-1)*min({hw},{hh})/{aa},0,1)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_moving_values() {
        assert_eq!(num(1.5), "1.5");
        assert_eq!(num(-0.0000001), "0");
        assert_eq!(num(2.0), "2");
        assert_eq!(piecewise(&[(0.0, 3.0), (5.0, 3.0)]), "3");
        assert_eq!(
            piecewise(&[(1.0, 0.0), (3.0, 10.0)]),
            "0+(10)*clip((ld(0)-1)/2,0,1)"
        );
        assert_eq!(enable(1.0, 2.0, 0.5), "gte(t,0.4995)*lt(t,1.4995)");
    }

    /// The straight line between the points at `t` (held before the first and after the last).
    fn linear(points: &[(f64, f64)], t: f64) -> f64 {
        let i = points.partition_point(|p| p.0 <= t);
        if i == 0 {
            return points[0].1;
        }
        if i == points.len() {
            return points[i - 1].1;
        }
        let ((t0, v0), (t1, v1)) = (points[i - 1], points[i]);
        v0 + (v1 - v0) * (t - t0) / (t1 - t0)
    }

    /// The nesting of `if(` in an expression.
    fn depth(e: &str) -> usize {
        let (mut d, mut max) = (0usize, 0usize);
        for (i, c) in e.char_indices() {
            match c {
                '(' if e[..i].ends_with("if") => {
                    d += 1;
                    max = max.max(d);
                }
                '(' => d += 1,
                ')' => d -= 1,
                _ => {}
            }
        }
        max
    }

    /// 150 and 1000 points (a chain of one nested `if` per point failed in ffmpeg's parser from
    /// about a hundred): the tree is shallow, ffmpeg takes it and it follows the straight lines.
    #[test]
    fn many_points_are_a_shallow_expression_ffmpeg_takes() {
        for n in [3usize, 150, 1000] {
            let points: Vec<(f64, f64)> = (0..n)
                .map(|k| {
                    let t = 0.5 + 9.0 * k as f64 / (n - 1) as f64;
                    (t, 128.0 + 100.0 * (t * 1.7).sin())
                })
                .collect();
            let e = piecewise(&points);
            assert!(depth(&e) <= 12, "{n}: depth {}", depth(&e));
            for k in 0..=110 {
                let t = f64::from(k) * 0.1;
                let got = eval(&e, t);
                assert!((got - linear(&points, t)).abs() < 1e-3, "{n} at {t}: {got}");
            }
            let Ok(ff) = crate::Ffmpeg::locate(None) else {
                vuna_core::tools_missing("no ffmpeg");
                continue;
            };
            let out = std::process::Command::new(&ff.ffmpeg)
                .args([
                    "-hide_banner",
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                ])
                .arg("color=c=black:s=2x2:r=10:d=11,format=gray")
                .arg("-vf")
                .arg(format!("geq=lum='st(0,T);{e}'"))
                .args(["-f", "rawvideo", "-"])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{n}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(out.stdout.len(), 110 * 4, "{n}");
            for (k, px) in out.stdout.chunks(4).enumerate() {
                let want = linear(&points, k as f64 * 0.1);
                assert!(
                    (f64::from(px[0]) - want).abs() <= 1.0,
                    "{n} at frame {k}: {} for {want}",
                    px[0]
                );
            }
        }
    }

    /// Evaluates the expressions [`piecewise`] makes (`if`, `lte`, `clip`, `ld(0)`, numbers,
    /// `+ - * /`, parentheses) at `ld(0) = t`.
    fn eval(e: &str, t: f64) -> f64 {
        struct P<'a> {
            s: &'a [u8],
            i: usize,
            t: f64,
        }
        impl P<'_> {
            fn eat(&mut self, w: &str) -> bool {
                if self.s[self.i..].starts_with(w.as_bytes()) {
                    self.i += w.len();
                    true
                } else {
                    false
                }
            }
            fn sum(&mut self) -> f64 {
                let mut v = self.product();
                loop {
                    if self.eat("+") {
                        v += self.product();
                    } else if self.eat("-") {
                        v -= self.product();
                    } else {
                        return v;
                    }
                }
            }
            fn product(&mut self) -> f64 {
                let mut v = self.atom();
                loop {
                    if self.eat("*") {
                        v *= self.atom();
                    } else if self.eat("/") {
                        v /= self.atom();
                    } else {
                        return v;
                    }
                }
            }
            fn args(&mut self) -> Vec<f64> {
                let mut a = vec![self.sum()];
                while self.eat(",") {
                    a.push(self.sum());
                }
                assert!(self.eat(")"));
                a
            }
            fn atom(&mut self) -> f64 {
                if self.eat("-") {
                    return -self.atom();
                }
                if self.eat("ld(0)") {
                    return self.t;
                }
                if self.eat("if(") {
                    let a = self.args();
                    return if a[0] != 0.0 { a[1] } else { a[2] };
                }
                if self.eat("lte(") {
                    let a = self.args();
                    return f64::from(u8::from(a[0] <= a[1]));
                }
                if self.eat("clip(") {
                    let a = self.args();
                    return a[0].clamp(a[1], a[2]);
                }
                if self.eat("(") {
                    let v = self.sum();
                    assert!(self.eat(")"));
                    return v;
                }
                let start = self.i;
                while self.i < self.s.len()
                    && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.')
                {
                    self.i += 1;
                }
                std::str::from_utf8(&self.s[start..self.i])
                    .unwrap()
                    .parse()
                    .unwrap()
            }
        }
        let mut p = P {
            s: e.as_bytes(),
            i: 0,
            t,
        };
        let v = p.sum();
        assert_eq!(p.i, e.len(), "all of it read");
        v
    }

    #[test]
    fn a_fan_out_of_one_is_the_input_itself() {
        let mut g = String::new();
        assert_eq!(fan_out(&mut g, "asplit", "0:1", 1, "o"), ["0:1"]);
        assert!(g.is_empty());
        assert_eq!(fan_out(&mut g, "asplit", "0:1", 2, "o"), ["o0", "o1"]);
        assert_eq!(g, "[0:1]asplit=2[o0][o1];");
    }
}
