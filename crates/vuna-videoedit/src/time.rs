//! Time bases: a stream counts time in ticks of `num / den` seconds.

use serde::{Deserialize, Serialize};

/// The length of one tick, `num / den` seconds (`1/90000` for MPEG-TS, `1/1000` for MKV, the
/// track timescale for MP4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeBase {
    pub num: i64,
    pub den: i64,
}

impl TimeBase {
    pub const MILLIS: TimeBase = TimeBase { num: 1, den: 1000 };

    /// `None` when either part is not positive.
    pub fn new(num: i64, den: i64) -> Option<TimeBase> {
        (num > 0 && den > 0).then_some(TimeBase { num, den })
    }

    /// Parses ffprobe's `"1/90000"`.
    pub fn parse(text: &str) -> Option<TimeBase> {
        let (n, d) = text.trim().split_once('/')?;
        TimeBase::new(n.trim().parse().ok()?, d.trim().parse().ok()?)
    }

    /// Ticks to seconds.
    pub fn secs(self, ticks: i64) -> f64 {
        ticks as f64 * self.num as f64 / self.den as f64
    }

    /// Seconds to the nearest tick.
    pub fn ticks(self, secs: f64) -> i64 {
        (secs * self.den as f64 / self.num as f64).round() as i64
    }

    /// The same instant in another time base, rounded to the nearest tick (exact integer
    /// arithmetic).
    pub fn rescale(self, ticks: i64, to: TimeBase) -> i64 {
        let num = i128::from(ticks) * i128::from(self.num) * i128::from(to.den);
        let den = i128::from(self.den) * i128::from(to.num);
        let half = den / 2;
        let q = if num >= 0 {
            (num + half) / den
        } else {
            (num - half) / den
        };
        q.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }

    /// One tick in seconds.
    pub fn tick_secs(self) -> f64 {
        self.secs(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_converts() {
        let tb = TimeBase::parse("1/90000").unwrap();
        assert_eq!(tb, TimeBase { num: 1, den: 90000 });
        assert_eq!(tb.ticks(1.5), 135_000);
        assert!((tb.secs(135_000) - 1.5).abs() < 1e-12);
        assert!(TimeBase::parse("0/1").is_none());
        assert!(TimeBase::parse("x").is_none());
    }

    #[test]
    fn rescales_with_rounding() {
        let ts = TimeBase { num: 1, den: 90000 };
        assert_eq!(ts.rescale(3003, TimeBase::MILLIS), 33);
        assert_eq!(ts.rescale(-3003, TimeBase::MILLIS), -33);
        assert_eq!(TimeBase::MILLIS.rescale(1, ts), 90);
        let mp4 = TimeBase { num: 1, den: 15360 };
        assert_eq!(mp4.rescale(512, TimeBase { num: 1, den: 30 }), 1);
    }
}
