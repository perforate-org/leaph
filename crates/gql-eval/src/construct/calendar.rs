//! Days told by other than a month: by a week, a quarter or a year alone.

use leaph_gql::value::temporal::{days_to_ymd, ymd_to_days};

/// Which day of its week the day `days` after the first of 1970 is, from 1, a Monday, to 7.
pub(crate) const fn day_of_week(days: i32) -> i32 {
    // The first day of 1970 was a Thursday.
    (days.rem_euclid(7) + 3) % 7 + 1
}

/// The year that the week of the day `days` is of, which is that of its Thursday, and which week of
/// that year it is.
pub(crate) fn week_of(days: i32) -> Option<(i32, i32)> {
    let thursday = days.checked_add(4 - day_of_week(days))?;
    let (year, _, _) = days_to_ymd(thursday);
    let since = thursday.checked_sub(ymd_to_days(year, 1, 1)?)?;
    Some((year, since / 7 + 1))
}

/// The day that is so many days into a week of `year`, if this has such a week.
pub(crate) fn of_week(year: i32, week: i32, day: i32) -> Option<i32> {
    // The fourth of January is always in the first.
    let fourth = ymd_to_days(year, 1, 4)?;
    let monday = fourth.checked_sub(day_of_week(fourth))?.checked_add(1)?;
    let since = week.checked_sub(1)?.checked_mul(7)?;
    let first = monday.checked_add(since)?;
    let found = first.checked_add(day.checked_sub(1)?)?;
    let is_there = (1..=7).contains(&day) && week_of(first)? == (year, week);
    is_there.then_some(found)
}

/// The day that is so many days into `year`.
pub(crate) fn of_year(year: i32, day: i32) -> Option<i32> {
    let found = ymd_to_days(year, 1, 1)?.checked_add(day.checked_sub(1)?)?;
    (days_to_ymd(found).0 == year).then_some(found)
}

/// The day that is so many days into a quarter of `year`.
pub(crate) fn of_quarter(year: i32, quarter: i32, day: i32) -> Option<i32> {
    let found = first_of_quarter(year, quarter)?.checked_add(day.checked_sub(1)?)?;
    let (own, month, _) = days_to_ymd(found);
    (own == year && quarter_of(month) == quarter).then_some(found)
}

/// Its first day.
pub(crate) fn first_of_quarter(year: i32, quarter: i32) -> Option<i32> {
    let month = quarter.checked_sub(1)?.checked_mul(3)?.checked_add(1)?;
    ymd_to_days(year, u32::try_from(month).ok()?, 1)
}

/// The quarter that `month` is in.
pub(crate) const fn quarter_of(month: u32) -> i32 {
    match month {
        ..=3 => 1,
        4..=6 => 2,
        7..=9 => 3,
        _ => 4,
    }
}
