//! Parts of the video played faster or slower in the result (a long, quiet stretch of a screen
//! recording sped up, a detail slowed down). The parts lie on the source's timeline, like the
//! masks, and never overlap. The sound is sped up with the picture and keeps its pitch.
//!
//! The result gets shorter by `length - length / factor` for each part. An edit with a speed
//! change is always made again in full (exact mode).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The slowest and the fastest a part can be played.
pub const MIN_FACTOR: f64 = 0.25;
pub const MAX_FACTOR: f64 = 8.0;
/// Shorter parts are not kept.
pub const MIN_SECS: f64 = 0.05;

/// `[start, end)` in media seconds played at `factor` times the speed (2: twice as fast).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeedRange {
    pub start: f64,
    pub end: f64,
    pub factor: f64,
}

impl SpeedRange {
    fn sane(&self) -> bool {
        self.start.is_finite()
            && self.end.is_finite()
            && self.factor.is_finite()
            && self.start >= 0.0
            && self.end - self.start >= MIN_SECS
            && (self.factor - 1.0).abs() > 1e-9
    }
}

/// A factor within range, to the hundredth.
pub fn clean_factor(f: f64) -> f64 {
    if f.is_finite() {
        (f.clamp(MIN_FACTOR, MAX_FACTOR) * 100.0).round() / 100.0
    } else {
        1.0
    }
}

/// The parts sorted, those that do nothing or are too short dropped, overlaps cut so the earlier
/// part wins, neighbours of one speed joined.
pub fn tidy(list: &[SpeedRange]) -> Vec<SpeedRange> {
    let mut v: Vec<SpeedRange> = list
        .iter()
        .map(|r| SpeedRange {
            factor: clean_factor(r.factor),
            ..*r
        })
        .filter(SpeedRange::sane)
        .collect();
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<SpeedRange> = Vec::with_capacity(v.len());
    for mut r in v {
        if let Some(last) = out.last() {
            r.start = r.start.max(last.end);
        }
        if !r.sane() {
            continue;
        }
        match out.last_mut() {
            Some(last)
                if (last.end - r.start).abs() < 1e-6 && (last.factor - r.factor).abs() < 1e-9 =>
            {
                last.end = r.end;
            }
            _ => out.push(r),
        }
    }
    out
}

/// Plays `[start, end)` at `factor` (1 puts it back to normal): what was there is replaced.
/// `false` when nothing changed.
pub fn set(list: &mut Vec<SpeedRange>, start: f64, end: f64, factor: f64) -> bool {
    if !(start.is_finite() && end.is_finite() && end > start) {
        return false;
    }
    let mut next: Vec<SpeedRange> = Vec::new();
    for r in list.iter() {
        if r.end <= start || r.start >= end {
            next.push(*r);
            continue;
        }
        if r.start < start {
            next.push(SpeedRange { end: start, ..*r });
        }
        if r.end > end {
            next.push(SpeedRange { start: end, ..*r });
        }
    }
    next.push(SpeedRange {
        start: start.max(0.0),
        end,
        factor: clean_factor(factor),
    });
    let next = tidy(&next);
    if next == *list {
        return false;
    }
    *list = next;
    true
}

/// The kept `ranges` cut at the edges of the speed parts: `(start, end, factor)` in order.
pub fn split(ranges: &[(f64, f64)], speeds: &[SpeedRange]) -> Vec<(f64, f64, f64)> {
    let mut out = Vec::new();
    for &(a, b) in ranges {
        let mut at = a;
        for s in speeds.iter().filter(|s| s.end > a && s.start < b) {
            if s.start > at + 1e-9 {
                out.push((at, s.start, 1.0));
            }
            let (x, y) = (s.start.max(at), s.end.min(b));
            if y > x + 1e-9 {
                out.push((x, y, s.factor));
                at = y;
            }
        }
        if b > at + 1e-9 {
            out.push((at, b, 1.0));
        }
    }
    out
}

