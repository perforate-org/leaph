//! The parts of a date, a time or an interval that `PostgreSQL` has names for.

/// A part of a date, a time or an interval, as `EXTRACT` and `date_trunc` name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "whoever evaluates them must notice a new one"
)]
pub enum TimeField {
    /// The microseconds of the minute.
    Microseconds,
    /// The milliseconds of the minute.
    Milliseconds,
    /// The second, with its fraction.
    Second,
    /// The minute of the hour.
    Minute,
    /// The hour of the day.
    Hour,
    /// The day of the month.
    Day,
    /// The week of the year by ISO 8601.
    Week,
    /// The month of the year.
    Month,
    /// The quarter of the year.
    Quarter,
    /// The year, of which the one before 1 is -1.
    Year,
    /// The year divided by 10.
    Decade,
    /// The century, the first of which began with the year 1.
    Century,
    /// The millennium, the first of which began with the year 1.
    Millennium,
    /// The seconds since 1970, or those of an interval.
    Epoch,
    /// The day of the week from 0, a Sunday.
    DayOfWeek,
    /// The day of the week from 1, a Monday, to 7.
    IsoDayOfWeek,
    /// The day of the year.
    DayOfYear,
    /// The year that the week is of by ISO 8601.
    IsoYear,
    /// The seconds that the clock is ahead of UTC.
    Timezone,
    /// The whole hours of them.
    TimezoneHour,
    /// The minutes that are left over.
    TimezoneMinute,
}

/// Each field with its names.
const FIELDS: &[(TimeField, &[&str])] = &[
    (
        TimeField::Microseconds,
        &["microseconds", "microsecond", "us", "usec", "usecs"],
    ),
    (
        TimeField::Milliseconds,
        &["milliseconds", "millisecond", "ms", "msec", "msecs"],
    ),
    (
        TimeField::Second,
        &["second", "seconds", "s", "sec", "secs"],
    ),
    (
        TimeField::Minute,
        &["minute", "minutes", "m", "min", "mins"],
    ),
    (TimeField::Hour, &["hour", "hours", "h", "hr", "hrs"]),
    (TimeField::Day, &["day", "days", "d"]),
    (TimeField::Week, &["week", "weeks", "w"]),
    (TimeField::Month, &["month", "months", "mon", "mons"]),
    (TimeField::Quarter, &["quarter", "qtr"]),
    (TimeField::Year, &["year", "years", "y", "yr", "yrs"]),
    (TimeField::Decade, &["decade", "decades", "dec", "decs"]),
    (TimeField::Century, &["century", "centuries", "c", "cent"]),
    (
        TimeField::Millennium,
        &["millennium", "millennia", "mil", "mils"],
    ),
    (TimeField::Epoch, &["epoch"]),
    (TimeField::DayOfWeek, &["dow"]),
    (TimeField::IsoDayOfWeek, &["isodow"]),
    (TimeField::DayOfYear, &["doy"]),
    (TimeField::IsoYear, &["isoyear"]),
    (TimeField::Timezone, &["timezone"]),
    (TimeField::TimezoneHour, &["timezone_hour"]),
    (TimeField::TimezoneMinute, &["timezone_minute"]),
];

impl TimeField {
    /// The field called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = FIELDS.iter();
        let found =
            all.find(|(_, names)| names.iter().any(|known| known.eq_ignore_ascii_case(name)));
        found.map(|(field, _)| *field)
    }

    /// How many digits after the point it has: as many as make microseconds.
    #[must_use]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "but for the seconds they are integers"
    )]
    pub const fn digits(self) -> u32 {
        match self {
            Self::Second | Self::Epoch => 6,
            Self::Milliseconds => 3,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FIELDS, TimeField};

    #[test]
    fn each_field_is_found_by_its_names() {
        for (field, names) in FIELDS {
            for name in *names {
                let upper = name.to_ascii_uppercase();
                assert_eq!(TimeField::named(&upper), Some(*field), "{name}");
            }
        }
        assert_eq!(TimeField::named("fortnight"), None);
    }

    #[test]
    fn a_field_has_the_digits_of_microseconds() {
        assert_eq!(TimeField::Second.digits(), 6);
        assert_eq!(TimeField::Epoch.digits(), 6);
        assert_eq!(TimeField::Milliseconds.digits(), 3);
        assert_eq!(TimeField::Microseconds.digits(), 0);
        assert_eq!(TimeField::Year.digits(), 0);
    }
}
