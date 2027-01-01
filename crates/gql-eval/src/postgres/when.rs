//! The fields of dates, times and intervals. What has a zone is told by a clock of UTC: a
//! session of another zone has it shown by its own clocks before.

use std::ops::RangeInclusive;

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::ast::BinaryOp;
use leaph_gql::postgres::{PostgresFunction, TimeField};
use leaph_gql::spelling::Kind;
use leaph_gql::value::temporal::{days_in_month, days_to_ymd, ymd_to_days};

use super::INVALID;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, cast_to_decimal};
use crate::temporal::{Clock, Moment, combined};
use crate::wrong::{Beyond, Unknown};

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

/// Whether `field` is a part of a day.
pub(super) fn is_below_day(field: TimeField) -> bool {
    length(field).is_some() && field != TimeField::Day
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

/// When the `field` that `when` is in began. That of a date is a moment with a zone, and that of a
/// time of day is an interval.
pub(super) fn beginning(field: TimeField, when: &Value) -> Result<Value, ExprEvaluationError> {
    if let Value::Time(nanos) | Value::LocalTime(nanos) = when {
        let nanos = i64::try_from(*nanos).map_err(|_| OVERFLOW)?;
        return beginning(field, &Value::Duration(0, nanos));
    }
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
    if is_below_day(field) && matches!(when, Value::Date(_)) {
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
        TimeField::Week => i128::from(nanos / DAY / 7),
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
    let none = || Unknown::Day(format!("{year}-{month:02}-{day:02}"));
    let year = if year < 0 { year + 1 } else { year };
    let day = i32::try_from(year)
        .ok()
        .zip(u32::try_from(month).ok().zip(u32::try_from(day).ok()))
        .and_then(|(year, (month, day))| ymd_to_days(year, month, day));
    // There is no year 0.
    day.filter(|_| integer(parts[0]) != Some(0))
        .ok_or_else(|| none().error())
}

pub(super) fn date(parts: [&Value; 3]) -> Result<Value, ExprEvaluationError> {
    day_of(parts).map(Value::Date)
}

/// The moment of a day and of an hour, a minute and a second, which may have a fraction.
pub(super) fn moment(
    day: [&Value; 3],
    hours: [&Value; 2],
    second: &Value,
) -> Result<Value, ExprEvaluationError> {
    let days = day_of(day)?;
    let moment = Moment::at((days, time(hours, second)?)).ok_or(OVERFLOW)?;
    Ok(moment.local())
}

/// The nanoseconds from the start of a day to an hour, a minute and a second, which may have a
/// fraction.
pub(super) fn time(
    [hour, minute]: [&Value; 2],
    second: &Value,
) -> Result<u64, ExprEvaluationError> {
    let (hour, minute) = integer(hour).zip(integer(minute)).ok_or(INVALID)?;
    let nanos = nanos_of(second)?;
    let none = || {
        let fraction = format!(".{:09}", nanos.rem_euclid(SECOND));
        let fraction = fraction.trim_end_matches(['0', '.']);
        let second = nanos.div_euclid(SECOND);
        Unknown::Clock(format!("{hour}:{minute:02}:{second:02}{fraction}")).error()
    };
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) {
        return Err(none());
    }
    let nanos = u64::try_from(nanos)
        .ok()
        .filter(|nanos| *nanos < NANOS_PER_MINUTE);
    let of_day = u64::try_from(hour * HOUR + minute * MINUTE).map_err(|_| none())?;
    Ok(of_day + nanos.ok_or_else(none)?)
}

/// Whether `when`, a time or an interval, has an end. There are none without.
pub(super) fn is_finite(when: &Value) -> Result<Value, ExprEvaluationError> {
    let has_end = matches!(when, Value::Duration(..)) || Moment::of(when).is_some();
    has_end.then_some(Value::Bool(true)).ok_or(INVALID)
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

/// What `function` makes of times and intervals, if it is one of theirs.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    Some(match (function, arguments) {
        (PostgresFunction::BinOf, [Value::Duration(0, stride), when, origin]) => {
            bin(*stride, when, origin)
        }
        (PostgresFunction::JustifiedDays, [Value::Duration(months, nanos)]) => {
            with_months(*months, nanos / DAY, nanos % DAY)
        }
        (PostgresFunction::JustifiedHours, [Value::Duration(months, nanos)]) => {
            Ok(Value::Duration(*months, *nanos))
        }
        (PostgresFunction::Justified, [Value::Duration(months, nanos)]) => {
            justified(*months, *nanos)
        }
        (PostgresFunction::IntervalOf, parts) => interval(parts),
        (PostgresFunction::DaysBetween, [Value::Date(end), Value::Date(start)]) => {
            end.checked_sub(*start).map(Value::Int32).ok_or(OVERFLOW)
        }
        (PostgresFunction::DaysLater, [Value::Date(day), days]) => days_later(*day, days),
        _ => return None,
    })
}

