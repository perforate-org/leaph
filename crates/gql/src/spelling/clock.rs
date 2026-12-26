//! Dates and times as PostgreSQL reads them: the seconds may be missing, a zone may be of hours
//! alone, a date alone is its midnight, and a type without a zone or a time passes over one.

use crate::ast::ValueType;

/// `spelt` as GQL spells a `declared`, a type of dates and times, unless it does already.
pub(super) fn read(spelt: &str, declared: &ValueType) -> Option<String> {
    let trimmed = spelt.trim();
    let of_era = trimmed.split_at_checked(trimmed.len().saturating_sub(3));
    let (trimmed, is_before) = match of_era {
        Some((date, " BC" | " bc")) => (date, true),
        _ => (trimmed, false),
    };
    let (date, time) = match trimmed.split_once(['T', 't', ' ']) {
        Some((date, time)) if !date.contains(':') => (Some(date), Some(time)),
        None if !trimmed.contains(':') => (Some(trimmed), None),
        _ => (None, Some(trimmed)),
    };
    let date = date.map(padded);
    let date = if is_before {
        date.map(before_christ)
    } else {
        date
    };
    let midnight = "00:00:00";
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the caller names the types of dates and times"
    )]
    let read = match declared {
        ValueType::Date => date?,
        ValueType::Time | ValueType::LocalTime { .. } => Zoned::of(time?).seconds(),
        ValueType::ZonedTime { .. } => Zoned::of(time?).whole(),
        ValueType::LocalDateTime { .. } | ValueType::Timestamp => {
            let time = Zoned::of(time.unwrap_or(midnight)).seconds();
            format!("{} {time}", date?)
        }
        ValueType::DateTime | ValueType::ZonedDateTime { .. } => {
            let time = Zoned::of(time.unwrap_or(midnight)).whole();
            format!("{} {time}", date?)
        }
        _ => return None,
    };
    (read != spelt).then_some(read)
}

/// Whether `spelt`, a date and a time, says what zone the time is of.
#[must_use]
pub fn says_zone(spelt: &str) -> bool {
    let time = spelt.trim().split_once(['T', 't', ' ']);
    time.is_some_and(|(_, time)| !Zoned::of(time).zone.is_empty())
}

/// `date` with two digits of a month and of a day.
fn padded(date: &str) -> String {
    match date.rsplitn(3, '-').collect::<Vec<_>>().as_slice() {
        [day, month, year] => format!("{year}-{month:0>2}-{day:0>2}"),
        _ => date.to_owned(),
    }
}

/// `date` of a year that is counted back from the first, which GQL counts from 0.
fn before_christ(date: String) -> String {
    let Some((year, day)) = date.split_once('-') else {
        return date;
    };
    match year.parse::<i32>() {
        Ok(1) => format!("0000-{day}"),
        Ok(year) if year > 1 => format!("-{:04}-{day}", year.saturating_sub(1)),
        _ => date,
    }
}

/// A time of day and the zone that follows it, which may be empty.
#[derive(Clone, Copy)]
struct Zoned<'a> {
    time: &'a str,
    zone: &'a str,
}

impl<'a> Zoned<'a> {
    fn of(spelt: &'a str) -> Self {
        let end = spelt.find(['Z', 'z', '+', '-']).unwrap_or(spelt.len());
        let (time, zone) = spelt.split_at_checked(end).unwrap_or((spelt, ""));
        Self {
            time: time.trim(),
            zone,
        }
    }

    /// The time alone, with its seconds.
    fn seconds(self) -> String {
        let time = match self.time.split_once(':') {
            Some((hour, rest)) => format!("{hour:0>2}:{rest}"),
            None => self.time.to_owned(),
        };
        if time.matches(':').count() == 1 {
            format!("{time}:00")
        } else {
            time
        }
    }

    /// The time and its zone, with the minutes of that.
    fn whole(self) -> String {
        let (time, zone) = (self.seconds(), self.zone);
        match (zone.len(), zone.split_at_checked(3)) {
            (3, _) => format!("{time}{zone}:00"),
            (5, Some((hours, minutes))) => format!("{time}{hours}:{minutes}"),
            _ => format!("{time}{zone}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{read, says_zone};
    use crate::parser::parse_value_type;

    #[test]
    fn a_text_is_spelt_as_gql_has_it() {
        for (declared, spelt, whole) in [
            ("DATE", "2026-01-02 03:04:05+09", "2026-01-02"),
            ("DATE", "2026-1-5", "2026-01-05"),
            ("DATE", "0044-3-15 BC", "-0043-03-15"),
            ("DATE", "0001-12-31 BC", "0000-12-31"),
            (
                "LOCAL DATETIME",
                "0044-03-15 10:00 bc",
                "-0043-03-15 10:00:00",
            ),
            ("DATE", "-0044-3-15", "-0044-03-15"),
            ("LOCAL DATETIME", "2026-1-05 3:04", "2026-01-05 03:04:00"),
            ("LOCAL TIME", "03:04", "03:04:00"),
            ("LOCAL TIME", "2026-01-02 03:04:05.5Z", "03:04:05.5"),
            ("ZONED TIME", "03:04+09", "03:04:00+09:00"),
            ("LOCAL DATETIME", "2026-01-02", "2026-01-02 00:00:00"),
            (
                "LOCAL DATETIME",
                "2026-01-02T03:04:05-0330",
                "2026-01-02 03:04:05",
            ),
            ("ZONED DATETIME", "2026-01-02", "2026-01-02 00:00:00"),
            (
                "ZONED DATETIME",
                "2026-01-02 03:04:05-0330",
                "2026-01-02 03:04:05-03:30",
            ),
            (
                "ZONED DATETIME",
                "2026-01-02 03:04:05 +09",
                "2026-01-02 03:04:05+09:00",
            ),
            (
                "ZONED DATETIME",
                "2026-01-02 03:04z",
                "2026-01-02 03:04:00z",
            ),
        ] {
            let declared = parse_value_type(declared).unwrap();
            let read = read(spelt, &declared);
            assert_eq!(read.as_deref(), Some(whole), "{spelt}");
        }
    }

    #[test]
    fn a_zone_follows_a_time() {
        for (spelt, says) in [
            ("2026-01-02 03:04+09", true),
            ("2026-01-02T03:04:05.5-03:30", true),
            (" 2026-01-02 03:04 Z ", true),
            ("2026-01-02 03:04", false),
            ("2026-01-02", false),
            ("-0044-01-02 03:04", false),
            ("0044-01-02 03:04 BC", false),
        ] {
            assert_eq!(says_zone(spelt), says, "{spelt}");
        }
    }

    #[test]
    fn what_gql_reads_or_nobody_does_is_left() {
        for (declared, spelt) in [
            ("DATE", "2026-01-02"),
            ("DATE", "03:04"),
            ("LOCAL TIME", "03:04:05"),
            ("LOCAL TIME", "2026-01-02"),
            ("ZONED TIME", "2026-01-02"),
            ("LOCAL DATETIME", "03:04:05"),
            ("ZONED DATETIME", "03:04:05"),
            ("ZONED DATETIME", "2026-01-02 03:04:05+09:00"),
        ] {
            let kind = parse_value_type(declared).unwrap();
            assert_eq!(read(spelt, &kind), None, "{spelt} as {declared}");
        }
    }
}
