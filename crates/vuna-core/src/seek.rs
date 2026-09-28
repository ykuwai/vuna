//! Seek targets and the time notation shared by the UI and the MCP server
//! (`12:34`, `1:02:03`, `+30s`, `-10`, `50%`).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SeekTarget {
    /// Seconds from the start.
    Absolute(f64),
    /// Seconds relative to the current position (negative = backward).
    Relative(f64),
    /// Percent of the duration (0–100).
    Percent(f64),
    /// Jump by chapters: +1 next, -1 previous. Bookmarks count as chapters.
    Chapter(i32),
}

impl SeekTarget {
    /// Resolve to an absolute position in seconds, clamped to `[0, duration]`.
    /// `chapter_starts` must be sorted; it is only used for [`SeekTarget::Chapter`].
    pub fn resolve(&self, position: f64, duration: f64, chapter_starts: &[f64]) -> f64 {
        let t = match *self {
            SeekTarget::Absolute(s) => s,
            SeekTarget::Relative(d) => position + d,
            SeekTarget::Percent(p) => duration * p / 100.0,
            SeekTarget::Chapter(n) => chapter_jump(position, chapter_starts, n),
        };
        t.clamp(0.0, duration.max(0.0))
    }
}

/// Like YouTube, "previous chapter" goes to the start of the current chapter unless we are within
/// the first few seconds of it.
fn chapter_jump(position: f64, starts: &[f64], n: i32) -> f64 {
    const RESTART_GRACE: f64 = 3.0;
    let current = starts.iter().rposition(|&s| s <= position + 1e-3);
    let target = match (current, n.signum()) {
        (_, 0) => return position,
        (None, 1) => Some(0),
        (None, _) => return 0.0,
        (Some(i), 1) => Some(i + n as usize),
        (Some(i), _) => {
            let back = n.unsigned_abs() as usize;
            let back = if position - starts[i] > RESTART_GRACE {
                back - 1
            } else {
                back
            };
            i.checked_sub(back).or(Some(0))
        }
    };
    target
        .and_then(|i| starts.get(i).copied())
        .unwrap_or(if n > 0 { f64::INFINITY } else { 0.0 })
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid time {0:?}: use 12:34, 1:02:03, 90s, +30s, -10 or 50%")]
pub struct ParseSeekError(String);

impl FromStr for SeekTarget {
    type Err = ParseSeekError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        let err = || ParseSeekError(input.to_owned());
        let s = input.trim();
        if let Some(p) = s.strip_suffix('%') {
            let p: f64 = p.trim().parse().map_err(|_| err())?;
            return (0.0..=100.0)
                .contains(&p)
                .then_some(SeekTarget::Percent(p))
                .ok_or_else(err);
        }
        let (sign, body) = match s.as_bytes().first() {
            Some(b'+') => (Some(1.0), &s[1..]),
            Some(b'-') => (Some(-1.0), &s[1..]),
            _ => (None, s),
        };
        let secs = parse_clock(body.trim()).ok_or_else(err)?;
        Ok(match sign {
            Some(sign) => SeekTarget::Relative(sign * secs),
            None => SeekTarget::Absolute(secs),
        })
    }
}

/// `90`, `90s`, `1:30`, `1:02:03`, `1:30.5` → seconds.
fn parse_clock(s: &str) -> Option<f64> {
    let s = s.strip_suffix('s').unwrap_or(s);
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total = 0.0;
    for (i, part) in parts.iter().enumerate() {
        let v: f64 = part
            .parse()
            .ok()
            .filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
        // Minutes and seconds after the first field must be < 60.
        if i > 0 && v >= 60.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}

/// Formats seconds the way YouTube does: `0:05`, `12:34`, `1:02:03`.
pub struct Clock(pub f64);

impl fmt::Display for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.0.max(0.0).floor() as u64;
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
        if h > 0 {
            write!(f, "{h}:{m:02}:{s:02}")
        } else {
            write!(f, "{m}:{s:02}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> SeekTarget {
        s.parse().unwrap()
    }

    #[test]
    fn parses_notation() {
        assert_eq!(p("12:34"), SeekTarget::Absolute(754.0));
        assert_eq!(p("1:02:03"), SeekTarget::Absolute(3723.0));
        assert_eq!(p("90"), SeekTarget::Absolute(90.0));
        assert_eq!(p("90s"), SeekTarget::Absolute(90.0));
        assert_eq!(p("+30s"), SeekTarget::Relative(30.0));
        assert_eq!(p("-10"), SeekTarget::Relative(-10.0));
        assert_eq!(p("-1:00"), SeekTarget::Relative(-60.0));
        assert_eq!(p(" 50% "), SeekTarget::Percent(50.0));
        assert_eq!(p("1:30.5"), SeekTarget::Absolute(90.5));
    }

    #[test]
    fn rejects_garbage() {
        for bad in ["", "abc", "1:60", "1:2:3:4", "150%", "-", "12::3", "NaN"] {
            assert!(bad.parse::<SeekTarget>().is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn formats_like_youtube() {
        assert_eq!(Clock(5.9).to_string(), "0:05");
        assert_eq!(Clock(754.0).to_string(), "12:34");
        assert_eq!(Clock(3723.0).to_string(), "1:02:03");
        assert_eq!(Clock(-3.0).to_string(), "0:00");
    }

    #[test]
    fn resolves_and_clamps() {
        assert_eq!(SeekTarget::Relative(-10.0).resolve(5.0, 60.0, &[]), 0.0);
        assert_eq!(SeekTarget::Relative(10.0).resolve(55.0, 60.0, &[]), 60.0);
        assert_eq!(SeekTarget::Percent(50.0).resolve(0.0, 60.0, &[]), 30.0);
    }

    #[test]
    fn chapter_jumps() {
        let ch = [0.0, 20.0, 45.0];
        let next = SeekTarget::Chapter(1);
        let prev = SeekTarget::Chapter(-1);
        assert_eq!(next.resolve(5.0, 60.0, &ch), 20.0);
        assert_eq!(next.resolve(50.0, 60.0, &ch), 60.0); // past the last chapter → end
        // Well into a chapter: "previous" restarts the current one.
        assert_eq!(prev.resolve(30.0, 60.0, &ch), 20.0);
        // Just after a chapter start: go to the one before.
        assert_eq!(prev.resolve(21.0, 60.0, &ch), 0.0);
        assert_eq!(prev.resolve(1.0, 60.0, &ch), 0.0);
        assert_eq!(next.resolve(1.0, 60.0, &[]), 60.0);
    }
}