/// The first and the last day that a date of PostgreSQL may be, counted from that of 1970.
const DATES: RangeInclusive<i32> = -2_440_588..=2_145_042_905;

/// The date so many `days` after `day`.
fn days_later(day: i32, days: &Value) -> Result<Value, ExprEvaluationError> {
    let days = days.as_i128().ok_or(INVALID)?;
    let later = i128::from(day).checked_add(days);
    let later = later.and_then(|later| i32::try_from(later).ok());
    let later = later.filter(|later| DATES.contains(later)).map(Value::Date);
    later.ok_or_else(|| ExprEvaluationError::Beyond(Beyond::of(Kind::of(&Value::Date(day)))))
}

/// The nanoseconds from when 1970 began to `when`.
fn instant(when: &Value) -> Result<i128, ExprEvaluationError> {
    let (days, nanos) = Moment::of(when).ok_or(INVALID)?.civil().ok_or(OVERFLOW)?;
    Ok(i128::from(days) * i128::from(DAY) + i128::from(nanos))
}

/// When the `stride` that `when` is in began, of those that are counted from `origin`.
fn bin(stride: i64, when: &Value, origin: &Value) -> Result<Value, ExprEvaluationError> {
    if stride <= 0 {
        return Err(INVALID);
    }
    let day = i128::from(DAY);
    let into = (instant(when)? - instant(origin)?).rem_euclid(i128::from(stride));
    let began = instant(when)? - into;
    let days = i32::try_from(began.div_euclid(day)).map_err(|_| OVERFLOW)?;
    let nanos = u64::try_from(began.rem_euclid(day)).map_err(|_| OVERFLOW)?;
    let began = Moment::at((days, nanos));
    let began = match when {
        Value::LocalDateTime(..) => began.map(Moment::local),
        Value::DateTime(..) => began.and_then(Moment::instant),
        _ => began.and_then(Moment::zoned),
    };
    began.ok_or(OVERFLOW)
}

/// The days of a month of an interval.
const MONTH: i64 = 30;

/// `months`, `days` and `nanos` with thirty of the days a month, and none of the days below zero
/// where the months are above, or the other way round.
fn with_months(months: i32, days: i64, nanos: i64) -> Result<Value, ExprEvaluationError> {
    let mut months = i64::from(months) + days / MONTH;
    let mut days = days % MONTH;
    if months > 0 && days < 0 {
        (months, days) = (months - 1, days + MONTH);
    } else if months < 0 && days > 0 {
        (months, days) = (months + 1, days - MONTH);
    }
    let months = i32::try_from(months).map_err(|_| OVERFLOW)?;
    Ok(Value::Duration(months, days * DAY + nanos))
}

/// The same of `months` and `nanos` where a part of a day counts too.
fn justified(months: i32, nanos: i64) -> Result<Value, ExprEvaluationError> {
    const LONG: i64 = MONTH * DAY;
    let mut months = i64::from(months) + nanos / LONG;
    let mut nanos = nanos % LONG;
    if months > 0 && nanos < 0 {
        (months, nanos) = (months - 1, nanos + LONG);
    } else if months < 0 && nanos > 0 {
        (months, nanos) = (months + 1, nanos - LONG);
    }
    let months = i32::try_from(months).map_err(|_| OVERFLOW)?;
    Ok(Value::Duration(months, nanos))
}

