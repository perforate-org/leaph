//! The fields of dates, times and intervals. What has a zone is told by a clock of UTC, which is
//! the zone of every session.

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::postgres::TimeField;
use leaph_gql::value::temporal::{days_in_month, days_to_ymd, ymd_to_days};

use super::INVALID;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, cast_to_decimal};
use crate::temporal::{Clock, Moment};

const OVERFLOW: ExprEvaluationError = ExprEvaluationError::NumericOverflow;

const MICROSECOND: i64 = 1_000;
const MILLISECOND: i64 = 1_000 * MICROSECOND;
const SECOND: i64 = 1_000 * MILLISECOND;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The microseconds of a year of an interval, which has 365.25 days, and of a month of 30.
const YEAR_OF_INTERVAL: i128 = 31_557_600_000_000;
const MONTH_OF_INTERVAL: i128 = 2_592_000_000_000;

/// The nanoseconds of `field`, if it is a day or a part of one.
const fn length(field: TimeField) -> Option<i64> {
    Some(match field {
        TimeField::Microseconds => MICROSECOND,
        TimeField::Milliseconds => MILLISECOND,
        TimeField::Second => SECOND,
        TimeField::Minute => MINUTE,
        TimeField::Hour => HOUR,
        TimeField::Day => DAY,
        _ => return None,
    })
}

/// The months of `field`, if it is one or more of them.
const fn months(field: TimeField) -> Option<i32> {
    Some(match field {
        TimeField::Month => 1,
        TimeField::Quarter => 3,
        TimeField::Year => 12,
        TimeField::Decade => 120,
        TimeField::Century => 1_200,
        TimeField::Millennium => 12_000,
        _ => return None,
    })
}

/// When the `field` that `when` is in began. That of a date is a moment with a zone.
pub(super) fn beginning(field: TimeField, when: &Value) -> Result<Value, ExprEvaluationError> {
    if let Value::Duration(count, nanos) = when {
        return Ok(match (length(field), months(field)) {
            (Some(length), _) => Value::Duration(*count, nanos - nanos % length),
            (None, Some(length)) => Value::Duration(count - count % length, 0),
            (None, None) => return Err(INVALID),
        });
    }
    let (days, nanos) = Moment::of(when).ok_or(INVALID)?.civil().ok_or(OVERFLOW)?;
    let began = if let Some(length) = length(field) {
        let length = u64::try_from(length).map_err(|_| INVALID)?;
        Some((days, nanos - nanos % length))
    } else if field == TimeField::Week {
        let since = iso_day_of_week(days) - 1;
        days.checked_sub(since).map(|day| (day, 0))
    } else {
        first_of(months(field).ok_or(INVALID)?, days).map(|day| (day, 0))
    };
    let began = began.and_then(Moment::at);
    let value = match when {
        Value::LocalDateTime(..) => began.map(Moment::local),
        Value::DateTime(..) => began.and_then(Moment::instant),
        _ => began.and_then(Moment::zoned),
    };
    value.ok_or(OVERFLOW)
}

/// The first day of the `months` that the day `days` is in. Centuries and what is longer are
/// counted from the year 1, and decades from 0.
fn first_of(months: i32, days: i32) -> Option<i32> {
    let (year, month, _) = days_to_ymd(days);
    let month = i32::try_from(month).ok()? - 1;
    let origin = if months > 120 { 12 } else { 0 };
    let count = year.checked_mul(12)?.checked_add(month)? - origin;
    let first = count.div_euclid(months).checked_mul(months)? + origin;
    let month = u32::try_from(first.rem_euclid(12)).ok()? + 1;
    ymd_to_days(first.div_euclid(12), month, 1)
}

/// From 1, a Monday, to 7.
pub(super) const fn iso_day_of_week(days: i32) -> i32 {
    // The first day of 1970 was a Thursday.
    (days.rem_euclid(7) + 3) % 7 + 1
}

/// The `field` of `when` as a float. A date is its midnight.
pub(super) fn part(field: TimeField, when: &Value) -> Result<Value, ExprEvaluationError> {
    of(field, when).map(|part| Value::Float64(part.to_f64()))
}

/// The `field` of `when`. A date has none of a time of day.
pub(super) fn extract(field: TimeField, when: &Value) -> Result<Value, ExprEvaluationError> {
    let is_of_day = length(field).is_some() && field != TimeField::Day;
    if is_of_day && matches!(when, Value::Date(_)) {
        return Err(INVALID);
    }
    of(field, when).map(Value::Decimal)
}

