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

    #[test]
    fn a_fan_out_of_one_is_the_input_itself() {
        let mut g = String::new();
        assert_eq!(fan_out(&mut g, "asplit", "0:1", 1, "o"), ["0:1"]);
        assert!(g.is_empty());
        assert_eq!(fan_out(&mut g, "asplit", "0:1", 2, "o"), ["o0", "o1"]);
        assert_eq!(g, "[0:1]asplit=2[o0][o1];");
    }
}