/// The `atempo` filters for `factor` (each takes 0.5 to 2 at once), as a chain without a leading
/// or trailing comma; `anull` for 1.
pub fn atempo(factor: f64) -> String {
    if (factor - 1.0).abs() < 1e-9 {
        return "anull".into();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut f = factor;
    while f > 2.0 {
        parts.push("atempo=2".into());
        f /= 2.0;
    }
    while f < 0.5 {
        parts.push("atempo=0.5".into());
        f /= 0.5;
    }
    parts.push(format!("atempo={}", crate::graph::num(f)));
    parts.join(",")
}

/// The sidecar's key.
pub const KEY: &str = "speeds";

/// The parts written into `extra` (the key is left out when there are none).
pub fn write(extra: &mut Map<String, Value>, list: &[SpeedRange]) {
    if list.is_empty() {
        extra.remove(KEY);
    } else {
        extra.insert(
            KEY.to_string(),
            serde_json::to_value(list).unwrap_or(Value::Null),
        );
    }
}

/// The parts under [`KEY`], tidied (empty when absent or unreadable).
pub fn read(extra: &Map<String, Value>) -> Vec<SpeedRange> {
    extra
        .get(KEY)
        .and_then(|v| serde_json::from_value::<Vec<SpeedRange>>(v.clone()).ok())
        .map(|v| tidy(&v))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(start: f64, end: f64, factor: f64) -> SpeedRange {
        SpeedRange { start, end, factor }
    }

    #[test]
    fn setting_a_part_replaces_what_it_covers() {
        let mut l = Vec::new();
        assert!(set(&mut l, 10.0, 20.0, 2.0));
        assert!(!set(&mut l, 10.0, 20.0, 2.0), "no change");
        assert!(set(&mut l, 15.0, 25.0, 4.0));
        assert_eq!(l, vec![r(10.0, 15.0, 2.0), r(15.0, 25.0, 4.0)]);
        // The middle put back to normal splits a part in two.
        assert!(set(&mut l, 17.0, 19.0, 1.0));
        assert_eq!(
            l,
            vec![r(10.0, 15.0, 2.0), r(15.0, 17.0, 4.0), r(19.0, 25.0, 4.0)]
        );
        // Neighbours of one speed are one part.
        assert!(set(&mut l, 17.0, 19.0, 4.0));
        assert_eq!(l, vec![r(10.0, 15.0, 2.0), r(15.0, 25.0, 4.0)]);
    }

    #[test]
    fn factors_stay_in_range_and_tiny_parts_go() {
        assert_eq!(clean_factor(100.0), MAX_FACTOR);
        assert_eq!(clean_factor(0.0), MIN_FACTOR);
        assert!(tidy(&[r(1.0, 1.01, 2.0), r(5.0, 9.0, 1.0)]).is_empty());
    }

    #[test]
    fn kept_ranges_are_cut_at_the_edges() {
        let s = [r(5.0, 8.0, 2.0), r(20.0, 30.0, 4.0)];
        let got = split(&[(0.0, 10.0), (18.0, 25.0)], &s);
        assert_eq!(
            got,
            vec![
                (0.0, 5.0, 1.0),
                (5.0, 8.0, 2.0),
                (8.0, 10.0, 1.0),
                (18.0, 20.0, 1.0),
                (20.0, 25.0, 4.0)
            ]
        );
    }

    #[test]
    fn atempo_chains_stay_within_range() {
        assert_eq!(atempo(1.0), "anull");
        assert_eq!(atempo(1.5), "atempo=1.5");
        assert_eq!(atempo(4.0), "atempo=2,atempo=2");
        assert_eq!(atempo(8.0), "atempo=2,atempo=2,atempo=2");
        assert_eq!(atempo(0.25), "atempo=0.5,atempo=0.5");
        assert_eq!(atempo(3.0), "atempo=2,atempo=1.5");
    }

    #[test]
    fn the_parts_round_trip_through_the_sidecar() {
        let mut m = Map::new();
        write(&mut m, &[r(1.0, 5.0, 2.0)]);
        assert_eq!(read(&m), vec![r(1.0, 5.0, 2.0)]);
        write(&mut m, &[]);
        assert!(m.is_empty());
    }
}