fn of(field: TimeField, when: &Value) -> Result<Decimal, ExprEvaluationError> {
    let units = match when {
        Value::Duration(months, nanos) => of_interval(field, *months, *nanos),
        Value::Time(_) | Value::LocalTime(_) | Value::ZonedTime(..) => {
            of_clock(field, Clock::of(when).ok_or(INVALID)?, when)
        }
        when => {
            let civil = Moment::of(when).ok_or(INVALID)?.civil().ok_or(OVERFLOW)?;
            of_moment(field, civil, when)
        }
    };
    Decimal::new(units.ok_or(INVALID)?, field.digits()).ok_or(OVERFLOW)
}

/// The `field` of a time of day or the part of an interval below a day that is so many `nanos`,
/// in units of its last digit.
fn of_day(field: TimeField, nanos: i64) -> Option<i128> {
    Some(i128::from(match field {
        TimeField::Microseconds | TimeField::Milliseconds | TimeField::Second => {
            nanos % MINUTE / MICROSECOND
        }
        TimeField::Minute => nanos % HOUR / MINUTE,
        TimeField::Hour => nanos / HOUR,
        _ => return None,
    }))
}

fn of_interval(field: TimeField, months: i32, nanos: i64) -> Option<i128> {
    let (years, rest) = (months / 12, months % 12);
    Some(match field {
        TimeField::Day => i128::from(nanos / DAY),
        TimeField::Month => i128::from(rest),
        TimeField::Quarter => i128::from(rest / 3 + 1),
        TimeField::Year => i128::from(years),
        TimeField::Decade => i128::from(years / 10),
        TimeField::Century => i128::from(years / 100),
        TimeField::Millennium => i128::from(years / 1_000),
        TimeField::Epoch => {
            i128::from(years) * YEAR_OF_INTERVAL
                + i128::from(rest) * MONTH_OF_INTERVAL
                + i128::from(nanos / MICROSECOND)
        }
        field => return of_day(field, nanos % DAY),
    })
}

fn of_clock(field: TimeField, clock: Clock, when: &Value) -> Option<i128> {
    let nanos = i64::try_from(clock.nanos()).ok()?;
    let offset = matches!(when, Value::ZonedTime(..)).then(|| i64::from(clock.offset()));
    Some(i128::from(match field {
        TimeField::Epoch => (nanos - offset.unwrap_or(0) * SECOND) / MICROSECOND,
        TimeField::Timezone => offset?,
        TimeField::TimezoneHour => offset? / 3_600,
        TimeField::TimezoneMinute => offset? % 3_600 / 60,
        field => return of_day(field, nanos),
    }))
}

fn of_moment(field: TimeField, (days, nanos): (i32, u64), when: &Value) -> Option<i128> {
    let (year, month, day) = days_to_ymd(days);
    let day_of_year = |days: i32, year: i32| Some(days - ymd_to_days(year, 1, 1)?);
    // The week is of the year that its Thursday is in.
    let thursday = days.checked_add(4 - iso_day_of_week(days))?;
    let (iso_year, _, _) = days_to_ymd(thursday);
    let nanos = i64::try_from(nanos).ok()?;
    Some(i128::from(match field {
        TimeField::Day => i64::from(day),
        TimeField::Week => i64::from(day_of_year(thursday, iso_year)? / 7 + 1),
        TimeField::Month => i64::from(month),
        TimeField::Quarter => i64::from((month - 1) / 3 + 1),
        TimeField::Year => without_zero(i64::from(year)),
        TimeField::IsoYear => without_zero(i64::from(iso_year)),
        TimeField::Decade => i64::from(year.div_euclid(10)),
        TimeField::Century => without_zero((i64::from(year) - 1).div_euclid(100) + 1),
        TimeField::Millennium => without_zero((i64::from(year) - 1).div_euclid(1_000) + 1),
        TimeField::DayOfWeek => i64::from(iso_day_of_week(days) % 7),
        TimeField::IsoDayOfWeek => i64::from(iso_day_of_week(days)),
        TimeField::DayOfYear => i64::from(day_of_year(days, year)? + 1),
        TimeField::Epoch => i64::from(days) * (DAY / MICROSECOND) + nanos / MICROSECOND,
        TimeField::Timezone | TimeField::TimezoneHour | TimeField::TimezoneMinute => {
            matches!(when, Value::DateTime(..) | Value::ZonedDateTime(..)).then_some(0)?
        }
        field => return of_day(field, nanos),
    }))
}