/// The interval of `parts`: years, months, weeks, days, hours, minutes and seconds, of which the
/// last may be missing.
fn interval(parts: &[Value]) -> Result<Value, ExprEvaluationError> {
    let part = |place: usize| {
        parts
            .get(place)
            .map_or(Ok(0), |part| integer(part).ok_or(INVALID))
    };
    let sum = |of: &[(usize, i64)]| {
        of.iter().try_fold(0_i64, |sum, (place, length)| {
            let longer = part(*place)?.checked_mul(*length);
            longer
                .and_then(|longer| sum.checked_add(longer))
                .ok_or(OVERFLOW)
        })
    };
    let months = i32::try_from(sum(&[(0, 12), (1, 1)])?).map_err(|_| OVERFLOW)?;
    let nanos = sum(&[(2, 7 * DAY), (3, DAY), (4, HOUR), (5, MINUTE)])?;
    let seconds = parts.get(6).map_or(Ok(0), nanos_of)?;
    let nanos = nanos.checked_add(seconds).ok_or(OVERFLOW)?;
    Ok(Value::Duration(months, nanos))
}

/// The moments from `first` to `last`, `step` apart. Those of dates have a zone.
pub(super) fn series(
    first: &Value,
    last: &Value,
    step: (i32, i64),
    longest: usize,
) -> Result<Value, ExprEvaluationError> {
    let length = i128::from(step.0) * i128::from(MONTH * DAY) + i128::from(step.1);
    if length == 0 {
        return Err(INVALID);
    }
    let last = instant(last)?;
    let step = Value::Duration(step.0, step.1);
    let mut next = match first {
        Value::Date(_) => Moment::of(first).and_then(Moment::zoned).ok_or(OVERFLOW)?,
        first => first.clone(),
    };
    let mut all = Vec::new();
    loop {
        let at = instant(&next)?;
        if if length > 0 { at > last } else { at < last } {
            return Ok(Value::List(all));
        }
        if all.len() == longest {
            return Err(OVERFLOW);
        }
        let after = combined(&next, BinaryOp::Add, &step)?;
        all.push(std::mem::replace(&mut next, after));
    }
}

/// Whether two times have a moment in common, each from the one of its ends to the other, which
/// may be how long it is. The later end is no part of it, unless it is all there is.
pub(super) fn overlaps(one: [&Value; 2], other: [&Value; 2]) -> Result<Value, ExprEvaluationError> {
    let (Some(one), Some(other)) = (ends(one)?, ends(other)?) else {
        return Ok(Value::Null);
    };
    let (earlier, later) = if one.0 <= other.0 {
        (one, other)
    } else {
        (other, one)
    };
    let is_so = match (earlier, later) {
        ((start, Some(_)), (begun, Some(_))) if start == begun => Some(true),
        ((start, _), (begun, _)) if start == begun => None,
        ((_, Some(end)), (begun, _)) if begun < end => Some(true),
        ((_, Some(_)), (_, Some(_))) => Some(false),
        _ => None,
    };
    Ok(is_so.map_or(Value::Null, Value::Bool))
}

/// The start of a time and its end, the earlier first, if that is known.
type Ends = (i128, Option<i128>);

/// The ends of a time, if either is known.
fn ends([start, end]: [&Value; 2]) -> Result<Option<Ends>, ExprEvaluationError> {
    let at = |when: &Value| match when {
        Value::Null => Ok(None),
        when => match Clock::of(when) {
            Some(clock) => Ok(Some(
                i128::from(clock.nanos()) - i128::from(clock.offset()) * i128::from(SECOND),
            )),
            None => instant(when).map(Some),
        },
    };
    let end = match (start, end) {
        (Value::Null, Value::Duration(..)) => None,
        (start, Value::Duration(..)) => at(&combined(start, BinaryOp::Add, end)?)?,
        (_, end) => at(end)?,
    };
    Ok(match (at(start)?, end) {
        (Some(start), Some(end)) => Some((start.min(end), Some(start.max(end)))),
        (Some(one), None) | (None, Some(one)) => Some((one, None)),
        (None, None) => None,
    })
}

/// `count`, of which the one before 1 is -1.
const fn without_zero(count: i64) -> i64 {
    if count > 0 { count } else { count - 1 }
}

