//! How long ago a file was changed, as a card says it: "3 days ago", like a video site.

use crate::Strings;
use chrono::{DateTime, Local, NaiveDate};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Age {
    Today,
    Yesterday,
    Days(i32),
    Weeks(i32),
    Months(i32),
    Years(i32),
}

/// Counted in days of the calendar, not in hours: a file of last night is "Yesterday". A date in
/// the future (a camera's wrong clock) says nothing.
fn age(day: NaiveDate, today: NaiveDate) -> Option<Age> {
    let days = i32::try_from((today - day).num_days()).ok()?;
    Some(match days {
        ..0 => return None,
        0 => Age::Today,
        1 => Age::Yesterday,
        2..7 => Age::Days(days),
        7..30 => Age::Weeks(days / 7),
        30..365 => Age::Months((days / 30).min(11)),
        _ => Age::Years(days / 365),
    })
}

/// The text for a file changed at `secs` (unix seconds), empty if there is nothing to say.
pub fn text(strings: &Strings<'_>, secs: i64) -> slint::SharedString {
    let Some(t) = DateTime::from_timestamp(secs, 0) else {
        return Default::default();
    };
    let day = t.with_timezone(&Local).date_naive();
    match age(day, Local::now().date_naive()) {
        None => Default::default(),
        Some(Age::Today) => strings.get_age_today(),
        Some(Age::Yesterday) => strings.get_age_yesterday(),
        Some(Age::Days(n)) => strings.invoke_age_days(n),
        Some(Age::Weeks(n)) => strings.invoke_age_weeks(n),
        Some(Age::Months(n)) => strings.invoke_age_months(n),
        Some(Age::Years(n)) => strings.invoke_age_years(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_is_told_in_its_largest_whole_unit() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        let of = |days: i64| age(today - chrono::Duration::days(days), today);
        assert_eq!(of(-1), None);
        assert_eq!(of(0), Some(Age::Today));
        assert_eq!(of(1), Some(Age::Yesterday));
        assert_eq!(of(2), Some(Age::Days(2)));
        assert_eq!(of(6), Some(Age::Days(6)));
        assert_eq!(of(7), Some(Age::Weeks(1)));
        assert_eq!(of(29), Some(Age::Weeks(4)));
        assert_eq!(of(30), Some(Age::Months(1)));
        assert_eq!(of(364), Some(Age::Months(11)));
        assert_eq!(of(365), Some(Age::Years(1)));
        assert_eq!(of(800), Some(Age::Years(2)));
    }
}