/// The day that `parts`, a year, a month and a day, are. A year before the first is below zero.
fn day_of(parts: [&Value; 3]) -> Result<i32, ExprEvaluationError> {
    let [year, month, day] = parts.map(|part| integer(part).ok_or(INVALID));
    let (year, month, day) = (year?, month?, day?);
    let year = if year < 0 { year + 1 } else { year };
    let day = i32::try_from(year)
        .ok()
        .zip(u32::try_from(month).ok().zip(u32::try_from(day).ok()))
        .and_then(|(year, (month, day))| ymd_to_days(year, month, day));
    // There is no year 0.
    day.filter(|_| integer(parts[0]) != Some(0)).ok_or(INVALID)
}

pub(super) fn date(parts: [&Value; 3]) -> Result<Value, ExprEvaluationError> {
    day_of(parts).map(Value::Date)
}

/// The moment of a day and of an hour, a minute and a second, which may have a fraction.
pub(super) fn moment(
    day: [&Value; 3],
    [hour, minute]: [&Value; 2],
    second: &Value,
) -> Result<Value, ExprEvaluationError> {
    let days = day_of(day)?;
    let part = |part: &Value, most: i64| integer(part).filter(|part| (0..most).contains(part));
    let (hour, minute) = part(hour, 24).zip(part(minute, 60)).ok_or(INVALID)?;
    let nanos = nanos_of(second)?;
    let nanos = u64::try_from(nanos)
        .ok()
        .filter(|nanos| *nanos < NANOS_PER_MINUTE);
    let of_day = u64::try_from(hour * HOUR + minute * MINUTE).map_err(|_| INVALID)?;
    let moment = Moment::at((days, of_day + nanos.ok_or(INVALID)?)).ok_or(OVERFLOW)?;
    Ok(moment.local())
}

const NANOS_PER_MINUTE: u64 = 60_000_000_000;

/// The nanoseconds of so many `seconds`, down to a microsecond.
fn nanos_of(seconds: &Value) -> Result<i64, ExprEvaluationError> {
    if !seconds.is_numeric() {
        return Err(INVALID);
    }
    let micros = Decimal::new(1_000_000, 0).ok_or(OVERFLOW)?;
    let micros = cast_to_decimal(seconds)?
        .checked_mul(micros)
        .map_err(|_| OVERFLOW)?;
    let nanos = micros
        .round(0)
        .mantissa()
        .checked_mul(1_000)
        .ok_or(OVERFLOW)?;
    i64::try_from(nanos).map_err(|_| OVERFLOW)
}

/// The moment so many `seconds` after 1970 began.
pub(super) fn since_1970(seconds: &Value) -> Result<Value, ExprEvaluationError> {
    let nanos = nanos_of(seconds)?;
    let days = i32::try_from(nanos.div_euclid(DAY)).map_err(|_| OVERFLOW)?;
    let of_day = u64::try_from(nanos.rem_euclid(DAY)).map_err(|_| OVERFLOW)?;
    Moment::at((days, of_day))
        .and_then(Moment::zoned)
        .ok_or(OVERFLOW)
}

/// The time from `start` to `end`: the whole months between, and then the days and less. It is
/// below zero where the end is the earlier.
pub(super) fn age(end: &Value, start: &Value) -> Result<Value, ExprEvaluationError> {
    let civil = |when: &Value| Moment::of(when).ok_or(INVALID)?.civil().ok_or(OVERFLOW);
    let (end, start) = (civil(end)?, civil(start)?);
    let (earlier, later) = (end.min(start), end.max(start));
    let ((year, month, day), (to_year, to_month, to_day)) =
        (days_to_ymd(earlier.0), days_to_ymd(later.0));
    let mut months =
        (i64::from(to_year) - i64::from(year)) * 12 + i64::from(to_month) - i64::from(month);
    let mut days = i64::from(to_day) - i64::from(day);
    let clock = |nanos: u64| i64::try_from(nanos).map_err(|_| OVERFLOW);
    let mut nanos = clock(later.1)? - clock(earlier.1)?;
    if nanos < 0 {
        (nanos, days) = (nanos + DAY, days - 1);
    }
    if days < 0 {
        (days, months) = (days + i64::from(days_in_month(year, month)), months - 1);
    }
    let months = i32::try_from(months).map_err(|_| OVERFLOW)?;
    let nanos = days * DAY + nanos;
    Ok(if end < start {
        Value::Duration(-months, -nanos)
    } else {
        Value::Duration(months, nanos)
    })
}

