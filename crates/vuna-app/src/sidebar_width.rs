//! The left sidebar's width: how far its edge can be dragged, and what its rows show at a width.
//!
//! The width follows the pointer anywhere between the icon rail and the widest sidebar, without
//! a stop or a snap. As it narrows, the rows give up detail in steps ([`Fit`]): the long names
//! are cut first (the text elides by itself), then the secondary parts go (a device's size, the
//! chevron of a heading), and at last all text goes and the rows are the rail's icons, which
//! never move sideways. Each step has a little hysteresis, so dragging back and forth around a
//! threshold does not make the labels flicker.

/// The icon rail's width, and the narrowest the sidebar can be dragged.
pub const RAIL: f32 = 72.0;
/// The widest the sidebar can be dragged.
pub const MAX: f32 = 400.0;
/// The width it opens at the first time, and after a double click on its edge.
pub const DEFAULT: f32 = 232.0;

/// Narrower than this, a sidebar showing text turns to icons only. Measured in Xephyr with the
/// Japanese labels: at 124 the nav rows still read (ホーム whole, two glyphs and an ellipsis for
/// the long ones), below it they keep one glyph.
const ICONS_BELOW: f32 = 124.0;
/// From this width up, an icon-only sidebar shows its text again.
const TEXT_FROM: f32 = 136.0;
/// Narrower than this, the full sidebar drops its secondary parts. Below it a device's size
/// would leave its name about three glyphs.
const COMPACT_BELOW: f32 = 200.0;
/// From this width up, a compact sidebar shows its secondary parts again.
const FULL_FROM: f32 = 212.0;

/// What the sidebar shows at its width.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit {
    /// Everything: names, device sizes, headings with their chevrons.
    Full,
    /// Names (elided as needed) without the secondary parts.
    Compact,
    /// The rail's icons only.
    Icons,
}

impl Fit {
    /// The code the UI uses (`sidebar-fit`): 0, 1 and 2.
    pub fn code(self) -> i32 {
        match self {
            Fit::Full => 0,
            Fit::Compact => 1,
            Fit::Icons => 2,
        }
    }

    /// The UI's code back; anything else (the UI passes -1) is no previous fit.
    pub fn from_code(code: i32) -> Option<Fit> {
        match code {
            0 => Some(Fit::Full),
            1 => Some(Fit::Compact),
            2 => Some(Fit::Icons),
            _ => None,
        }
    }
}

/// What a sidebar of `width` logical pixels shows, given what it showed before (`None` when
/// there is no before, as at start). A threshold is crossed downwards at its lower value and
/// upwards at its higher one; in between the previous fit stays.
pub fn fit(prev: Option<Fit>, width: f32) -> Fit {
    let fresh = |icons_below: f32, compact_below: f32| {
        if width < icons_below {
            Fit::Icons
        } else if width < compact_below {
            Fit::Compact
        } else {
            Fit::Full
        }
    };
    match prev {
        None => fresh(ICONS_BELOW, COMPACT_BELOW),
        Some(Fit::Full) => fresh(ICONS_BELOW, COMPACT_BELOW),
        Some(Fit::Compact) => fresh(ICONS_BELOW, FULL_FROM),
        Some(Fit::Icons) => fresh(TEXT_FROM, FULL_FROM),
    }
}

/// A width read back from the settings, kept to what a drag could have given.
pub fn clamp(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(RAIL, MAX)
    } else {
        DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds the widths one after another, as a drag does, and returns each fit.
    fn drag(from: Option<Fit>, widths: &[f32]) -> Vec<Fit> {
        let mut now = from;
        widths
            .iter()
            .map(|&w| {
                let f = fit(now, w);
                now = Some(f);
                f
            })
            .collect()
    }

    #[test]
    fn fresh_fit_by_width() {
        assert_eq!(fit(None, 400.0), Fit::Full);
        assert_eq!(fit(None, 232.0), Fit::Full);
        assert_eq!(fit(None, COMPACT_BELOW), Fit::Full);
        assert_eq!(fit(None, COMPACT_BELOW - 1.0), Fit::Compact);
        assert_eq!(fit(None, ICONS_BELOW), Fit::Compact);
        assert_eq!(fit(None, ICONS_BELOW - 1.0), Fit::Icons);
        assert_eq!(fit(None, RAIL), Fit::Icons);
    }

    #[test]
    fn narrowing_steps_down_at_the_lower_values() {
        let widths = [232.0, 205.0, 199.0, 150.0, 124.0, 123.0, 72.0];
        assert_eq!(
            drag(Some(Fit::Full), &widths),
            [
                Fit::Full,
                Fit::Full,
                Fit::Compact,
                Fit::Compact,
                Fit::Compact,
                Fit::Icons,
                Fit::Icons
            ]
        );
    }

    #[test]
    fn widening_steps_up_at_the_higher_values() {
        let widths = [72.0, 123.0, 130.0, 135.0, 136.0, 200.0, 211.0, 212.0, 400.0];
        assert_eq!(
            drag(Some(Fit::Icons), &widths),
            [
                Fit::Icons,
                Fit::Icons,
                Fit::Icons,
                Fit::Icons,
                Fit::Compact,
                Fit::Compact,
                Fit::Compact,
                Fit::Full,
                Fit::Full
            ]
        );
    }

    #[test]
    fn jitter_around_a_threshold_does_not_flip() {
        // A hand wobbling a few pixels around where the text goes.
        let wobble = [123.0, 126.0, 121.0, 132.0, 124.0, 128.0, 122.0];
        assert!(
            drag(Some(Fit::Compact), &wobble)
                .iter()
                .all(|&f| f == Fit::Icons)
        );
        let wobble = [137.0, 130.0, 134.0, 125.0, 133.0];
        assert!(
            drag(Some(Fit::Icons), &wobble)
                .iter()
                .skip(1)
                .all(|&f| f == Fit::Compact)
        );
        // And around where the device sizes go.
        let wobble = [199.0, 205.0, 201.0, 210.0, 200.0];
        assert!(
            drag(Some(Fit::Full), &wobble)
                .iter()
                .all(|&f| f == Fit::Compact)
        );
    }

    #[test]
    fn large_jumps_skip_the_steps_between() {
        assert_eq!(fit(Some(Fit::Full), RAIL), Fit::Icons);
        assert_eq!(fit(Some(Fit::Icons), 232.0), Fit::Full);
        assert_eq!(fit(Some(Fit::Icons), MAX), Fit::Full);
        assert_eq!(fit(Some(Fit::Full), 100.0), Fit::Icons);
    }

    #[test]
    fn codes_round_trip() {
        for f in [Fit::Full, Fit::Compact, Fit::Icons] {
            assert_eq!(Fit::from_code(f.code()), Some(f));
        }
        assert_eq!(Fit::from_code(-1), None);
        assert_eq!(Fit::from_code(3), None);
    }

    #[test]
    fn remembered_widths_stay_in_range() {
        assert_eq!(clamp(90.0), 90.0);
        assert_eq!(clamp(10.0), RAIL);
        assert_eq!(clamp(900.0), MAX);
        assert_eq!(clamp(f32::NAN), DEFAULT);
    }
}