#[cfg(test)]
mod tests {
    use crate::wrong::said;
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
                let why = format!("unit \"{field}\" not ");
                assert!(refused.to_string().starts_with(&why), "{refused}");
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
        for (days, weeks) in [(3, 0.0), (15, 2.0), (-7, -1.0)] {
            let found = give(PostgresFunction::PartOf, "week", &interval(1, days, 0));
            assert_eq!(found, Some(Value::Float64(weeks)), "{days}");
        }
        for field in ["dow", "isoyear", "timezone"] {
            assert_eq!(
                give(PostgresFunction::PartOf, field, &whole),
                None,
                "{field}"
            );
        }
        for time in [Value::Time, Value::LocalTime] {
            let time = time(14_706_789 * 1_000_000);
            let hour = give(PostgresFunction::BeginningOf, "hour", &time);
            assert_eq!(hour, Some(interval(0, 0, 14_400_000)));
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
        let (cut, part) = (PostgresFunction::BeginningOf, PostgresFunction::Extract);
        let moment = Value::LocalDateTime(0, 0);
        let long = Value::Duration(0, 1);
        for (function, field, when, why) in [
            (
                cut,
                "dow",
                &moment,
                "recognized for type timestamp without time zone",
            ),
            (cut, "epoch", &long, "recognized for type interval"),
            (
                part,
                "timezone",
                &moment,
                "supported for type timestamp without time zone",
            ),
            (part, "dow", &long, "supported for type interval"),
            (part, "soon", &long, "recognized for type interval"),
        ] {
            let refused =
                eval_postgres_function(function, &[Value::Text(field.to_owned()), when.clone()]);
            assert_eq!(said(refused), format!("unit \"{field}\" not {why}"));
        }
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
        for (parts, day) in [
            ([0, 1, 1], "0-01-01"),
            ([2026, 2, 29], "2026-02-29"),
            ([2026, 13, 1], "2026-13-01"),
            ([2026, 1, -1], "2026-01--1"),
        ] {
            let refused = said(made(PostgresFunction::DateOf, &parts, None));
            assert_eq!(refused, format!("date field value out of range: {day}"));
        }
        let (seconds, nanos) = parse_local_datetime("2026-02-28 08:15:23.5").expect("a moment");
        let half = Some(Value::Float64(23.5));
        let whole = made(PostgresFunction::MomentOf, &[2026, 2, 28, 8, 15], half);
        assert_eq!(whole, Ok(Value::LocalDateTime(seconds, nanos)));
        for (parts, time) in [
            ([2026, 1, 1, 24, 0, 0], "24:00:00"),
            ([2026, 1, 1, 0, 60, 0], "0:60:00"),
            ([2026, 1, 1, 0, 0, 60], "0:00:60"),
        ] {
            let refused = said(made(PostgresFunction::MomentOf, &parts, None));
            assert_eq!(refused, format!("time field value out of range: {time}"));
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

    fn made(function: PostgresFunction, given: &[Value]) -> Result<Value, ExprEvaluationError> {
        eval_postgres_function(function, given)
    }

    #[test]
    fn a_moment_is_in_a_stride() {
        let quarter = interval(0, 0, 15 * MINUTE / MILLISECOND);
        for (when, origin, began) in [
            (
                "2020-02-11T15:44:17",
                "2001-01-01T00:00:00",
                "2020-02-11T15:30:00",
            ),
            (
                "2000-02-11T15:44:17",
                "2001-01-01T00:05:00",
                "2000-02-11T15:35:00",
            ),
            (
                "2000-02-11T15:35:00",
                "2001-01-01T00:05:00",
                "2000-02-11T15:35:00",
            ),
        ] {
            let given = [quarter.clone(), moment(when), moment(origin)];
            assert_eq!(
                made(PostgresFunction::BinOf, &given),
                Ok(moment(began)),
                "{when}"
            );
        }
        let zoned = [
            interval(0, 1, 0),
            Value::ZonedDateTime(-60, 5, 32_400),
            date("2000-01-01"),
        ];
        let began = Value::ZonedDateTime(-86_400, 0, 0);
        assert_eq!(made(PostgresFunction::BinOf, &zoned), Ok(began));
        let instant = [
            interval(0, 1, 0),
            Value::DateTime(5, 5),
            Value::DateTime(0, 0),
        ];
        assert_eq!(
            made(PostgresFunction::BinOf, &instant),
            Ok(Value::DateTime(0, 0))
        );
        for stride in [interval(1, 0, 0), interval(0, 0, 0), interval(0, -1, 0)] {
            let when = moment("2020-02-11T15:44:17");
            let refused = made(PostgresFunction::BinOf, &[stride, when.clone(), when]);
            assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
        }
    }

    #[test]
    fn an_interval_is_justified() {
        const HOURS: i64 = HOUR / MILLISECOND;
        for (given, days, all) in [
            (interval(0, 35, 0), interval(1, 5, 0), interval(1, 5, 0)),
            (interval(0, 30, 0), interval(1, 0, 0), interval(1, 0, 0)),
            (interval(1, -5, 0), interval(0, 25, 0), interval(0, 25, 0)),
            (interval(-1, 5, 0), interval(0, -25, 0), interval(0, -25, 0)),
            (
                interval(-1, 40, HOURS),
                interval(0, 10, HOURS),
                interval(0, 10, HOURS),
            ),
            (
                interval(1, 0, -HOURS),
                interval(1, 0, -HOURS),
                interval(0, 30, -HOURS),
            ),
            (
                interval(-1, 0, HOURS),
                interval(-1, 0, HOURS),
                interval(0, -30, HOURS),
            ),
            (interval(0, -5, 0), interval(0, -5, 0), interval(0, -5, 0)),
        ] {
            let of = |function| made(function, std::slice::from_ref(&given));
            assert_eq!(of(PostgresFunction::JustifiedDays), Ok(days), "{given:?}");
            assert_eq!(of(PostgresFunction::Justified), Ok(all), "{given:?}");
            assert_eq!(of(PostgresFunction::JustifiedHours), Ok(given));
        }
    }

    #[test]
    fn an_interval_is_made_of_its_parts() {
        let parts =
            |parts: &[i64]| -> Vec<Value> { parts.iter().copied().map(Value::Int64).collect() };
        let of = |given: &[Value]| made(PostgresFunction::IntervalOf, given);
        let nanos = 25 * DAY + 5 * HOUR + 6 * MINUTE + 7 * SECOND + 500 * MILLISECOND;
        let mut all = parts(&[1, 2, 3, 4, 5, 6]);
        all.push(Value::Float64(7.5));
        assert_eq!(of(&all), Ok(Value::Duration(14, nanos)));
        assert_eq!(of(&[]), Ok(Value::Duration(0, 0)));
        assert_eq!(of(&parts(&[0, 0, 0, 10])), Ok(interval(0, 10, 0)));
        for given in [
            parts(&[i64::MAX]),
            parts(&[0, 0, i64::MAX, 1]),
            parts(&[0, 1 << 31]),
        ] {
            assert_eq!(of(&given), Err(ExprEvaluationError::NumericOverflow));
        }
        let text = [Value::Text("a".to_owned())];
        assert_eq!(of(&text), Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn days_are_between_two_dates() {
        let given = [date("2020-03-01"), date("2020-02-01")];
        assert_eq!(
            made(PostgresFunction::DaysBetween, &given),
            Ok(Value::Int32(29))
        );
        let far = [Value::Date(i32::MAX), Value::Date(-1)];
        let refused = made(PostgresFunction::DaysBetween, &far);
        assert_eq!(refused, Err(ExprEvaluationError::NumericOverflow));
    }

    #[test]
    fn a_date_is_so_many_days_later() {
        let later = |day: &str, days| {
            let day = made(
                PostgresFunction::DaysLater,
                &[date(day), Value::Int64(days)],
            );
            day.map_err(|why| why.to_string())
        };
        assert_eq!(later("2020-02-28", 2), Ok(date("2020-03-01")));
        assert_eq!(later("2020-03-01", -2), Ok(date("2020-02-28")));
        // More than an interval has room for.
        assert_eq!(later("2000-01-01", 200_000), Ok(date("2547-08-01")));
        let first = Value::Date(-2_440_588);
        let last = Value::Date(2_145_042_905);
        assert_eq!(later("1970-01-01", -2_440_588), Ok(first));
        assert_eq!(later("1970-01-01", 2_145_042_905), Ok(last));
        for days in [-2_440_589, 2_145_042_906, i64::MAX] {
            let refused = Err("date out of range".to_owned());
            assert_eq!(later("1970-01-01", days), refused, "{days}");
        }
        let text = Value::Text("a".to_owned());
        let refused = made(PostgresFunction::DaysLater, &[Value::Date(0), text]);
        assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn two_times_overlap() {
        let day = |day: u32| date(&format!("2020-01-{day:02}"));
        let hour = |hour: u64| Value::LocalTime(hour * 3_600_000_000_000);
        let (yes, no) = (Value::Bool(true), Value::Bool(false));
        for (given, is) in [
            ([day(1), day(5), day(5), day(6)], &no),
            ([day(5), day(6), day(1), day(5)], &no),
            ([day(1), day(5), day(4), day(6)], &yes),
            ([day(5), day(1), day(4), interval(0, 3, 0)], &yes),
            ([day(1), day(1), day(1), day(6)], &yes),
            ([Value::Null, day(5), day(4), day(6)], &yes),
            ([day(5), Value::Null, day(4), day(6)], &yes),
            ([day(1), Value::Null, day(4), day(6)], &Value::Null),
            ([day(7), Value::Null, day(4), day(6)], &Value::Null),
            ([day(4), Value::Null, day(4), day(6)], &Value::Null),
            ([day(1), day(7), day(4), Value::Null], &yes),
            ([Value::Null, Value::Null, day(4), day(6)], &Value::Null),
            ([hour(10), hour(12), hour(11), hour(13)], &yes),
            ([hour(10), hour(11), hour(12), hour(13)], &no),
        ] {
            let found = made(PostgresFunction::Overlaps, &given);
            assert_eq!(found.as_ref(), Ok(is), "{given:?}");
        }
    }

    #[test]
    fn moments_come_a_step_apart() {
        let series = |given: &[Value]| made(PostgresFunction::Series, given);
        let months = [
            moment("2020-01-31T00:00:00"),
            moment("2020-04-30T00:00:00"),
            interval(1, 0, 0),
        ];
        let all = ["2020-01-31", "2020-02-29", "2020-03-29", "2020-04-29"];
        let all = all.map(|day| moment(&format!("{day}T00:00:00")));
        assert_eq!(series(&months), Ok(Value::List(all.to_vec())));
        let back = [date("1970-01-02"), date("1970-01-01"), interval(0, -1, 0)];
        let days = [86_400, 0].map(|seconds| Value::ZonedDateTime(seconds, 0, 0));
        assert_eq!(series(&back), Ok(Value::List(days.to_vec())));
        let none = [date("1970-01-02"), date("1970-01-01"), interval(0, 1, 0)];
        assert_eq!(series(&none), Ok(Value::List(Vec::new())));
        let still = [date("1970-01-02"), date("1970-01-01"), interval(0, 0, 0)];
        assert_eq!(series(&still), Err(ExprEvaluationError::InvalidValue));
        let long = [
            date("1970-01-01"),
            date("2020-01-01"),
            interval(0, 0, 1_000),
        ];
        assert_eq!(series(&long), Err(ExprEvaluationError::NumericOverflow));
    }

    #[test]
    fn a_time_is_made_of_its_parts() {
        let time = |hour, minute, second| {
            let given = [Value::Int32(hour), Value::Int32(minute), second];
            made(PostgresFunction::TimeOf, &given)
        };
        let late = 8 * HOUR + 15 * MINUTE + 23_500 * MILLISECOND;
        let late = u64::try_from(late).expect("a time");
        assert_eq!(
            time(8, 15, Value::Float64(23.5)),
            Ok(Value::LocalTime(late))
        );
        for (hour, minute, second, shown) in [
            (24, 0, 0.0, "24:00:00"),
            (8, 60, 1.0, "8:60:01"),
            (8, 1, 61.0, "8:01:61"),
            (-1, 0, 0.0, "-1:00:00"),
        ] {
            let refused = time(hour, minute, Value::Float64(second));
            let why = format!("time field value out of range: {shown}");
            assert_eq!(said(refused), why);
        }
    }

    #[test]
    fn each_time_is_finite() {
        let is_finite = |when| made(PostgresFunction::IsFinite, &[when]);
        for when in [
            date("2026-01-01"),
            moment("2026-01-01T00:00:00"),
            interval(1, 0, 0),
        ] {
            assert_eq!(is_finite(when.clone()), Ok(Value::Bool(true)), "{when:?}");
        }
        let number = is_finite(Value::Int64(1));
        assert_eq!(number, Err(ExprEvaluationError::InvalidValue));
    }
}