/// `count`, of which the one before 1 is -1.
const fn without_zero(count: i64) -> i64 {
    if count > 0 { count } else { count - 1 }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;
    use leaph_gql::value::temporal::{
        format_duration, format_local_datetime, parse_date, parse_local_datetime,
    };

    use super::{DAY, HOUR, MILLISECOND, MINUTE, SECOND};
    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    const FIELDS: [&str; 18] = [
        "microseconds",
        "milliseconds",
        "second",
        "minute",
        "hour",
        "day",
        "week",
        "month",
        "quarter",
        "year",
        "decade",
        "century",
        "millennium",
        "epoch",
        "dow",
        "isodow",
        "doy",
        "isoyear",
    ];

    fn give(function: PostgresFunction, field: &str, when: &Value) -> Option<Value> {
        let given = [Value::Text(field.to_owned()), when.clone()];
        match eval_postgres_function(function, &given) {
            Ok(value) => Some(value),
            Err(refused) => {
                assert_eq!(refused, ExprEvaluationError::InvalidValue, "{field}");
                None
            }
        }
    }

    fn date(spelt: &str) -> Value {
        Value::Date(parse_date(spelt).expect("a date"))
    }

    fn moment(spelt: &str) -> Value {
        let (seconds, nanos) = parse_local_datetime(spelt).expect("a moment");
        Value::LocalDateTime(seconds, nanos)
    }

    /// `years` months, `days` and so on as an interval.
    const fn interval(months: i32, days: i64, millis: i64) -> Value {
        Value::Duration(months, days * DAY + millis * MILLISECOND)
    }

    #[test]
    fn a_moment_is_cut_to_when_its_field_began() {
        let when = moment("2026-08-17T13:45:56.789123");
        for (field, began) in [
            ("microseconds", "2026-08-17T13:45:56.789123"),
            ("milliseconds", "2026-08-17T13:45:56.789"),
            ("second", "2026-08-17T13:45:56"),
            ("minute", "2026-08-17T13:45:00"),
            ("hour", "2026-08-17T13:00:00"),
            ("day", "2026-08-17T00:00:00"),
            ("week", "2026-08-17T00:00:00"),
            ("month", "2026-08-01T00:00:00"),
            ("quarter", "2026-07-01T00:00:00"),
            ("year", "2026-01-01T00:00:00"),
            ("decade", "2020-01-01T00:00:00"),
            ("century", "2001-01-01T00:00:00"),
            ("millennium", "2001-01-01T00:00:00"),
        ] {
            let found = give(PostgresFunction::BeginningOf, field, &when);
            assert_eq!(found, Some(moment(began)), "{field}");
        }
        let sunday = moment("2026-08-16T13:45:00");
        let monday = give(PostgresFunction::BeginningOf, "week", &sunday);
        assert_eq!(monday, Some(moment("2026-08-10T00:00:00")));
        for (when, began) in [("2000-12-31", "1901-01-01"), ("2001-01-01", "2001-01-01")] {
            let found = give(PostgresFunction::BeginningOf, "century", &date(when));
            let Value::LocalDateTime(seconds, 0) = moment(&format!("{began}T00:00:00")) else {
                panic!("no moment");
            };
            assert_eq!(found, Some(Value::ZonedDateTime(seconds, 0, 0)), "{when}");
        }
        // 13:45 where the clock is nine hours ahead is still the day before in UTC at 08:59.
        let ahead = Value::ZonedDateTime(-60, 5, 32_400);
        let day = give(PostgresFunction::BeginningOf, "day", &ahead);
        assert_eq!(day, Some(Value::ZonedDateTime(-86_400, 0, 0)));
        let utc = give(PostgresFunction::BeginningOf, "day", &Value::DateTime(5, 5));
        assert_eq!(utc, Some(Value::DateTime(0, 0)));
        for field in ["epoch", "dow", "fortnight"] {
            let found = give(PostgresFunction::BeginningOf, field, &when);
            assert_eq!(found, None, "{field}");
        }
    }

    #[test]
    fn a_moment_before_the_first_year_is_cut_too() {
        // 01:02:03 on the 15th of March of 44 BC, which is the year -43.
        let ides = Value::LocalDateTime(-63_517_820_277, 0);
        for (field, began) in [
            ("hour", "-0043-03-15T01:00:00"),
            ("month", "-0043-03-01T00:00:00"),
            ("quarter", "-0043-01-01T00:00:00"),
            ("decade", "-0050-01-01T00:00:00"),
            ("century", "-0099-01-01T00:00:00"),
            ("millennium", "-0999-01-01T00:00:00"),
        ] {
            let found = give(PostgresFunction::BeginningOf, field, &ides);
            let Some(Value::LocalDateTime(seconds, nanos)) = found else {
                panic!("no moment of {field}");
            };
            assert_eq!(format_local_datetime(seconds, nanos), began, "{field}");
        }
        let parts = [
            3_000_000.0,
            3_000.0,
            3.0,
            2.0,
            1.0,
            15.0,
            11.0,
            3.0,
            1.0,
            -44.0,
            -5.0,
            -1.0,
            -1.0,
            -63_517_820_277.0,
            5.0,
            5.0,
            74.0,
            -44.0,
        ];
        check(&ides, &parts);
    }

    /// Checks each field of `when`.
    fn check(when: &Value, parts: &[f64; 18]) {
        for (field, part) in FIELDS.into_iter().zip(parts) {
            let found = give(PostgresFunction::PartOf, field, when);
            assert_eq!(found, Some(Value::Float64(*part)), "{field}");
        }
    }

    #[test]
    fn a_moment_has_fields() {
        let parts = [
            56_789_123.0,
            56_789.123,
            56.789_123,
            45.0,
            13.0,
            17.0,
            34.0,
            8.0,
            3.0,
            2026.0,
            202.0,
            21.0,
            3.0,
            1_786_974_356.789_123,
            1.0,
            1.0,
            229.0,
            2026.0,
        ];
        check(&moment("2026-08-17T13:45:56.789123"), &parts);
        let parts = [
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            3.0,
            53.0,
            1.0,
            1.0,
            2027.0,
            202.0,
            21.0,
            3.0,
            1_798_934_400.0,
            0.0,
            7.0,
            3.0,
            2026.0,
        ];
        check(&date("2027-01-03"), &parts);
    }

    #[test]
    fn an_interval_has_fields() {
        let whole = interval(176, 3, 14_706_789);
        for (field, began) in [
            ("milliseconds", interval(176, 3, 14_706_789)),
            ("second", interval(176, 3, 14_706_000)),
            ("day", interval(176, 3, 0)),
            ("month", interval(176, 0, 0)),
            ("quarter", interval(174, 0, 0)),
            ("decade", interval(120, 0, 0)),
            ("century", interval(0, 0, 0)),
        ] {
            let found = give(PostgresFunction::BeginningOf, field, &whole);
            assert_eq!(found, Some(began), "{field}");
        }
        for (field, part) in [
            ("microseconds", 6_789_000.0),
            ("milliseconds", 6_789.0),
            ("second", 6.789),
            ("minute", 5.0),
            ("hour", 4.0),
            ("day", 3.0),
            ("month", 8.0),
            ("year", 14.0),
            ("decade", 1.0),
            ("century", 0.0),
            ("millennium", 0.0),
            ("epoch", 462_816_306.789),
        ] {
            let found = give(PostgresFunction::PartOf, field, &whole);
            assert_eq!(found, Some(Value::Float64(part)), "{field}");
            let Value::Duration(months, nanos) = whole else {
                panic!("no interval");
            };
            let back = Value::Duration(-months, -nanos);
            let found = give(PostgresFunction::PartOf, field, &back);
            assert_eq!(found, Some(Value::Float64(-part)), "{field}");
        }
        let quarter = give(PostgresFunction::PartOf, "quarter", &whole);
        assert_eq!(
            quarter,
            Some(Value::Float64(3.0)),
            "{}",
            format_duration(176, 0)
        );
        for field in ["week", "dow", "isoyear", "timezone"] {
            assert_eq!(
                give(PostgresFunction::PartOf, field, &whole),
                None,
                "{field}"
            );
        }
        let week = give(PostgresFunction::BeginningOf, "week", &whole);
        assert_eq!(week, None);
        let long = interval(12 * 2_345, 0, 0);
        for (field, part) in [("century", 23.0), ("millennium", 2.0)] {
            let found = give(PostgresFunction::PartOf, field, &long);
            assert_eq!(found, Some(Value::Float64(part)), "{field}");
        }
    }

    #[test]
    fn a_time_of_day_has_its_own_fields_and_a_date_none_of_one() {
        let nanos = 10 * HOUR + 11 * MINUTE + 12 * SECOND;
        let nanos = u64::try_from(nanos).expect("a time");
        let ahead = Value::ZonedTime(nanos, 34_200);
        for (field, part) in [
            ("hour", 10.0),
            ("minute", 11.0),
            ("second", 12.0),
            ("epoch", 2_472.0),
            ("timezone", 34_200.0),
            ("timezone_hour", 9.0),
            ("timezone_minute", 30.0),
        ] {
            let found = give(PostgresFunction::PartOf, field, &ahead);
            assert_eq!(found, Some(Value::Float64(part)), "{field}");
        }
        for (field, is) in [("hour", true), ("day", false), ("timezone", false)] {
            let found = give(PostgresFunction::Extract, field, &Value::LocalTime(nanos));
            assert_eq!(found.is_some(), is, "{field}");
        }
        for (field, is) in [("hour", false), ("day", true), ("epoch", true)] {
            let found = give(PostgresFunction::Extract, field, &date("2026-01-01"));
            assert_eq!(found.is_some(), is, "{field}");
        }
        let zone = |when| give(PostgresFunction::PartOf, "timezone", &when);
        assert_eq!(
            zone(Value::ZonedDateTime(0, 0, 60)),
            Some(Value::Float64(0.0))
        );
        assert_eq!(zone(Value::LocalDateTime(0, 0)), None);
        assert_eq!(zone(Value::Int64(0)), None);
    }

    #[test]
    fn a_date_and_a_moment_are_made_of_their_parts() {
        let made = |function, parts: &[i64], second: Option<Value>| {
            let mut given: Vec<_> = parts.iter().copied().map(Value::Int64).collect();
            given.extend(second);
            eval_postgres_function(function, &given)
        };
        let day = |spelt: &str| Ok(Value::Date(parse_date(spelt).expect("a date")));
        assert_eq!(
            made(PostgresFunction::DateOf, &[2026, 2, 28], None),
            day("2026-02-28")
        );
        assert_eq!(
            made(PostgresFunction::DateOf, &[-44, 3, 15], None),
            day("-0043-03-15")
        );
        let refused = Err(ExprEvaluationError::InvalidValue);
        for parts in [[0, 1, 1], [2026, 2, 29], [2026, 13, 1], [2026, 1, -1]] {
            assert_eq!(
                made(PostgresFunction::DateOf, &parts, None),
                refused,
                "{parts:?}"
            );
        }
        let (seconds, nanos) = parse_local_datetime("2026-02-28 08:15:23.5").expect("a moment");
        let half = Some(Value::Float64(23.5));
        let whole = made(PostgresFunction::MomentOf, &[2026, 2, 28, 8, 15], half);
        assert_eq!(whole, Ok(Value::LocalDateTime(seconds, nanos)));
        for parts in [
            [2026, 1, 1, 24, 0, 0],
            [2026, 1, 1, 0, 60, 0],
            [2026, 1, 1, 0, 0, 60],
        ] {
            assert_eq!(
                made(PostgresFunction::MomentOf, &parts, None),
                refused,
                "{parts:?}"
            );
        }
    }

    #[test]
    fn a_moment_is_so_many_seconds_after_1970() {
        for (seconds, whole, nanos) in [
            (Value::Float64(1_284_352_323.5), 1_284_352_323, 500_000_000),
            (Value::Int64(0), 0, 0),
            (Value::Float64(-1.5), -2, 500_000_000),
        ] {
            let found = eval_postgres_function(PostgresFunction::MomentRead, &[seconds]);
            assert_eq!(found, Ok(Value::ZonedDateTime(whole, nanos, 0)));
        }
        let text = Value::Text(String::from("x"));
        assert!(eval_postgres_function(PostgresFunction::MomentRead, &[text]).is_err());
    }
}
